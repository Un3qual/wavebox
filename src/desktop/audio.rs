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
    buffer::SamplesBuffer,
    nz,
    stream::{DeviceSinkBuilder, MixerDeviceSink},
};

use crate::fixture::{SAMPLE_RATE, fixture_samples};

type AudioResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

pub(super) struct PreviewAudio {
    buffer: SamplesBuffer,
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
            buffer: SamplesBuffer::new(channels, sample_rate, samples),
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
pub(super) struct Transport {
    player: Option<Player>,
    output: Option<MixerDeviceSink>,
    stream_errors: Option<mpsc::Receiver<String>>,
    // Position at the start of the current player, or the parked position when paused.
    anchor: usize,
}

impl Transport {
    pub fn is_playing(&self) -> bool {
        self.player.as_ref().is_some_and(|player| !player.empty())
    }

    pub fn frame(&self, frames: usize, rate: NonZeroU32) -> usize {
        match &self.player {
            Some(player) if player.empty() => frames,
            Some(player) => {
                let played = (player.get_pos().as_secs_f64() * f64::from(rate.get())) as usize;
                self.anchor.saturating_add(played).min(frames)
            }
            None => self.anchor,
        }
    }

    pub fn toggle(&mut self, audio: &PreviewAudio) -> AudioResult<()> {
        let frame = self.frame(audio.frames, audio.sample_rate);
        if self.is_playing() {
            self.stop_at(frame);
            return Ok(());
        }
        if frame == audio.frames {
            self.stop_at(0);
        }
        self.play(audio)
    }

    pub fn seek(&mut self, fraction: f32, audio: &PreviewAudio) -> AudioResult<()> {
        self.seek_frame(frame_at(fraction, audio.frames), audio)
    }

    pub fn seek_frame(&mut self, frame: usize, audio: &PreviewAudio) -> AudioResult<()> {
        let resume = self.is_playing();
        let frame = frame.min(audio.frames);
        self.stop_at(frame);
        if resume && frame < audio.frames {
            self.play(audio)?;
        }
        Ok(())
    }

    pub fn stop_at(&mut self, frame: usize) {
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self.anchor = frame;
    }

    pub fn tick(&mut self, frames: usize, rate: NonZeroU32) -> Result<bool, String> {
        if let Some(error) = self
            .stream_errors
            .as_ref()
            .and_then(|errors| errors.try_recv().ok())
        {
            self.stop_at(self.frame(frames, rate));
            self.output = None;
            self.stream_errors = None;
            return Err(error);
        }
        let Some(player) = &self.player else {
            return Ok(false);
        };
        if player.empty() {
            self.stop_at(frames);
        }
        Ok(true)
    }

    fn play(&mut self, audio: &PreviewAudio) -> AudioResult<()> {
        if self.output.is_none() {
            let (sender, errors) = mpsc::sync_channel(1);
            let output = DeviceSinkBuilder::from_default_device()?
                .with_error_callback(move |error| {
                    let _ = sender.try_send(error.to_string());
                })
                .open_sink_or_fallback()?;
            self.output = Some(output);
            self.stream_errors = Some(errors);
        }
        if let Some(output) = &self.output {
            let player = Player::connect_new(output.mixer());
            let mut buffer = audio.buffer.clone();
            buffer.try_seek(audio.duration_at(self.anchor))?;
            player.append(buffer);
            self.player = Some(player);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(audio.buffer.channels().get(), 2);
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
    fn output_failure_parks_the_preview_and_clears_the_stream() {
        let (sender, errors) = std::sync::mpsc::channel();
        let mut transport = Transport {
            stream_errors: Some(errors),
            anchor: 441,
            ..Transport::default()
        };
        sender.send("device disconnected".to_owned()).unwrap();
        assert_eq!(
            transport.tick(1_000, nz!(44_100)),
            Err("device disconnected".to_owned())
        );
        assert_eq!(transport.frame(1_000, nz!(44_100)), 441);
        assert!(!transport.is_playing());
        assert!(transport.stream_errors.is_none());
        assert_eq!(transport.tick(1_000, nz!(44_100)), Ok(false));
    }
}
