use std::{
    error::Error,
    fs::File,
    num::NonZeroU32,
    path::Path,
    sync::{Arc, mpsc},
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
        let waveform = peaks(&samples, 480).into();
        Self {
            samples: samples.into(),
            channels,
            frames,
            sample_rate,
            waveform,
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

    fn source(&self, start: usize, looping: Option<LoopFrames>) -> PlaybackSource {
        let channels = usize::from(self.channels.get());
        let end = looping.map_or(self.frames, |range| range.end);
        let start = start.min(end);
        PlaybackSource {
            samples: self.samples.clone(),
            channels: self.channels,
            rate: self.sample_rate,
            cursor: start * channels,
            end: end * channels,
            repeat: looping.map(|range| range.start * channels),
            duration: looping.is_none().then(|| self.duration_at(end - start)),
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

    fn position(self, anchor: usize, elapsed: usize) -> usize {
        let length = self.end - self.start;
        self.start + ((anchor - self.start) + elapsed % length) % length
    }
}

struct PlaybackSource {
    samples: Arc<[f32]>,
    channels: rodio::ChannelCount,
    rate: NonZeroU32,
    cursor: usize,
    end: usize,
    repeat: Option<usize>,
    duration: Option<Duration>,
}

impl Iterator for PlaybackSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.cursor == self.end {
            self.cursor = self.repeat?;
        }
        let sample = self.samples.get(self.cursor).copied()?;
        self.cursor += 1;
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
        self.duration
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
    player: Option<Player>,
    anchor: usize,
    loop_frames: Option<LoopFrames>,
    volume: f32,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            player: None,
            anchor: 0,
            loop_frames: None,
            volume: 1.0,
        }
    }
}

impl Transport {
    pub fn is_playing(&self) -> bool {
        self.player.as_ref().is_some_and(|player| !player.empty())
    }

    pub fn frame(&self, frames: usize, rate: NonZeroU32) -> usize {
        match &self.player {
            Some(player) if player.empty() => self.loop_frames.map_or(frames, |range| range.start),
            Some(player) => {
                let elapsed = (player.get_pos().as_secs_f64() * f64::from(rate.get())) as usize;
                self.loop_frames.map_or_else(
                    || self.anchor.saturating_add(elapsed).min(frames),
                    |range| range.position(self.anchor, elapsed),
                )
            }
            None => self.anchor,
        }
    }

    pub fn toggle(&mut self, audio: &PreviewAudio, output: &mut AudioOutput) -> AudioResult<()> {
        if self.is_playing() {
            self.park(audio);
            return Ok(());
        }
        if self.frame(audio.frames, audio.sample_rate) == audio.frames {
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
            self.park(audio);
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

    pub fn park(&mut self, audio: &PreviewAudio) {
        self.stop_at(self.frame(audio.frames, audio.sample_rate));
    }

    pub fn reset(&mut self) {
        self.stop_at(0);
        self.loop_frames = None;
    }

    fn stop_at(&mut self, frame: usize) {
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self.anchor = frame;
    }

    pub fn tick(&mut self, frames: usize) -> bool {
        if let Some(player) = &self.player {
            if player.empty() {
                self.stop_at(self.loop_frames.map_or(frames, |range| range.start));
            }
            return true;
        }
        false
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Some(player) = &self.player {
            player.set_volume(self.volume);
        }
    }

    fn play(&mut self, audio: &PreviewAudio, output: &mut AudioOutput) -> AudioResult<()> {
        self.start_player(output.mixer()?, audio);
        Ok(())
    }

    fn start_player(&mut self, mixer: &Mixer, audio: &PreviewAudio) {
        let (player, source) = Player::new();
        player.set_volume(self.volume);
        player.append(audio.source(self.anchor, self.loop_frames));
        // Rodio reads the queue's channel count and rate as soon as the mixer receives it.
        mixer.add(source);
        self.player = Some(player);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let first_left = left.frame(a.frames, a.sample_rate);
        let first_right = right.frame(b.frames, b.sample_rate);
        left.set_volume(0.5);
        right.set_volume(0.5);
        assert!((sample_after_update() - 0.4).abs() < 0.0001);
        left.set_volume(0.0);
        right.set_volume(1.0);
        assert!((sample_after_update() - 0.6).abs() < 0.0001);
        assert!(left.frame(a.frames, a.sample_rate) > first_left);
        assert!(right.frame(b.frames, b.sample_rate) > first_right);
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
            .source(2, Some(loop_frames))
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
        assert_eq!(loop_frames.position(2, 0), 2);
        assert_eq!(loop_frames.position(2, 1), 1);
        assert_eq!(loop_frames.position(2, 4), 2);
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
        let audio = PreviewAudio::fixture(110);
        let mut transport = Transport {
            anchor: 441,
            ..Transport::default()
        };
        sender.send("device disconnected".to_owned()).unwrap();
        assert_eq!(output.take_error().as_deref(), Some("device disconnected"));
        transport.park(&audio);
        assert_eq!(transport.frame(audio.frames, audio.sample_rate), 441);
        assert!(!transport.is_playing());
        assert!(output.take_error().is_none());
    }
}
