use std::{
    error::Error,
    fs::File,
    num::NonZeroU32,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use rodio::{
    Decoder, Player, Source,
    mixer::Mixer,
    nz,
    stream::{DeviceSinkBuilder, MixerDeviceSink},
};

use crate::fixture::{SAMPLE_RATE, fixture_samples};

type AudioResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

pub(super) struct PreviewAudio {
    samples: Arc<[f32]>,
    channels: rodio::ChannelCount,
    pub frames: usize,
    pub sample_rate: NonZeroU32,
    pub waveform: Arc<[f32]>,
    pub detail: Arc<[f32]>,
}

impl PreviewAudio {
    pub fn fixture(tone_hz: u16) -> Self {
        let samples = fixture_samples(tone_hz)
            .map(|sample| f32::from(sample) / 32_768.0)
            .collect();
        Self::new(samples, nz!(1), NonZeroU32::new(SAMPLE_RATE).unwrap())
    }

    pub fn from_file(path: &Path) -> AudioResult<Self> {
        let decoder = Decoder::try_from(File::open(path)?)?;
        let channels = decoder.channels();
        let sample_rate = decoder.sample_rate();
        let mut samples: Vec<_> = decoder.collect();
        let channels_per_frame = usize::from(channels.get());
        samples.truncate(samples.len() / channels_per_frame * channels_per_frame);
        if samples.is_empty() {
            return Err("No audio frames were decoded".into());
        }
        Ok(Self::new(samples, channels, sample_rate))
    }

    fn new(samples: Vec<f32>, channels: rodio::ChannelCount, sample_rate: NonZeroU32) -> Self {
        let frames = samples.len() / usize::from(channels.get());
        let columns = (frames.saturating_mul(160) / sample_rate.get() as usize).max(480);
        let detail = peaks(&samples, columns);
        let waveform = peaks(&detail, 480).into();
        Self {
            samples: samples.into(),
            channels,
            frames,
            sample_rate,
            waveform,
            detail: detail.into(),
        }
    }

    pub fn duration_at(&self, frame: usize) -> Duration {
        Duration::from_secs_f64(frame as f64 / f64::from(self.sample_rate.get()))
    }

    pub fn frame_at_us(&self, position: i64) -> usize {
        let frames =
            (position.max(0) as u128 * u128::from(self.sample_rate.get()) + 500_000) / 1_000_000;
        usize::try_from(frames)
            .unwrap_or(self.frames)
            .min(self.frames)
    }

    fn source(
        &self,
        start: usize,
        looping: Option<LoopFrames>,
        control: Arc<PlaybackControl>,
    ) -> PlaybackSource {
        let end = looping.map_or(self.frames, |range| range.end);
        PlaybackSource {
            samples: self.samples.clone(),
            channels: self.channels,
            rate: self.sample_rate,
            phase: start.min(end) as f64,
            channel: 0,
            end,
            repeat: looping.map(|range| range.start),
            control,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LoopFrames {
    pub start: usize,
    pub end: usize,
}

impl LoopFrames {
    pub fn new(start: usize, end: usize, frames: usize) -> Option<Self> {
        (start < end && end <= frames).then_some(Self { start, end })
    }

    fn contains(self, frame: usize) -> bool {
        (self.start..self.end).contains(&frame)
    }
}

struct PlaybackControl {
    frame: AtomicUsize,
    speed: AtomicU32,
}

impl PlaybackControl {
    fn new(frame: usize, speed: f32) -> Self {
        Self {
            frame: AtomicUsize::new(frame),
            speed: AtomicU32::new(speed.to_bits()),
        }
    }

    fn frame(&self) -> usize {
        self.frame.load(Ordering::Relaxed)
    }

    fn set_speed(&self, speed: f32) {
        self.speed.store(speed.to_bits(), Ordering::Relaxed);
    }

    fn speed(&self) -> f64 {
        f64::from(f32::from_bits(self.speed.load(Ordering::Relaxed)))
    }
}

struct PlaybackSource {
    samples: Arc<[f32]>,
    channels: rodio::ChannelCount,
    rate: NonZeroU32,
    phase: f64,
    channel: usize,
    end: usize,
    repeat: Option<usize>,
    control: Arc<PlaybackControl>,
}

impl Iterator for PlaybackSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let frame = self.phase as usize;
        if frame >= self.end {
            return None;
        }
        let channels = usize::from(self.channels.get());
        let first = self.samples[frame * channels + self.channel];
        let fraction = self.phase.fract() as f32;
        let sample = if fraction == 0.0 {
            first
        } else {
            let next = if frame + 1 < self.end {
                frame + 1
            } else {
                self.repeat.unwrap_or(frame)
            };
            let second = self.samples[next * channels + self.channel];
            first + (second - first) * fraction
        };
        self.channel += 1;
        if self.channel == channels {
            self.channel = 0;
            self.phase += self.control.speed();
            if self.phase >= self.end as f64 {
                self.phase = self.repeat.map_or(self.end as f64, |start| {
                    start as f64 + (self.phase - self.end as f64) % (self.end - start) as f64
                });
            }
            self.control
                .frame
                .store(self.phase as usize, Ordering::Relaxed);
        }
        Some(sample)
    }
}

impl Source for PlaybackSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> NonZeroU32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

fn peaks(samples: &[f32], columns: usize) -> Vec<f32> {
    let columns = columns.min(samples.len());
    (0..columns)
        .map(|column| {
            let start = column * samples.len() / columns;
            let end = (column + 1) * samples.len() / columns;
            samples[start..end]
                .iter()
                .map(|sample| sample.abs())
                .fold(0.0, f32::max)
        })
        .collect()
}

pub(super) fn frame_at(fraction: f32, frames: usize) -> usize {
    (fraction.clamp(0.0, 1.0) * frames as f32).round() as usize
}

#[derive(Default)]
pub(super) struct AudioOutput {
    sink: Option<MixerDeviceSink>,
    errors: Option<mpsc::Receiver<String>>,
}

impl AudioOutput {
    fn mixer(&mut self) -> AudioResult<&Mixer> {
        if self.sink.is_none() {
            let (sender, errors) = mpsc::sync_channel(1);
            let sink = DeviceSinkBuilder::from_default_device()?
                .with_error_callback(move |error| {
                    let _ = sender.try_send(error.to_string());
                })
                .open_sink_or_fallback()?;
            self.sink = Some(sink);
            self.errors = Some(errors);
        }
        self.sink
            .as_ref()
            .map(MixerDeviceSink::mixer)
            .ok_or_else(|| "Audio output unavailable".into())
    }

    pub fn take_error(&mut self) -> Option<String> {
        let error = self.errors.as_ref()?.try_recv().ok()?;
        self.errors = None;
        self.sink = None;
        Some(error)
    }
}

pub(super) struct Transport {
    playback: Option<(Player, Arc<PlaybackControl>)>,
    anchor: usize,
    loop_frames: Option<LoopFrames>,
    volume: f32,
    speed: f32,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            playback: None,
            anchor: 0,
            loop_frames: None,
            volume: 1.0,
            speed: 1.0,
        }
    }
}

impl Transport {
    pub fn is_playing(&self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|(player, _)| !player.empty())
    }

    pub fn frame(&self) -> usize {
        self.playback
            .as_ref()
            .map_or(self.anchor, |(_, control)| control.frame())
    }

    pub fn toggle(&mut self, audio: &PreviewAudio, output: &mut AudioOutput) -> AudioResult<()> {
        if self.is_playing() {
            self.park();
            return Ok(());
        }
        if self.frame() == audio.frames {
            self.stop_at(0);
        }
        self.play(audio, output)
    }

    pub fn seek(
        &mut self,
        fraction: f32,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        self.seek_frame(frame_at(fraction, audio.frames), audio, output)
    }

    pub fn seek_frame(
        &mut self,
        frame: usize,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        let resume = self.is_playing();
        let frame = frame.min(audio.frames);
        if self.loop_frames.is_some_and(|range| !range.contains(frame)) {
            self.loop_frames = None;
        }
        self.stop_at(frame);
        if resume && frame < audio.frames {
            self.play(audio, output)?;
        }
        Ok(())
    }

    pub fn audition(
        &mut self,
        range: LoopFrames,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        let mixer = output.mixer()?;
        self.stop_at(range.start);
        self.loop_frames = Some(range);
        self.start_player(mixer, audio);
        Ok(())
    }

    pub fn exit_loop(&mut self, audio: &PreviewAudio, output: &mut AudioOutput) -> AudioResult<()> {
        if self.loop_frames.is_some() {
            let resume = self.is_playing();
            self.park();
            self.loop_frames = None;
            if resume {
                self.play(audio, output)?;
            }
        }
        Ok(())
    }

    pub fn loop_frames(&self) -> Option<LoopFrames> {
        self.loop_frames
    }

    pub fn park(&mut self) {
        self.stop_at(self.frame());
    }

    pub fn reset(&mut self) {
        self.stop_at(0);
        self.loop_frames = None;
    }

    fn stop_at(&mut self, frame: usize) {
        if let Some((player, _)) = self.playback.take() {
            player.stop();
        }
        self.anchor = frame;
    }

    pub fn tick(&mut self, frames: usize) -> bool {
        if let Some((player, _)) = &self.playback {
            if player.empty() {
                self.stop_at(self.loop_frames.map_or(frames, |range| range.start));
            }
            return true;
        }
        false
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Some((player, _)) = &self.playback {
            player.set_volume(self.volume);
        }
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed;
        if let Some((_, control)) = &self.playback {
            control.set_speed(speed);
        }
    }

    fn play(&mut self, audio: &PreviewAudio, output: &mut AudioOutput) -> AudioResult<()> {
        self.start_player(output.mixer()?, audio);
        Ok(())
    }

    fn start_player(&mut self, mixer: &Mixer, audio: &PreviewAudio) {
        let (player, source) = Player::new();
        let control = Arc::new(PlaybackControl::new(self.anchor, self.speed));
        player.set_volume(self.volume);
        player.append(audio.source(self.anchor, self.loop_frames, control.clone()));
        // Rodio reads the queue's channel count and rate as soon as the mixer receives it.
        mixer.add(source);
        self.playback = Some((player, control));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_beatmatch_corrects_phase_and_crossfades_two_playing_tracks() {
        let rate = nz!(48_000);
        let click_track = |bpm, left| {
            let period = f64::from(rate.get()) * 60.0 / bpm;
            let samples = (0..144_000)
                .flat_map(|frame| {
                    let click = if f64::from(frame) % period < 90.0 {
                        0.5
                    } else {
                        0.0
                    };
                    if left { [click, 0.0] } else { [0.0, click] }
                })
                .collect();
            PreviewAudio::new(samples, nz!(2), rate)
        };
        let a = click_track(120.0, true);
        let b = click_track(124.0, false);
        let (mixer, mut output) = rodio::mixer::mixer(nz!(2), rate);
        let mut left = Transport::default();
        let mut right = Transport {
            anchor: 465,
            ..Transport::default()
        };
        let matched = 120.0 / 124.0;
        left.set_volume(0.5);
        right.set_volume(0.5);
        right.set_speed(matched * 0.98);
        left.start_player(&mixer, &a);
        right.start_player(&mixer, &b);
        assert_eq!(output.by_ref().take(48_000).count(), 48_000);
        assert_eq!(left.frame(), 24_000);
        assert!(right.frame().abs_diff(23_226) <= 1);

        let before_release = right.frame();
        right.set_speed(matched);
        assert_eq!(right.frame(), before_release);
        let mixed: Vec<_> = output.by_ref().take(96_400).collect();
        let onsets = |channel: usize| {
            mixed
                .chunks_exact(2)
                .enumerate()
                .filter(|(index, frame)| {
                    frame[channel] > 0.15
                        && (*index == 0 || mixed[(index - 1) * 2 + channel] <= 0.15)
                })
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        };
        let left_onsets = onsets(0);
        let right_onsets = onsets(1);
        assert_eq!(left_onsets.len(), 3);
        assert_eq!(right_onsets.len(), 3);
        assert!(
            left_onsets
                .into_iter()
                .zip(right_onsets)
                .all(|(a, b)| a.abs_diff(b) <= 2)
        );

        let played = (left.frame(), right.frame());
        left.set_volume(0.0);
        right.set_volume(1.0);
        let after: Vec<_> = output.by_ref().take(49_000).collect();
        assert!(after.chunks_exact(2).skip(500).all(|frame| frame[0] == 0.0));
        assert!(after.chunks_exact(2).any(|frame| frame[1] > 0.4));
        assert!(left.frame() > played.0 && right.frame() > played.1);
        assert!(left.is_playing() && right.is_playing());
    }

    #[test]
    fn changing_playback_speed_keeps_the_current_stereo_frame_and_phase() {
        let audio = PreviewAudio::new(
            (0..32)
                .flat_map(|frame| [frame as f32, -(frame as f32)])
                .collect(),
            nz!(2),
            nz!(48_000),
        );
        let control = Arc::new(PlaybackControl::new(4, 1.0));
        let mut source = audio.source(4, None, control.clone());
        assert_eq!(
            source.by_ref().take(4).collect::<Vec<_>>(),
            [4.0, -4.0, 5.0, -5.0]
        );
        control.set_speed(0.5);
        assert_eq!(
            source.by_ref().take(6).collect::<Vec<_>>(),
            [6.0, -6.0, 6.5, -6.5, 7.0, -7.0]
        );
        control.set_speed(1.0);
        assert_eq!(
            source.by_ref().take(4).collect::<Vec<_>>(),
            [7.5, -7.5, 8.5, -8.5]
        );
        assert_eq!(control.frame(), 9);
    }

    #[test]
    fn mixer_receives_the_first_stereo_frame_in_order() {
        let (mixer, output) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        let audio = PreviewAudio::new(vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6], nz!(2), nz!(48_000));
        let mut transport = Transport::default();
        transport.start_player(&mixer, &audio);
        assert_eq!(
            output.take(6).collect::<Vec<_>>(),
            [0.1, 0.2, 0.3, 0.4, 0.5, 0.6]
        );
    }

    #[test]
    fn two_transports_mix_and_change_levels_without_resetting_their_positions() {
        let (mixer, mut output) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        let a = PreviewAudio::new(vec![0.2; 24_000], nz!(2), nz!(48_000));
        let b = PreviewAudio::new(vec![0.6; 24_000], nz!(2), nz!(48_000));
        let mut left = Transport::default();
        let mut right = Transport::default();
        left.set_volume(1.0);
        right.set_volume(0.0);
        left.start_player(&mixer, &a);
        right.start_player(&mixer, &b);

        let mut sample_after_update = || output.by_ref().nth(1_999).unwrap();
        assert!((sample_after_update() - 0.2).abs() < 0.0001);
        let first_left = left.frame();
        let first_right = right.frame();
        left.set_volume(0.5);
        right.set_volume(0.5);
        assert!((sample_after_update() - 0.4).abs() < 0.0001);
        left.set_volume(0.0);
        right.set_volume(1.0);
        assert!((sample_after_update() - 0.6).abs() < 0.0001);
        assert!(left.frame() > first_left);
        assert!(right.frame() > first_right);
        left.reset();
        assert!((sample_after_update() - 0.6).abs() < 0.0001);
        assert!(right.is_playing());
    }

    #[test]
    fn loop_source_repeats_whole_stereo_frames_at_the_exact_boundary() {
        let audio = PreviewAudio::new(
            vec![0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7],
            nz!(2),
            nz!(48_000),
        );
        let loop_frames = LoopFrames::new(1, 3, audio.frames).unwrap();
        let captured = audio
            .source(2, Some(loop_frames), Arc::new(PlaybackControl::new(2, 1.0)))
            .take(10)
            .collect::<Vec<_>>();
        assert_eq!(captured, [0.4, 0.5, 0.2, 0.3, 0.4, 0.5, 0.2, 0.3, 0.4, 0.5]);
        let (mixer, output) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        let mut transport = Transport {
            anchor: 2,
            loop_frames: Some(loop_frames),
            ..Transport::default()
        };
        transport.start_player(&mixer, &audio);
        assert_eq!(output.take(captured.len()).collect::<Vec<_>>(), captured);
        assert!(LoopFrames::new(3, 3, audio.frames).is_none());
        assert!(LoopFrames::new(3, 5, audio.frames).is_none());
    }

    #[test]
    fn imported_stereo_wav_uses_its_own_frame_count_and_rate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wav");
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..4_800 {
            writer.write_sample(0i16).unwrap();
            writer.write_sample(i16::MAX).unwrap();
        }
        writer.finalize().unwrap();
        let audio = PreviewAudio::from_file(&path).unwrap();
        assert_eq!(audio.frames, 4_800);
        assert_eq!(audio.sample_rate.get(), 48_000);
        assert_eq!(audio.frame_at_us(25_000), 1_200);
        assert_eq!(audio.frame_at_us(-1), 0);
        assert_eq!(audio.frame_at_us(200_000), 4_800);
        assert_eq!(audio.duration_at(audio.frames), Duration::from_millis(100));
        assert_eq!(audio.channels.get(), 2);
        assert!(audio.waveform.iter().all(|peak| *peak > 0.9));
    }

    #[test]
    fn waveform_captures_each_bucket_and_the_last_sample() {
        assert_eq!(peaks(&[0.1, -0.4, 0.2, -0.6, 0.9], 2), [0.4, 0.9]);
        assert_eq!(peaks(&[0.6, -0.5], 10), [0.6, 0.5]);
        assert!(peaks(&[], 10).is_empty());
    }

    #[test]
    fn seek_maps_the_visible_track_to_frames_and_clamps() {
        assert_eq!(frame_at(-0.1, 800), 0);
        assert_eq!(frame_at(0.25, 800), 200);
        assert_eq!(frame_at(1.25, 800), 800);
        assert_eq!(frame_at(0.4, 0), 0);
    }

    #[test]
    fn output_failure_clears_the_stream_and_the_transport_keeps_its_position() {
        let (sender, receiver) = mpsc::channel();
        let mut output = AudioOutput {
            sink: None,
            errors: Some(receiver),
        };
        let mut transport = Transport {
            anchor: 441,
            ..Transport::default()
        };
        sender.send("device disconnected".to_owned()).unwrap();
        assert_eq!(output.take_error().as_deref(), Some("device disconnected"));
        transport.park();
        assert_eq!(transport.frame(), 441);
        assert!(!transport.is_playing());
        assert!(output.take_error().is_none());
    }
}
