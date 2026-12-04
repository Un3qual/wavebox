//! Fit a constant-tempo pulse to beat events or decoded audio.

mod fit;
mod pulse;

pub use fit::{Estimate, fit_grid};
pub use pulse::detect_pulse;

/// A constant tempo and its reference position in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeatGrid {
    pub bpm: f64,
    pub first_beat: f64,
}

impl BeatGrid {
    const MIN_PERIOD_SECONDS: f64 = 60.0 / 400.0;
    const MAX_PERIOD_SECONDS: f64 = 60.0 / 20.0;
    const BEATS_PER_BAR: i64 = 4;

    fn new(bpm: f64, first_beat: f64, duration: f64) -> Result<Self, &'static str> {
        if !(20.0..=400.0).contains(&bpm) || !(0.0..=duration).contains(&first_beat) {
            return Err("Beat grid falls outside the supported bounds.");
        }
        Ok(Self { bpm, first_beat })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_steady_beats_with_quantized_model_timestamps() {
        let period = 60.0 / 128.0;
        let beats: Vec<_> = (0..100)
            .map(|i| (((0.17 + i as f64 * period) * 50.0).round() / 50.0) as f32)
            .collect();
        let bars: Vec<_> = beats.iter().step_by(4).copied().collect();
        let estimate = fit_grid(&beats, &bars, 50.0).unwrap();
        assert!((estimate.grid.bpm - 128.0).abs() < 0.04);
        assert!((estimate.grid.first_beat - 0.17).abs() < 0.01);
        assert!(estimate.bar_aligned);
    }

    #[test]
    fn detects_a_pulse_under_offbeat_percussion() {
        let rate = 8_000usize;
        let period = 60.0 / 123.0;
        let mut audio = vec![0.0; 36 * rate];
        for beat in 0..70 {
            let time = 0.24 + beat as f64 * period;
            for (offset, amplitude, hz) in [(0.0, 0.7, 95.0), (0.5, 0.09, 1_800.0)] {
                let start = ((time + offset * period) * rate as f64) as usize;
                for (index, sample) in audio[start..start + 240].iter_mut().enumerate() {
                    let seconds = index as f64 / rate as f64;
                    *sample += (amplitude
                        * (1.0 - index as f64 / 240.0)
                        * (std::f64::consts::TAU * hz * seconds).sin())
                        as f32;
                }
            }
        }
        let estimate = detect_pulse(audio, 1, rate as u32).unwrap();
        assert!((estimate.grid.bpm - 123.0).abs() < 0.1, "{estimate:?}");
        assert!(
            (estimate.grid.first_beat - 0.24).abs() < 0.02,
            "{estimate:?}"
        );
        assert!(!estimate.bar_aligned);
    }

    #[test]
    fn silence_does_not_produce_a_grid() {
        assert!(detect_pulse(std::iter::repeat_n(0.0, 48_000), 1, 8_000).is_err());
    }
}

#[cfg(feature = "neural")]
pub mod neural;
