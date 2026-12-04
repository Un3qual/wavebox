//! Streaming beat and downbeat inference with the AutoLight model pair.

use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result, anyhow, ensure};
use beat_this::{BeatThis, Model, Tensor};
use rten::{RunOptions, ThreadPool, ValueView};
use rten_tensor::Layout;
use sha2::{Digest, Sha256};

use crate::{Estimate, fit_grid};

const MEL_HASH: &str = "fdd59e65c515331308e4c8841edf99972deca646bdf6197744c2a5b7755e3de9";
const BEAT_HASH: &str = "5f810debe53459b559127fb55bbad40035bb47cc567b20e501670f968c770f02";

/// Load the pinned Beat This! model pair once and reuse it for a batch.
pub struct BeatModel {
    tracker: BeatThis<Graph>,
    cancel: Arc<AtomicBool>,
}

impl BeatModel {
    pub fn load(directory: &Path, cancel: Arc<AtomicBool>) -> Result<Self> {
        let threads = Arc::new(ThreadPool::with_num_threads(4));
        let model = |name, expected_bytes, checksum| -> Result<Graph> {
            ensure!(!cancel.load(Ordering::Relaxed), "Analysis cancelled");
            let path = directory.join(name);
            let metadata = fs::metadata(&path).with_context(|| format!("Open model {name}"))?;
            ensure!(
                metadata.is_file() && metadata.len() == expected_bytes,
                "Unexpected size for {name}"
            );
            let data = fs::read(path).with_context(|| format!("Read model {name}"))?;
            Ok(Graph {
                model: verified_model(data, checksum)
                    .with_context(|| format!("Check model {name}"))?,
                threads: threads.clone(),
                cancel: cancel.clone(),
            })
        };
        let tracker = BeatThis::from_models(
            model("mel_spectrogram.onnx", 270_742, MEL_HASH)?,
            model("beat_this.onnx", 83_162_650, BEAT_HASH)?,
        );
        Ok(Self { tracker, cancel })
    }

    /// Fit a constant grid to detected beats. `bar_aligned` requires corroborating downbeats.
    pub fn detect(
        &mut self,
        samples: impl IntoIterator<Item = f32>,
        channels: usize,
        rate: u32,
    ) -> Result<Estimate> {
        ensure!(
            channels > 0 && rate > 0,
            "Invalid audio format for beat analysis"
        );
        let mut stream = self.tracker.stream(rate)?;
        let mut mono = Vec::with_capacity(rate as usize);
        let mut frames = 0_u64;
        let mut energy = 0.0_f64;
        let mut channel = 0;
        let mut sum = 0.0;
        for sample in samples {
            if sample.is_finite() {
                sum += sample / channels as f32;
            }
            channel += 1;
            if channel != channels {
                continue;
            }
            channel = 0;
            mono.push(sum);
            energy += f64::from(sum).powi(2);
            sum = 0.0;
            frames += 1;
            if mono.len() == rate as usize {
                ensure!(!self.cancel.load(Ordering::Relaxed), "Analysis cancelled");
                ensure!(
                    frames <= u64::from(rate) * 3600,
                    "Model analysis supports tracks up to 60 minutes"
                );
                stream.push(&mono)?;
                mono.clear();
            }
        }
        ensure!(!self.cancel.load(Ordering::Relaxed), "Analysis cancelled");
        ensure!(
            frames <= u64::from(rate) * 3600,
            "Model analysis supports tracks up to 60 minutes"
        );
        ensure!(energy / frames.max(1) as f64 > 1.0e-12, "Audio is silent");
        stream.push(&mono)?;
        let output = stream.finish()?;
        fit_grid(
            &output.beats,
            &output.downbeats,
            frames as f64 / f64::from(rate),
        )
        .map_err(|error| anyhow!(error))
    }
}

fn verified_model(data: Vec<u8>, expected: &str) -> Result<rten::Model> {
    ensure!(
        format!("{:x}", Sha256::digest(&data)) == expected,
        "Model checksum does not match"
    );
    Ok(rten::Model::load(data)?)
}

// The pinned model adapter follows AutoLight's bounded CPU inference path.
struct Graph {
    model: rten::Model,
    threads: Arc<ThreadPool>,
    cancel: Arc<AtomicBool>,
}

impl Model for Graph {
    fn run(&mut self, inputs: &[(&str, &Tensor)]) -> Result<HashMap<String, Tensor>> {
        ensure!(!self.cancel.load(Ordering::Relaxed), "Analysis cancelled");
        let inputs = inputs
            .iter()
            .map(|(name, tensor)| {
                let node = self
                    .model
                    .find_node(name)
                    .ok_or_else(|| anyhow!("Missing model input {name}"))?;
                let view = ValueView::from_shape(tensor.shape.as_slice(), tensor.data.as_slice())?;
                Ok((node, view.into()))
            })
            .collect::<Result<_>>()?;
        let ids = self.model.output_ids();
        let output = self.model.run(
            inputs,
            ids,
            Some(RunOptions::default().with_thread_pool(Some(self.threads.clone()))),
        )?;
        ensure!(!self.cancel.load(Ordering::Relaxed), "Analysis cancelled");
        ids.iter()
            .zip(output)
            .map(|(id, value)| {
                let name = self
                    .model
                    .node_info(*id)
                    .and_then(|info| info.name())
                    .ok_or_else(|| anyhow!("Unnamed model output"))?;
                let tensor = value
                    .into_tensor::<f32>()
                    .ok_or_else(|| anyhow!("Non-float model output {name}"))?;
                let shape = tensor.shape().to_vec();
                let data = tensor.into_data();
                Ok((name.to_owned(), Tensor { shape, data }))
            })
            .collect()
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn rejects_an_unrecognized_model_before_inference() {
        assert!(super::verified_model(b"not a model".to_vec(), "00").is_err());
    }
}
