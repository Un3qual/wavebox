use std::sync::Arc;

use crate::{GridAnchor, desktop::beatgrid::BeatGrid};

#[derive(Default)]
pub(super) struct Metronome {
    pub grid: Arc<[GridAnchor]>,
    previous: Option<f64>,
    next_beat: f64,
    remaining: u32,
    accented: bool,
    pub sample: f32,
}

impl Metronome {
    pub fn reset(&mut self) {
        self.previous = None;
        self.remaining = 0;
        self.sample = 0.0;
    }

    pub fn advance(&mut self, phase: f64, step: f64, rate: u32, level: u8) {
        if level == 0 || step <= 0.0 || self.grid.is_empty() {
            self.reset();
            return;
        }
        let duration = (rate / 85).max(1);
        let position = phase * 1_000_000.0 / f64::from(rate);
        let grid = BeatGrid(&self.grid);
        if self.previous.is_none_or(|previous| position < previous) {
            let frame_us = step * 1_000_000.0 / f64::from(rate);
            self.next_beat = grid.next(position - frame_us).unwrap_or(f64::INFINITY);
            self.remaining = 0;
        }
        self.previous = Some(position);
        if position >= self.next_beat {
            let anchor = self
                .grid
                .partition_point(|anchor| anchor.start_us as f64 <= self.next_beat)
                .saturating_sub(1);
            let beats = self.grid[anchor]
                .meter
                .split_once('/')
                .and_then(|(beats, _)| beats.parse::<i64>().ok())
                .filter(|beats| *beats > 0)
                .unwrap_or(4);
            self.accented = grid
                .ordinal_at(self.next_beat)
                .is_some_and(|beat| beat.rem_euclid(beats) == 0);
            self.remaining = duration;
            self.next_beat = grid.next(position).unwrap_or(f64::INFINITY);
        }
        self.sample = if self.remaining == 0 {
            0.0
        } else {
            let time = (duration - self.remaining) as f32 / rate as f32;
            let envelope = self.remaining as f32 / duration as f32;
            let frequency = if self.accented { 1_760.0 } else { 1_170.0 };
            let sample = (std::f32::consts::TAU * frequency * time).sin();
            self.remaining -= 1;
            sample * envelope * envelope * f32::from(level) * 0.045
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_follows_tempo_and_restarts_after_a_loop_wrap() {
        let mut metro = Metronome {
            grid: Arc::new([GridAnchor {
                start_us: 0,
                bpm: 120.0,
                meter: "4/4".into(),
                beat: 1,
            }]),
            ..Metronome::default()
        };
        let rate = 8_000;
        let render = |metro: &mut Metronome, start, frames| {
            (start..start + frames)
                .map(|frame| {
                    metro.advance(f64::from(frame * 2), 2.0, rate, 2);
                    metro.sample
                })
                .collect::<Vec<_>>()
        };
        let first = render(&mut metro, 0, 2_200);
        assert!(first[1..90].iter().any(|sample| sample.abs() > 0.04));
        assert!(first[100..2_000].iter().all(|sample| *sample == 0.0));
        assert!(first[2_001..2_090].iter().any(|sample| sample.abs() > 0.04));
        let wrapped = render(&mut metro, 0, 100);
        assert_eq!(wrapped, first[..100]);
    }
}
