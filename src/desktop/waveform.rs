use std::ops::Range;

use gpui::{Bounds, Pixels, Point, point, px, size};

#[derive(Clone, Copy, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WaveAxis {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy)]
pub(super) struct WaveArea {
    bounds: Bounds<Pixels>,
    axis: WaveAxis,
}

impl From<Bounds<Pixels>> for WaveArea {
    fn from(bounds: Bounds<Pixels>) -> Self {
        Self::new(bounds, WaveAxis::Horizontal)
    }
}

impl WaveArea {
    pub fn new(bounds: Bounds<Pixels>, axis: WaveAxis) -> Self {
        Self { bounds, axis }
    }

    pub fn contains(self, cursor: Point<Pixels>) -> bool {
        self.bounds.contains(&cursor)
    }

    pub fn position(self, cursor: Point<Pixels>) -> Pixels {
        match self.axis {
            WaveAxis::Horizontal => cursor.x,
            WaveAxis::Vertical => cursor.y,
        }
    }

    pub fn time_extent(self) -> Pixels {
        match self.axis {
            WaveAxis::Horizontal => self.bounds.size.width,
            WaveAxis::Vertical => self.bounds.size.height,
        }
    }

    pub fn axis(self) -> WaveAxis {
        self.axis
    }

    pub fn cross_extent(self) -> Pixels {
        match self.axis {
            WaveAxis::Horizontal => self.bounds.size.height,
            WaveAxis::Vertical => self.bounds.size.width,
        }
    }

    pub fn mark(self, fraction: f64) -> Pixels {
        let extent = self.time_extent();
        (extent * fraction.clamp(0.0, 1.0) as f32).min((extent - px(2.0)).max(px(0.0)))
    }

    pub fn region(
        self,
        time: Pixels,
        cross: Pixels,
        span: Pixels,
        depth: Pixels,
    ) -> Bounds<Pixels> {
        let origin = self.bounds.origin;
        match self.axis {
            WaveAxis::Horizontal => {
                Bounds::new(point(origin.x + time, origin.y + cross), size(span, depth))
            }
            WaveAxis::Vertical => {
                Bounds::new(point(origin.x + cross, origin.y + time), size(depth, span))
            }
        }
    }
}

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

pub(super) struct VisibleColumns {
    pub level: usize,
    pub bins: Range<usize>,
    bins_per_track: f64,
}

impl VisibleColumns {
    pub fn position(&self, bin: usize) -> f64 {
        bin as f64 / self.bins_per_track
    }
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

    pub(super) fn overview_columns(&self) -> usize {
        self.overview.len()
    }

    pub(super) fn level(&self, level: usize) -> &[f32] {
        &self.levels[level]
    }

    pub(super) fn visible_columns(
        &self,
        range: WaveRange,
        width: Pixels,
    ) -> Option<VisibleColumns> {
        if self.frames == 0 || width <= px(0.0) || range.span <= 0.0 {
            return None;
        }
        let base_bins = self.frames as f64 / self.frames_per_peak as f64;
        let bins_per_column = base_bins * range.span * 1.5 / f64::from(width);
        let level = (bins_per_column.log2().ceil() as usize).min(self.levels.len() - 1);
        let bins_per_track = base_bins / (1_usize << level) as f64;
        let len = self.level(level).len();
        let left = ((range.start * bins_per_track).floor() as usize).min(len);
        let right = (((range.start + range.span) * bins_per_track).ceil() as usize).min(len);
        (left < right).then_some(VisibleColumns {
            level,
            bins: left..right,
            bins_per_track,
        })
    }

    pub(super) fn overview_peak(&self, column: usize, columns: usize) -> f32 {
        let count = self.overview.len();
        let left = column * count / columns;
        let right = ((column + 1) * count).div_ceil(columns);
        self.overview[left..right]
            .iter()
            .copied()
            .fold(0.0, f32::max)
    }

    pub(super) fn peak(&self, left: f64, right: f64) -> f32 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_reuses_bins_aligned_to_track_time() {
        let wave = Waveform::new(&[0.2; 1_600], 1, 160);
        let view = WaveRange {
            start: 0.125,
            span: 0.25,
        };
        let first = wave.visible_columns(view, px(48.0)).unwrap();
        let shifted = wave
            .visible_columns(
                WaveRange {
                    start: 0.126,
                    ..view
                },
                px(48.0),
            )
            .unwrap();
        assert_eq!(first.level, shifted.level);
        assert_eq!(first.bins, shifted.bins);
        assert_eq!(first.bins, 12..38);
        assert!((first.position(12) - 0.12).abs() < 1e-9);
        let outside = WaveRange {
            start: -0.4,
            span: 0.25,
        };
        assert!(wave.visible_columns(outside, px(48.0)).is_none());
    }

    #[test]
    fn vertical_waveforms_use_y_for_time_and_x_for_amplitude() {
        let bounds = Bounds::new(point(px(10.0), px(20.0)), size(px(100.0), px(200.0)));
        let vertical = WaveArea::new(bounds, WaveAxis::Vertical);
        let horizontal = WaveArea::from(bounds);
        let cursor = point(px(35.0), px(70.0));
        assert_eq!(vertical.position(cursor), px(70.0));
        assert_eq!(horizontal.position(cursor), px(35.0));
        assert_eq!(vertical.time_extent(), px(200.0));
        assert_eq!(vertical.cross_extent(), px(100.0));
        assert_eq!(
            vertical.region(px(50.0), px(25.0), px(1.0), px(75.0)),
            Bounds::new(cursor, size(px(75.0), px(1.0))),
        );
    }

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
