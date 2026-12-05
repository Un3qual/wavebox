pub(in crate::desktop) mod sequence;

use std::{fs::File, path::Path};

use rodio::{Decoder, Player, Source, buffer::SamplesBuffer};

use super::{AudioOutput, AudioResult};

const MAX_SECONDS: u32 = 10;
const MAX_SAMPLES: usize = 1_000_000;

pub(in crate::desktop) fn decode(path: &Path) -> AudioResult<SamplesBuffer> {
    let decoder = Decoder::try_from(File::open(path)?)?;
    let channels = decoder.channels();
    let rate = decoder.sample_rate();
    let width = usize::from(channels.get());
    let frames = (rate.get().saturating_mul(MAX_SECONDS) as usize).min(MAX_SAMPLES / width);
    let limit = frames * width;
    let mut samples = decoder
        .take(limit + width)
        .map(|sample| if sample.is_finite() { sample } else { 0.0 })
        .collect::<Vec<_>>();
    if samples.len() > limit {
        samples.truncate(limit);
        let fade = (rate.get() as usize / 200).max(1);
        for (i, frame) in samples.chunks_exact_mut(width).rev().take(fade).enumerate() {
            let gain = i as f32 / fade as f32;
            for sample in frame {
                *sample *= gain;
            }
        }
    } else {
        samples.truncate(samples.len() / width * width);
    }
    if samples.is_empty() {
        return Err("No audio frames in sample".into());
    }
    Ok(SamplesBuffer::new(channels, rate, samples))
}

pub(in crate::desktop) fn play(
    clip: &SamplesBuffer,
    output: &mut AudioOutput,
    level: f32,
) -> AudioResult<Player> {
    play_source(clip.clone(), output, level)
}

pub(in crate::desktop) fn play_source(
    clip: impl Source + Send + 'static,
    output: &mut AudioOutput,
    level: f32,
) -> AudioResult<Player> {
    let (voice, source) = Player::new();
    voice.set_volume(level);
    voice.append(clip);
    output.mixer()?.add(source);
    Ok(voice)
}

#[cfg(test)]
mod tests {
    use rodio::nz;

    use super::*;
    use crate::desktop::audio::{metered_mixer, recording};

    fn stereo_wav(path: &Path, samples: impl IntoIterator<Item = f32>) {
        let mut wav = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 8_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for sample in samples {
            wav.write_sample(sample).unwrap();
        }
        wav.finalize().unwrap();
    }

    #[test]
    fn a_one_shot_mixes_with_a_deck_and_is_captured_by_the_master_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.wav");
        stereo_wav(&path, [0.25, -0.5, 0.5, -0.75]);
        let clip = decode(&path).unwrap();

        let rate = nz!(8_000);
        let (mixer, mut mix) = metered_mixer(nz!(2), rate, Default::default());
        let mut output = AudioOutput::with_test_mixer(mixer.clone());
        let (capture, progress, blocks) = recording::capture();
        assert!(mix.recording_port().try_send(capture).is_ok());
        mixer.add(SamplesBuffer::new(nz!(2), rate, [0.125; 6]));
        let voice = play(&clip, &mut output, 0.5).unwrap();
        let expected = [0.25, -0.125, 0.375, -0.25, 0.125, 0.125];
        assert_eq!(mix.by_ref().take(6).collect::<Vec<_>>(), expected);
        assert!(voice.empty());

        progress.stop();
        assert_eq!(mix.next(), Some(0.0));
        assert_eq!(blocks.recv().unwrap().samples(), &expected);
    }

    #[test]
    fn samples_end_at_the_decode_limit_with_a_short_fade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.wav");
        stereo_wav(&path, std::iter::repeat_n(0.25, 16_000 * 11));
        let samples = decode(&path).unwrap().collect::<Vec<_>>();
        assert_eq!(samples.len(), 16_000 * 10);
        assert_eq!(samples[0], 0.25);
        assert_eq!(&samples[samples.len() - 2..], &[0.0, 0.0]);
    }
}
