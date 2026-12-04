use gpui::{Bounds, Pixels, Window, fill, point, px, rgb, rgba, size};

use crate::GridAnchor;

use super::{LINE, MUTED};

const DISPLAY_US: f64 = 8_000_000.0;

#[derive(Clone, Copy)]
pub(super) struct Timeline {
    start: f64,
    span: f64,
    duration: f64,
}

impl Timeline {
    pub fn new(playhead_us: f64, track_us: f64, speed: f32) -> Self {
        let span = DISPLAY_US * f64::from(speed);
        Self {
            start: playhead_us - span / 2.0,
            span,
            duration: track_us,
        }
    }

    fn fraction(self, track_us: f64) -> f32 {
        ((track_us - self.start) / self.span) as f32
    }

    fn at(self, fraction: f64) -> f64 {
        self.start + self.span * fraction
    }

    pub fn seek_fraction(self, fraction: f32) -> f32 {
        (self.at(f64::from(fraction)) / self.duration).clamp(0.0, 1.0) as f32
    }
}

pub(super) fn bpm_at(grid: &[GridAnchor], time: i64) -> Option<f64> {
    let position = grid
        .partition_point(|anchor| anchor.start_us <= time)
        .saturating_sub(1);
    grid.get(position).map(|anchor| anchor.bpm)
}

#[derive(Debug, PartialEq)]
struct Beat {
    time: f64,
    downbeat: bool,
}

fn beats_in(grid: &[GridAnchor], start: f64, end: f64, minimum_step: f64) -> Vec<Beat> {
    if start >= end {
        return Vec::new();
    }
    let from = grid
        .partition_point(|anchor| anchor.start_us as f64 <= start)
        .saturating_sub(1);
    let mut beats = Vec::new();
    for (index, anchor) in grid.iter().enumerate().skip(from) {
        let origin = anchor.start_us as f64;
        if index > 0 && origin >= end {
            break;
        }
        let lower = if index == 0 { start } else { start.max(origin) };
        let upper = grid
            .get(index + 1)
            .map_or(end, |next| end.min(next.start_us as f64));
        let step = 60_000_000.0 / anchor.bpm;
        if !step.is_finite() || step < minimum_step || lower >= upper {
            continue;
        }
        let bar = anchor
            .meter
            .split_once('/')
            .and_then(|(beats, _)| beats.trim().parse::<u32>().ok())
            .filter(|&beats| beats > 0)
            .map_or(4, i64::from);
        let first = ((lower - origin) / step - 1.0e-9).ceil() as i64;
        let limit = ((upper - origin) / step - 1.0e-9).ceil() as i64;
        for index in first..limit {
            let number = (index.rem_euclid(bar) + (anchor.beat - 1).rem_euclid(bar)) % bar;
            beats.push(Beat {
                time: origin + index as f64 * step,
                downbeat: number == 0,
            });
        }
    }
    beats
}

pub(super) fn paint_timeline(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    timeline: Timeline,
    peaks: &[f32],
    grid: &[GridAnchor],
    color: u32,
) {
    let width = bounds.size.width;
    let height = bounds.size.height;
    let mid = bounds.top() + height / 2.0;
    let columns = (f32::from(width) / 3.0).floor() as usize;
    if columns == 0 {
        return;
    }
    window.paint_quad(fill(
        Bounds::new(point(bounds.left(), mid), size(width, px(1.0))),
        rgb(LINE),
    ));
    let ticks = beats_in(
        grid,
        timeline.start.max(0.0),
        (timeline.start + timeline.span).min(timeline.duration),
        timeline.span / f64::from(f32::from(width)) * 4.0,
    );
    for tick in ticks {
        let x = bounds.left() + width * timeline.fraction(tick.time).clamp(0.0, 1.0);
        window.paint_quad(fill(
            Bounds::new(point(x, bounds.top()), size(px(1.0), height)),
            if tick.downbeat {
                rgba(0xc4dba5a0)
            } else {
                rgba(0x97aebf46)
            },
        ));
    }
    let bar_width = width / columns as f32;
    for column in 0..columns {
        let left = timeline.at(column as f64 / columns as f64);
        let right = timeline.at((column + 1) as f64 / columns as f64);
        if right <= 0.0 || left >= timeline.duration {
            continue;
        }
        let sample = |time: f64| {
            (time / timeline.duration * peaks.len() as f64).clamp(0.0, peaks.len() as f64)
        };
        let begin = sample(left).floor() as usize;
        let end = sample(right).ceil() as usize;
        let peak = peaks[begin..end].iter().copied().fold(0.0, f32::max);
        let bar = height * (peak.min(1.0).powf(0.55) * 0.84);
        if bar >= px(1.0) {
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.left() + bar_width * column as f32, mid - bar / 2.0),
                    size((bar_width * 0.7).max(px(1.0)), bar),
                ),
                rgb(color),
            ));
        }
    }
    window.paint_quad(fill(
        Bounds::new(
            point(bounds.left() + width / 2.0, bounds.top()),
            size(px(1.0), height),
        ),
        rgb(MUTED),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_segments_switch_at_the_anchor_and_keep_bar_phase() {
        let grid = [
            GridAnchor {
                start_us: -250_000,
                bpm: 120.0,
                meter: "4/4".into(),
                beat: 4,
            },
            GridAnchor {
                start_us: 1_000_000,
                bpm: 150.0,
                meter: "3/4".into(),
                beat: 1,
            },
        ];
        let ticks = beats_in(&grid, 0.0, 2_000_000.0, 10_000.0);
        assert_eq!(
            ticks,
            [
                Beat {
                    time: 250_000.0,
                    downbeat: true
                },
                Beat {
                    time: 750_000.0,
                    downbeat: false
                },
                Beat {
                    time: 1_000_000.0,
                    downbeat: true
                },
                Beat {
                    time: 1_400_000.0,
                    downbeat: false
                },
                Beat {
                    time: 1_800_000.0,
                    downbeat: false
                },
            ]
        );
        assert_eq!(bpm_at(&grid, 999_999), Some(120.0));
        assert_eq!(bpm_at(&grid, 1_000_000), Some(150.0));
    }

    #[test]
    fn matched_decks_space_beats_equally_at_different_source_tempos() {
        let a = Timeline::new(10_000_000.0, 60_000_000.0, 1.0);
        let b = Timeline::new(10_000_000.0, 60_000_000.0, 120.0 / 124.0);
        assert!(
            (a.fraction(10_500_000.0) - b.fraction(10_000_000.0 + 60_000_000.0 / 124.0)).abs()
                < 1.0e-6
        );
        assert!((a.seek_fraction(0.5) - 1.0 / 6.0).abs() < 1.0e-6);
    }
}
