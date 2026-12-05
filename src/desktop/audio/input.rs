use std::sync::mpsc;

use rodio::cpal::{
    self, Device, FromSample, I24, Sample, SampleFormat, SizedSample, Stream,
    SupportedStreamConfig, U24,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use super::{
    AudioResult,
    device::{AudioDevice, RecordingInput, device_name, pair_label},
    recording::{Capture, Recorder},
};

pub(in crate::desktop) struct InputDevice {
    pub device: AudioDevice,
    pub pairs: u16,
}

pub(in crate::desktop) fn scan_inputs() -> AudioResult<Vec<InputDevice>> {
    let host = cpal::default_host();
    let mut inputs = host
        .input_devices()?
        .filter_map(|device| {
            let id = device.id().ok()?.to_string();
            let pairs = device
                .supported_input_configs()
                .ok()?
                .filter(|config| pcm(config.sample_format()))
                .map(|config| config.channels() / 2)
                .max()?;
            (pairs > 0).then(|| InputDevice {
                device: AudioDevice {
                    id,
                    name: device_name(&device),
                },
                pairs,
            })
        })
        .collect::<Vec<_>>();
    inputs.sort_unstable_by(|a, b| {
        a.device
            .name
            .cmp(&b.device.name)
            .then_with(|| a.device.id.cmp(&b.device.id))
    });
    inputs.dedup_by(|a, b| a.device.id == b.device.id);
    Ok(inputs)
}

fn pcm(format: SampleFormat) -> bool {
    format.is_int() || format.is_uint() || format.is_float()
}

pub(in crate::desktop) struct PreparedInput {
    device: Device,
    config: SupportedStreamConfig,
    left: usize,
}

pub(super) fn prepare(selection: &RecordingInput) -> AudioResult<PreparedInput> {
    let needed = selection
        .pair
        .checked_add(1)
        .and_then(|pair| pair.checked_mul(2))
        .ok_or("Invalid recording input pair")?;
    let host = cpal::default_host();
    let id = selection.device.id.parse()?;
    let device = host
        .device_by_id(&id)
        .ok_or_else(|| format!("Recording input {} is unavailable", selection.device.name))?;
    let preferred = device.default_input_config().ok();
    let rate = preferred
        .as_ref()
        .map_or(48_000, SupportedStreamConfig::sample_rate);
    let config = preferred
        .filter(|config| config.channels() >= needed && pcm(config.sample_format()))
        .or_else(|| {
            device
                .supported_input_configs()
                .ok()?
                .filter(|config| config.channels() >= needed && pcm(config.sample_format()))
                .max_by(|a, b| a.cmp_default_heuristics(b))
                .map(|config| {
                    config.with_sample_rate(
                        rate.clamp(config.min_sample_rate(), config.max_sample_rate()),
                    )
                })
        })
        .ok_or_else(|| {
            format!(
                "{} does not expose stereo input {}",
                selection.device.name,
                pair_label(selection.pair),
            )
        })?;
    Ok(PreparedInput {
        device,
        config,
        left: usize::from(needed - 2),
    })
}

pub(in crate::desktop) struct RecordingStream {
    _stream: Stream,
    errors: mpsc::Receiver<String>,
}

impl RecordingStream {
    pub fn take_error(&self) -> Option<String> {
        self.errors.try_recv().ok()
    }
}

impl PreparedInput {
    pub fn rate(&self) -> u32 {
        self.config.sample_rate()
    }

    pub fn start(self, capture: Capture) -> AudioResult<RecordingStream> {
        let (recorder, port) = Recorder::new(2);
        port.try_send(capture)
            .map_err(|_| "Recording input could not start")?;
        let pair = PairCapture {
            recorder,
            channels: usize::from(self.config.channels()),
            left: self.left,
        };
        let (errors, receive) = mpsc::sync_channel(1);
        let stream = match self.config.sample_format() {
            SampleFormat::F32 => self.stream::<f32>(pair, errors),
            SampleFormat::F64 => self.stream::<f64>(pair, errors),
            SampleFormat::I8 => self.stream::<i8>(pair, errors),
            SampleFormat::I16 => self.stream::<i16>(pair, errors),
            SampleFormat::I24 => self.stream::<I24>(pair, errors),
            SampleFormat::I32 => self.stream::<i32>(pair, errors),
            SampleFormat::I64 => self.stream::<i64>(pair, errors),
            SampleFormat::U8 => self.stream::<u8>(pair, errors),
            SampleFormat::U16 => self.stream::<u16>(pair, errors),
            SampleFormat::U24 => self.stream::<U24>(pair, errors),
            SampleFormat::U32 => self.stream::<u32>(pair, errors),
            SampleFormat::U64 => self.stream::<u64>(pair, errors),
            _ => return Err("Unsupported recording input format".into()),
        }?;
        stream.play()?;
        Ok(RecordingStream {
            _stream: stream,
            errors: receive,
        })
    }

    fn stream<T>(
        &self,
        mut pair: PairCapture,
        errors: mpsc::SyncSender<String>,
    ) -> Result<Stream, cpal::BuildStreamError>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        self.device.build_input_stream(
            &self.config.config(),
            move |input: &[T], _| pair.push(input),
            move |error| {
                let _ = errors.try_send(error.to_string());
            },
            None,
        )
    }
}

struct PairCapture {
    recorder: Recorder,
    channels: usize,
    left: usize,
}

impl PairCapture {
    fn push<T>(&mut self, samples: &[T])
    where
        T: Sample,
        f32: FromSample<T>,
    {
        for frame in samples.chunks_exact(self.channels) {
            self.recorder.push(f32::from_sample(frame[self.left]));
            self.recorder.push(f32::from_sample(frame[self.left + 1]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::recording::capture;
    use super::*;

    #[test]
    fn records_only_the_selected_stereo_pair_and_flushes_on_stop() {
        let (capture, progress, blocks) = capture();
        let (recorder, port) = Recorder::new(2);
        port.try_send(capture).ok().unwrap();
        let mut pair = PairCapture {
            recorder,
            channels: 6,
            left: 2,
        };

        pair.push(&[24_576i16, 24_576, 8_192, -4_096, 16_384, 16_384]);
        pair.push(&[24_576i16, 24_576, -8_192, 12_288, 16_384, 16_384]);
        progress.stop();
        pair.push(&[24_576i16; 6]);

        assert_eq!(
            blocks.recv().unwrap().samples(),
            &[0.25, -0.125, -0.25, 0.375]
        );
        assert!(blocks.recv().is_err());
        assert_eq!(progress.frames(), 2);
        assert!(progress.ended());
        assert!(!progress.interrupted());
    }
}
