pub(in crate::desktop) mod sequence;

use std::{
    fs::File,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use rodio::{
    ChannelCount, Decoder, Player, SampleRate, Source, buffer::SamplesBuffer,
    queue::SourcesQueueOutput,
};

use crate::{
    CensorEffect, CensorRegion,
    catalog::sampler::{PlaybackMode, SampleRegion},
};

use super::{AudioOutput, AudioResult, LoopFrames, PreviewAudio, censor::CensorFrames};

const MAX_SECONDS: u32 = 10;
const MAX_SAMPLES: usize = 1_000_000;

fn frame_at(rate: SampleRate, position_us: i64) -> AudioResult<usize> {
    let frame = (u128::try_from(position_us)? * u128::from(rate.get()) + 500_000) / 1_000_000;
    Ok(usize::try_from(frame)?)
}

fn sample_index(frame: usize, width: usize) -> AudioResult<usize> {
    frame
        .checked_mul(width)
        .ok_or_else(|| "Invalid sampler frame position".into())
}

fn finite(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

pub(in crate::desktop) fn decode_with_censor(
    path: &Path,
    region: Option<SampleRegion>,
    censor_regions: &[CensorRegion],
) -> AudioResult<SamplesBuffer> {
    let mut decoder = Decoder::try_from(File::open(path)?)?;
    let channels = decoder.channels();
    let rate = decoder.sample_rate();
    let width = usize::from(channels.get());
    let frames = (rate.get().saturating_mul(MAX_SECONDS) as usize).min(MAX_SAMPLES / width);
    let limit = frames * width;
    let (start, count) = if let Some(region) = region {
        let start = frame_at(rate, region.start_us)?;
        let end = frame_at(rate, region.end_us)?;
        let count = end.saturating_sub(start);
        if count == 0 || count > frames {
            return Err("Capture a nonempty loop within the sampler's 10-second limit".into());
        }
        (start, count * width)
    } else {
        (0, limit + width)
    };
    let mut samples = decoder
        .by_ref()
        .skip(sample_index(start, width)?)
        .take(count)
        .map(finite)
        .collect::<Vec<_>>();
    if region.is_some() && samples.len() != count {
        return Err("The saved loop extends past the decoded audio".into());
    }
    let truncated = samples.len() > limit;
    let captured_frames = samples.len() / width;
    samples.truncate(samples.len().min(limit) / width * width);
    if samples.is_empty() {
        return Err("No audio frames in sample".into());
    }
    if !censor_regions.is_empty() {
        let clip_end = start + samples.len() / width;
        let mut overlapping = Vec::new();
        let mut needed_end = start + captured_frames;
        for region in censor_regions {
            let first = frame_at(rate, region.start_us)?;
            let last = frame_at(rate, region.end_us)?;
            if first < clip_end && last > start && first < last {
                overlapping.push((first, last, region.effect));
                if region.effect == CensorEffect::SlipReverse {
                    needed_end = needed_end.max(last);
                }
            }
        }
        // A relinked file can end inside a saved reverse region. Discover its actual
        // end before reflection, without storing the audio between the clip and that end.
        let captured_end = start + captured_frames;
        let further_samples = sample_index(needed_end - captured_end, width)?;
        let media_end = captured_end + decoder.take(further_samples).count() / width;
        for (first, last, effect) in overlapping {
            if let Some(bounds) = LoopFrames::new(first, last.min(media_end), media_end) {
                bake_region(
                    path,
                    channels,
                    rate,
                    start,
                    &mut samples,
                    CensorFrames { bounds, effect },
                )?;
            }
        }
    }
    if truncated {
        let fade = (rate.get() as usize / 200).max(1);
        for (i, frame) in samples.chunks_exact_mut(width).rev().take(fade).enumerate() {
            let gain = i as f32 / fade as f32;
            for sample in frame {
                *sample *= gain;
            }
        }
    }
    Ok(SamplesBuffer::new(channels, rate, samples))
}

pub(in crate::desktop) fn export_loop_wav(clip: SamplesBuffer, path: &Path) -> AudioResult<()> {
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let spec = hound::WavSpec {
        channels: clip.channels().get(),
        sample_rate: clip.sample_rate().get(),
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(std::io::BufWriter::new(staged.as_file_mut()), spec)?;
    for sample in clip {
        let pcm = (finite(sample).clamp(-1.0, 1.0) * 32768.0).round() as i16;
        writer.write_sample(pcm)?;
    }
    writer.finalize()?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(path)?;
    Ok(())
}

fn bake_region(
    path: &Path,
    channels: ChannelCount,
    rate: SampleRate,
    clip_start: usize,
    samples: &mut [f32],
    region: CensorFrames,
) -> AudioResult<()> {
    let width = usize::from(channels.get());
    let clip_end = clip_start + samples.len() / width;
    let start = region.bounds.start.max(clip_start);
    let end = region.bounds.end.min(clip_end);
    if end <= start {
        return Ok(());
    }
    let destination = &mut samples[(start - clip_start) * width..(end - clip_start) * width];
    if region.effect == CensorEffect::Mute {
        destination.fill(0.0);
        return Ok(());
    }
    if start != region.bounds.start || end != region.bounds.end {
        // Fetch the reflected source frames before reversing the result into the crop.
        let source_start = region.reversed_frame(end - 1);
        let decoder = Decoder::try_from(File::open(path)?)?;
        if decoder.channels() != channels || decoder.sample_rate() != rate {
            return Err("Sample source format changed while rendering Active Censor".into());
        }
        let mut reflected = decoder.skip(sample_index(source_start, width)?);
        for sample in destination.iter_mut() {
            *sample = finite(
                reflected
                    .next()
                    .ok_or("The Active Censor region extends past the decoded audio")?,
            );
        }
    }
    destination.reverse();
    for frame in destination.chunks_exact_mut(width) {
        frame.reverse();
    }
    Ok(())
}

pub(in crate::desktop) fn scratch_audio(
    clip: SamplesBuffer,
    clip_region: Option<SampleRegion>,
    censor_regions: &[CensorRegion],
) -> AudioResult<PreviewAudio> {
    let channels = clip.channels();
    let rate = clip.sample_rate();
    let mut audio = PreviewAudio::new(clip.collect(), channels, rate);
    let start = frame_at(rate, clip_region.map_or(0, |region| region.start_us))?;
    let mut baked_reverse = Vec::new();
    for region in censor_regions
        .iter()
        .filter(|region| region.effect == CensorEffect::SlipReverse)
    {
        let offset = |position| {
            frame_at(rate, position).map(|frame| frame.saturating_sub(start).min(audio.frames))
        };
        if let Some(bounds) = LoopFrames::new(
            offset(region.start_us)?,
            offset(region.end_us)?,
            audio.frames,
        ) {
            baked_reverse.push(CensorFrames {
                bounds,
                effect: region.effect,
            });
        }
    }
    audio.baked_reverse = baked_reverse.into();
    Ok(audio)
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

pub(in crate::desktop) fn play_synced_loop(
    clip: &SamplesBuffer,
    output: &mut AudioOutput,
    level: f32,
    speed: f32,
    delay: Duration,
) -> AudioResult<(Player, LoopTempo)> {
    let source = LoopSource {
        start: clip.clone(),
        current: clip.clone(),
    };
    let tempo = LoopTempo(Arc::new(AtomicU32::new(speed.to_bits())));
    let source = SyncedLoop::new(source, tempo.clone(), speed).delay(delay);
    let voice = play_source(source, output, level)?;
    Ok((voice, tempo))
}

#[derive(Clone)]
pub(in crate::desktop) struct LoopTempo(Arc<AtomicU32>);

impl LoopTempo {
    pub fn set_speed(&self, speed: f32) {
        if (0.25..=4.0).contains(&speed) {
            self.0.store(speed.to_bits(), Ordering::Relaxed);
        }
    }
}

struct SyncedLoop {
    source: LoopSource,
    tempo: LoopTempo,
    speed: f32,
    ramp_step: f32,
    frames: [Box<[f32]>; 2],
    channel: usize,
    phase: f32,
}

impl SyncedLoop {
    fn new(mut source: LoopSource, tempo: LoopTempo, speed: f32) -> Self {
        let channels = usize::from(source.channels().get());
        let frames = std::array::from_fn(|_| source.by_ref().take(channels).collect());
        Self {
            ramp_step: (source.sample_rate().get() as f32 * 0.01).max(1.0).recip(),
            source,
            tempo,
            speed,
            frames,
            channel: 0,
            phase: 0.0,
        }
    }
}

impl Iterator for SyncedLoop {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.channel == 0 {
            let speed = f32::from_bits(self.tempo.0.load(Ordering::Relaxed));
            self.speed += (speed - self.speed).clamp(-self.ramp_step, self.ramp_step);
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.frames.swap(0, 1);
                for sample in &mut self.frames[1] {
                    *sample = self.source.next()?;
                }
            }
        }
        let first = self.frames[0][self.channel];
        let next = self.frames[1][self.channel];
        let sample = first + (next - first) * self.phase;
        self.channel += 1;
        if self.channel == self.frames[0].len() {
            self.channel = 0;
            self.phase += self.speed;
        }
        Some(sample)
    }
}

impl Source for SyncedLoop {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.source.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.source.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        None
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

    #[test]
    fn a_playing_synced_loop_changes_rate_in_place() {
        let rate = nz!(8_000);
        let count = 8_000;
        let clip = SamplesBuffer::new(
            nz!(2),
            rate,
            (0..count)
                .flat_map(|frame| {
                    let value = frame as f32 / 8_000.0;
                    [value, -value]
                })
                .collect::<Vec<_>>(),
        );
        let (mut output, mix) = AudioOutput::with_test_recording(nz!(2), rate);
        let (_voice, tempo) =
            play_synced_loop(&clip, &mut output, 1.0, 1.0, Duration::ZERO).unwrap();
        let mut left = mix.step_by(2);
        let old = left.by_ref().nth(799).unwrap();
        tempo.set_speed(2.0);
        let new = left.by_ref().nth(799).unwrap();
        assert!((old - 0.1).abs() < 0.01);
        assert!((new - 0.3).abs() < 0.02);
    }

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
    fn exporting_a_captured_sample_writes_its_stereo_range_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.wav");
        let destination = root.path().join("loop.wav");
        stereo_wav(&source, [0.1, 0.2, 0.25, -0.25, 0.5, -0.5, 0.3, 0.4]);
        let clip = decode_with_censor(
            &source,
            Some(SampleRegion {
                start_us: 125,
                end_us: 375,
            }),
            &[],
        )
        .unwrap();
        export_loop_wav(clip.clone(), &destination).unwrap();
        let mut exported = hound::WavReader::open(&destination).unwrap();
        assert_eq!(exported.spec().channels, 2);
        assert_eq!(exported.spec().sample_rate, 8_000);
        assert_eq!(
            exported
                .samples::<i16>()
                .collect::<hound::Result<Vec<_>>>()
                .unwrap(),
            [8192, -8192, 16384, -16384]
        );
        assert!(export_loop_wav(clip, &source).is_err());
    }

    #[test]
    fn sampler_censor_reflects_partial_reversals_in_original_track_frames() {
        use crate::{CensorEffect, CensorRegion};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("censor.wav");
        stereo_wav(
            &path,
            (1..=10).flat_map(|i| [i as f32 / 16.0, -i as f32 / 16.0]),
        );
        let time = |frame: i64| frame * 125;
        let regions = [
            CensorRegion {
                start_us: time(1),
                end_us: time(3),
                effect: CensorEffect::Mute,
            },
            CensorRegion {
                start_us: time(3),
                end_us: time(8),
                effect: CensorEffect::SlipReverse,
            },
        ];
        let clip = decode_with_censor(
            &path,
            Some(SampleRegion {
                start_us: time(2),
                end_us: time(6),
            }),
            &regions,
        )
        .unwrap();
        let expected = [0, 8, 7, 6]
            .into_iter()
            .flat_map(|i| [i as f32 / 16.0, -i as f32 / 16.0])
            .collect::<Vec<_>>();
        assert_eq!(clip.clone().collect::<Vec<_>>(), expected);

        let (mut output, mut master) = AudioOutput::with_test_recording(nz!(2), nz!(8_000));
        let _voice = play(&clip, &mut output, 1.0, PlaybackMode::OneShot).unwrap();
        assert_eq!(
            master.by_ref().take(expected.len()).collect::<Vec<_>>(),
            expected
        );
        let scratch = scratch_audio(
            clip,
            Some(SampleRegion {
                start_us: time(2),
                end_us: time(6),
            }),
            &regions,
        )
        .unwrap();
        assert_eq!(scratch.samples.as_ref(), expected);
        let forward = std::sync::Arc::new(super::super::PlaybackControl::new(0, 1.0));
        assert_eq!(
            scratch
                .source(0, None, forward)
                .take(expected.len())
                .collect::<Vec<_>>(),
            expected
        );
        let last = scratch.frames - 1;
        let backward = std::sync::Arc::new(super::super::PlaybackControl::new(last, 1.0));
        backward.set_motion_modes(false, true);
        assert_eq!(
            scratch
                .source(last, None, backward)
                .take(expected.len())
                .collect::<Vec<_>>(),
            [0.5, -0.5, 0.4375, -0.4375, 0.375, -0.375, 0.0, 0.0]
        );
    }

    #[test]
    fn sampler_censor_uses_decoded_end_for_a_reverse_region_extending_past_media() {
        use crate::{CensorEffect, CensorRegion};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.wav");
        stereo_wav(
            &path,
            (1..=6).flat_map(|i| [i as f32 / 8.0, -i as f32 / 8.0]),
        );
        let reverse = CensorRegion {
            start_us: 250,
            end_us: 1_000,
            effect: CensorEffect::SlipReverse,
        };
        let clip = decode_with_censor(
            &path,
            Some(SampleRegion {
                start_us: 125,
                end_us: 500,
            }),
            &[reverse],
        )
        .unwrap();
        assert_eq!(
            clip.collect::<Vec<_>>(),
            [0.25, -0.25, 0.75, -0.75, 0.625, -0.625]
        );
        let whole = decode_with_censor(&path, None, &[reverse]).unwrap();
        assert_eq!(
            whole.collect::<Vec<_>>(),
            [
                0.125, -0.125, 0.25, -0.25, 0.75, -0.75, 0.625, -0.625, 0.5, -0.5, 0.375, -0.375
            ]
        );
    }

    #[test]
    fn a_one_shot_mixes_with_a_deck_and_is_captured_by_the_master_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.wav");
        stereo_wav(&path, [0.25, -0.5, 0.5, -0.75]);
        let clip = decode_with_censor(&path, None, &[]).unwrap();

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
        let clip = decode_with_censor(&path, Some(region), &[]).unwrap();
        assert!(
            decode_with_censor(
                &path,
                Some(SampleRegion {
                    end_us: 625,
                    ..region
                }),
                &[],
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
        let samples = decode_with_censor(&path, None, &[])
            .unwrap()
            .collect::<Vec<_>>();
        assert_eq!(samples.len(), 16_000 * 10);
        assert_eq!(samples[0], 0.25);
        assert_eq!(&samples[samples.len() - 2..], &[0.0, 0.0]);
    }
}
