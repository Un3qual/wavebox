pub(in crate::desktop) mod sequence;

use std::{fs::File, path::Path, time::Duration};

use rodio::{
    ChannelCount, Decoder, Player, SampleRate, Source, buffer::SamplesBuffer,
    queue::SourcesQueueOutput,
};

use crate::catalog::sampler::{PlaybackMode, SampleRegion};

use super::{AudioOutput, AudioResult, PreviewAudio};

const MAX_SECONDS: u32 = 10;
const MAX_SAMPLES: usize = 1_000_000;

pub(in crate::desktop) fn decode(
    path: &Path,
    region: Option<SampleRegion>,
) -> AudioResult<SamplesBuffer> {
    let decoder = Decoder::try_from(File::open(path)?)?;
    let channels = decoder.channels();
    let rate = decoder.sample_rate();
    let width = usize::from(channels.get());
    let frames = (rate.get().saturating_mul(MAX_SECONDS) as usize).min(MAX_SAMPLES / width);
    let limit = frames * width;
    let (start, count) = if let Some(region) = region {
        let frame_at = |position_us: i64| -> AudioResult<usize> {
            let frame =
                (u128::try_from(position_us)? * u128::from(rate.get()) + 500_000) / 1_000_000;
            Ok(usize::try_from(frame)?)
        };
        let start = frame_at(region.start_us)?;
        let end = frame_at(region.end_us)?;
        let count = end.saturating_sub(start);
        if count == 0 || count > frames {
            return Err("Capture a nonempty loop within the sampler's 10-second limit".into());
        }
        let start = start
            .checked_mul(width)
            .ok_or("Invalid sampler loop position")?;
        (start, count * width)
    } else {
        (0, limit + width)
    };
    let mut samples = decoder
        .skip(start)
        .take(count)
        .map(|sample| if sample.is_finite() { sample } else { 0.0 })
        .collect::<Vec<_>>();
    if region.is_some() && samples.len() != count {
        return Err("The saved loop extends past the decoded audio".into());
    }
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

pub(in crate::desktop) fn scratch_audio(clip: SamplesBuffer) -> PreviewAudio {
    let channels = clip.channels();
    let rate = clip.sample_rate();
    PreviewAudio::new(clip.collect(), channels, rate)
}

pub(in crate::desktop) fn play(
    clip: &SamplesBuffer,
    output: &mut AudioOutput,
    level: f32,
    mode: PlaybackMode,
) -> AudioResult<Player> {
    if mode == PlaybackMode::Loop {
        play_source(
            LoopSource {
                start: clip.clone(),
                current: clip.clone(),
            },
            output,
            level,
        )
    } else {
        play_source(clip.clone(), output, level)
    }
}

// SamplesBuffer clones share the decoded samples, including at the loop boundary.
struct LoopSource {
    start: SamplesBuffer,
    current: SamplesBuffer,
}

impl Iterator for LoopSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        self.current.next().or_else(|| {
            self.current = self.start.clone();
            self.current.next()
        })
    }
}

impl Source for LoopSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.start.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.start.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub(in crate::desktop) fn play_source(
    clip: impl Source + Send + 'static,
    output: &mut AudioOutput,
    level: f32,
) -> AudioResult<Player> {
    let (voice, queue) = Player::new();
    let source = SampleVoice {
        queue,
        rate: clip.sample_rate(),
        channels: clip.channels(),
    };
    voice.set_volume(level);
    voice.append(clip);
    output.sampler_mixer()?.add(source);
    Ok(voice)
}

struct SampleVoice {
    queue: SourcesQueueOutput,
    rate: SampleRate,
    channels: ChannelCount,
}

impl Iterator for SampleVoice {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        self.queue.next()
    }
}

impl Source for SampleVoice {
    fn current_span_len(&self) -> Option<usize> {
        // Each voice queues one clip of fixed format. The queue's initial fallback
        // span would otherwise restart the mixer's resampler during the clip.
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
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
        let clip = decode(&path, None).unwrap();

        let rate = nz!(8_000);
        let (mixer, mut mix) = metered_mixer(nz!(2), rate, Default::default());
        let mut output = AudioOutput::with_test_mixer(mixer.clone());
        let (capture, progress, blocks) = recording::capture();
        assert!(mix.recording_port().try_send(capture).is_ok());
        mixer.add(SamplesBuffer::new(nz!(2), rate, [0.125; 6]));
        let voice = play(&clip, &mut output, 0.5, PlaybackMode::OneShot).unwrap();
        let expected = [0.25, -0.125, 0.375, -0.25, 0.125, 0.125];
        assert_eq!(mix.by_ref().take(6).collect::<Vec<_>>(), expected);
        assert!(voice.empty());

        progress.stop();
        assert_eq!(mix.next(), Some(0.0));
        assert_eq!(blocks.recv().unwrap().samples(), &expected);
    }

    #[test]
    fn a_loop_repeats_the_captured_stereo_region_and_reaches_the_master_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loop.wav");
        stereo_wav(&path, [0.0, 0.0, 0.25, -0.5, 0.5, -0.75, 1.0, 1.0]);
        let region = SampleRegion {
            start_us: 125,
            end_us: 375,
        };
        let clip = decode(&path, Some(region)).unwrap();
        assert!(
            decode(
                &path,
                Some(SampleRegion {
                    end_us: 625,
                    ..region
                })
            )
            .is_err()
        );

        let (mixer, mut mix) = metered_mixer(nz!(2), nz!(8_000), Default::default());
        let mut output = AudioOutput::with_test_mixer(mixer);
        let (capture, progress, blocks) = recording::capture();
        assert!(mix.recording_port().try_send(capture).is_ok());
        let voice = play(&clip, &mut output, 0.5, PlaybackMode::Loop).unwrap();
        let expected = [0.125, -0.25, 0.25, -0.375];
        for _ in 0..160 {
            assert_eq!(
                std::array::from_fn::<_, 4, _>(|_| mix.next().unwrap()),
                expected
            );
        }
        assert!(!voice.empty());
        progress.stop();
        voice.stop();
        assert!(mix.by_ref().skip(80).take(16).all(|sample| sample == 0.0));
        assert_eq!(&blocks.recv().unwrap().samples()[..4], &expected);
    }

    #[test]
    fn a_resampled_loop_keeps_its_phase_past_the_start_of_the_player_queue() {
        use rodio::source::UniformSourceIterator;

        let clip = SamplesBuffer::new(nz!(2), nz!(8_000), [0.5, -0.5, 0.25, -0.25]);
        let rate = nz!(11_025);
        let (mixer, mix) = metered_mixer(nz!(2), rate, Default::default());
        let mut output = AudioOutput::with_test_mixer(mixer);
        let _voice = play(&clip, &mut output, 1.0, PlaybackMode::Loop).unwrap();
        let expected = UniformSourceIterator::new(
            LoopSource {
                start: clip.clone(),
                current: clip,
            },
            nz!(2),
            rate,
        );
        for (i, (mixed, expected)) in mix.zip(expected).take(2_048).enumerate() {
            assert_eq!(mixed, expected, "sample {i}");
        }
    }

    #[test]
    fn samples_end_at_the_decode_limit_with_a_short_fade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.wav");
        stereo_wav(&path, std::iter::repeat_n(0.25, 16_000 * 11));
        let samples = decode(&path, None).unwrap().collect::<Vec<_>>();
        assert_eq!(samples.len(), 16_000 * 10);
        assert_eq!(samples[0], 0.25);
        assert_eq!(&samples[samples.len() - 2..], &[0.0, 0.0]);
    }
}
