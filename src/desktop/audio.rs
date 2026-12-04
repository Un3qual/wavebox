use std::{
    num::NonZeroU32,
    sync::{Arc, mpsc},
};

use rodio::{
    Player,
    buffer::SamplesBuffer,
    nz,
    stream::{DeviceSinkBuilder, DeviceSinkError, MixerDeviceSink},
};

use crate::fixture::{FIXTURE_TRACKS, SAMPLE_RATE, fixture_samples};

const PREVIEW_SAMPLE_RATE: NonZeroU32 = NonZeroU32::new(SAMPLE_RATE).unwrap();

pub(super) struct PreviewTrack {
    pub title: &'static str,
    pub samples: Vec<f32>,
    pub waveform: Arc<[f32]>,
}

pub(super) fn tracks() -> [PreviewTrack; FIXTURE_TRACKS.len()] {
    FIXTURE_TRACKS.map(|track| {
        let samples: Vec<_> = fixture_samples(track.tone_hz)
            .map(|sample| f32::from(sample) / 32_768.0)
            .collect();
        let waveform = peaks(&samples, 480).into();
        PreviewTrack {
            title: track.title,
            samples,
            waveform,
        }
    })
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

    pub fn frame(&self, frames: usize) -> usize {
        match &self.player {
            Some(player) if player.empty() => frames,
            Some(player) => {
                let played = (player.get_pos().as_secs_f64() * f64::from(SAMPLE_RATE)) as usize;
                self.anchor.saturating_add(played).min(frames)
            }
            None => self.anchor,
        }
    }

    pub fn toggle(&mut self, samples: &[f32]) -> Result<(), DeviceSinkError> {
        if self.is_playing() {
            self.stop_at(self.frame(samples.len()));
            return Ok(());
        }
        if self.frame(samples.len()) == samples.len() {
            self.stop_at(0);
        }
        self.play(samples)
    }

    pub fn seek(&mut self, fraction: f32, samples: &[f32]) -> Result<(), DeviceSinkError> {
        let resume = self.is_playing();
        let frame = frame_at(fraction, samples.len());
        self.stop_at(frame);
        if resume && frame < samples.len() {
            self.play(samples)?;
        }
        Ok(())
    }

    pub fn stop_at(&mut self, frame: usize) {
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self.anchor = frame;
    }

    pub fn tick(&mut self, frames: usize) -> Result<bool, String> {
        if let Some(error) = self
            .stream_errors
            .as_ref()
            .and_then(|errors| errors.try_recv().ok())
        {
            self.stop_at(self.frame(frames));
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

    fn play(&mut self, samples: &[f32]) -> Result<(), DeviceSinkError> {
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
            // Build the short preview buffer before handing it to the mixer.
            player.append(SamplesBuffer::new(
                nz!(1),
                PREVIEW_SAMPLE_RATE,
                samples[self.anchor..].to_vec(),
            ));
            self.player = Some(player);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(transport.tick(1_000), Err("device disconnected".to_owned()));
        assert_eq!(transport.frame(1_000), 441);
        assert!(!transport.is_playing());
        assert!(transport.stream_errors.is_none());
        assert_eq!(transport.tick(1_000), Ok(false));
    }
}
