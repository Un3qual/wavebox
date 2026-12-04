use gpui::{Bounds, Pixels, Window, fill, point, px, rgb, size};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WaveRange {
    pub start: f64,
    pub span: f64,
}

impl Default for WaveRange {
    fn default() -> Self {
        Self {
            start: 0.0,
            span: 1.0,
        }
    }
}

impl WaveRange {
    pub fn screen_fraction(self, track_fraction: f64) -> f64 {
        (track_fraction - self.start) / self.span
    }

    pub fn follow(self, playhead: f64) -> Self {
        Self {
            start: self.start.clamp(playhead - self.span, playhead),
            ..self
        }
    }

    pub fn zoom(self, factor: f64, playhead: f64, min_span: f64) -> Self {
        let span = (self.span * factor).clamp(min_span, 1.0);
        if span == 1.0 {
            return Self::default();
        }
        Self {
            start: playhead - self.screen_fraction(playhead) * span,
            span,
        }
    }

    pub fn dragged(self, anchor: usize, frame: usize, frames: usize) -> Self {
        let delta = (frame as f64 - anchor as f64) / frames as f64;
        Self {
            start: self.start + delta,
            ..self
        }
    }
}

/// Peak envelopes at successively coarser resolutions, computed once at load.
pub(super) struct Waveform {
    levels: Vec<Vec<f32>>,
    overview: Vec<f32>,
    frames: usize,
    frames_per_peak: usize,
}

impl Waveform {
    pub fn new(samples: &[f32], channels: usize, rate: usize) -> Self {
        let frames = samples.len() / channels;
        let frames_per_peak = (rate / 160).min(frames.div_ceil(480)).max(1);
        let base = samples
            .chunks(frames_per_peak * channels)
            .map(|chunk| {
                chunk
                    .iter()
                    .map(|sample| sample.abs())
                    .fold(0.0, f32::max)
                    .min(1.0)
                    .powf(0.55)
            })
            .collect();
        let mut levels: Vec<Vec<f32>> = vec![base];
        while let Some(previous) = levels.last().filter(|level| level.len() > 1) {
            levels.push(
                previous
                    .chunks(2)
                    .map(|pair| pair[0].max(*pair.last().unwrap()))
                    .collect(),
            );
        }
        let mut waveform = Self {
            levels,
            overview: Vec::new(),
            frames,
            frames_per_peak,
        };
        let columns = frames.min(480);
        waveform.overview = (0..columns)
            .map(|column| {
                waveform.peak(
                    column as f64 / columns as f64,
                    (column + 1) as f64 / columns as f64,
                )
            })
            .collect();
        waveform
    }

    fn overview_peak(&self, column: usize, columns: usize) -> f32 {
        let count = self.overview.len();
        let left = column * count / columns;
        let right = ((column + 1) * count).div_ceil(columns);
        self.overview[left..right]
            .iter()
            .copied()
            .fold(0.0, f32::max)
    }

    fn peak(&self, left: f64, right: f64) -> f32 {
        if right <= 0.0 || left >= 1.0 || right <= left {
            return 0.0;
        }
        let count = self.levels[0].len();
        let index = |fraction: f64| {
            (fraction * self.frames as f64 / self.frames_per_peak as f64).clamp(0.0, count as f64)
        };
        let mut left = index(left).floor() as usize;
        let mut right = index(right).ceil() as usize;
        let mut peak = 0.0_f32;
        // Fold the exact range from aligned blocks. Edge bins stay at their
        // original resolution, so a transient cannot bleed into nearby columns.
        for level in &self.levels {
            if left >= right {
                break;
            }
            if left % 2 == 1 {
                peak = peak.max(level[left]);
                left += 1;
            }
            if right % 2 == 1 {
                right -= 1;
                peak = peak.max(level[right]);
            }
            left /= 2;
            right /= 2;
        }
        peak
    }
}

pub(super) fn paint_columns(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    waveform: &Waveform,
    range: WaveRange,
    overview: bool,
    color: impl Fn(f32) -> u32,
) {
    let columns = (f32::from(bounds.size.width) / 3.0).ceil() as usize;
    let columns = if overview {
        columns.min(waveform.overview.len())
    } else {
        columns
    };
    if columns == 0 {
        return;
    }
    let width = bounds.size.width;
    let step = width / columns as f32;
    let bar_width = (step * 0.7).max(px(1.0));
    let mid = bounds.top() + bounds.size.height / 2.0;
    let origin = if overview {
        bounds.left() - width * range.start as f32
    } else {
        bounds.left()
    };
    let bin = range.span / columns as f64;
    for column in 0..columns {
        let x = origin + step * column as f32;
        let left = x.max(bounds.left());
        let right = (x + bar_width).min(bounds.right());
        if right <= left {
            continue;
        }
        let amplitude = if overview {
            waveform.overview_peak(column, columns)
        } else {
            let start = range.start + bin * column as f64;
            waveform.peak(start, start + bin)
        };
        let height = bounds.size.height * (amplitude * 0.84);
        if height >= px(1.0) {
            window.paint_quad(fill(
                Bounds::new(point(left, mid - height / 2.0), size(right - left, height)),
                rgb(color((x - bounds.left()) / width)),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_the_playhead_in_place_and_out_restores_the_overview() {
        let overview = WaveRange::default();
        let zoomed = overview.zoom(0.25, 0.75, 0.01);
        assert_eq!(zoomed.span, 0.25);
        assert_eq!(zoomed.screen_fraction(0.75), 0.75);
        assert_eq!(zoomed.zoom(4.0, 0.75, 0.01), overview);
        let closest = zoomed.zoom(0.001, 0.75, 0.01);
        assert_eq!(closest.span, 0.01);
        assert!((closest.follow(0.99).screen_fraction(0.99) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn panning_moves_a_mark_with_the_pointer_and_keeps_the_playhead_still() {
        let view = WaveRange::default().zoom(0.25, 0.5, 0.01);
        let moved = view.dragged(500, 450, 1_000);
        assert!((moved.screen_fraction(0.5) - 0.7).abs() < 1e-9);
        assert!((moved.screen_fraction(0.45) - 0.5).abs() < 1e-9);
        assert_eq!(moved.follow(0.45), moved);
    }

    #[test]
    fn cached_ranges_match_a_direct_scan_at_every_resolution() {
        let samples: Vec<_> = (0..1_027)
            .map(|i| ((i * 2137 % 137) as f32 - 68.0) / 68.0)
            .collect();
        let waveform = Waveform::new(&samples, 1, 48_000);
        let base = &waveform.levels[0];
        let frames = samples.len() as f64;
        let bin = waveform.frames_per_peak as f64;
        for left in 0..base.len() {
            for right in left + 1..=base.len() {
                let expected = base[left..right].iter().copied().fold(0.0, f32::max);
                let start = (left as f64 + 0.1) * bin / frames;
                let end = (right as f64 - 0.8) * bin / frames;
                assert_eq!(waveform.peak(start, end), expected);
            }
        }
        assert_eq!(waveform.peak(-1.0, 0.0), 0.0);
        assert_eq!(waveform.peak(1.0, 2.0), 0.0);
    }

    #[test]
    fn last_partial_bucket_captures_both_channels_and_keeps_its_time() {
        let mut samples = vec![0.0; 2_054];
        samples[2_053] = -1.0;
        let waveform = Waveform::new(&samples, 2, 48_000);
        assert_eq!(waveform.peak(0.0, 1_026.0 / 1_027.0), 0.0);
        assert_eq!(waveform.peak(1_026.0 / 1_027.0, 1.0), 1.0);
        assert_eq!(waveform.overview_peak(0, 10), 0.0);
        assert_eq!(waveform.overview_peak(9, 10), 1.0);
    }
}
