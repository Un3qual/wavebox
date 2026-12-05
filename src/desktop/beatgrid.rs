use gpui::{Bounds, Pixels, Window, fill, point, px, rgb, rgba, size};

use crate::GridAnchor;

use super::{
    LINE, MUTED,
    waveform::{WaveRange, Waveform, paint_columns},
};

const DISPLAY_US: f64 = 8_000_000.0;

#[derive(Clone, Copy)]
pub(super) struct Timeline {
    start: f64,
    span: f64,
    duration: f64,
}

impl Timeline {
    pub fn new(playhead_us: f64, track_us: f64, speed: f32, scale: f64) -> Self {
        let span = DISPLAY_US * f64::from(speed) * scale;
        Self {
            start: playhead_us - span / 2.0,
            span,
            duration: track_us,
        }
    }

    fn fraction(self, track_us: f64) -> f32 {
        ((track_us - self.start) / self.span) as f32
    }

    pub fn track_range(self) -> WaveRange {
        WaveRange {
            start: self.start / self.duration,
            span: self.span / self.duration,
        }
    }
}

pub(super) fn bpm_at(grid: &[GridAnchor], time: i64) -> Option<f64> {
    let position = grid
        .partition_point(|anchor| anchor.start_us <= time)
        .saturating_sub(1);
    grid.get(position).map(|anchor| anchor.bpm)
}

const BEAT_EPSILON: f64 = 1.0e-9;

fn beat_period(anchor: &GridAnchor) -> f64 {
    60_000_000.0 / anchor.bpm
}

/// Uses the same tempo segments as the waveform. Each new anchor starts a beat,
/// including when it cuts the previous segment short.
pub(super) struct BeatGrid<'a>(pub &'a [GridAnchor]);

impl BeatGrid<'_> {
    fn segment(&self, time: f64) -> usize {
        self.0
            .partition_point(|anchor| anchor.start_us as f64 <= time)
            .saturating_sub(1)
    }

    pub fn at_or_before(&self, time: f64) -> Option<f64> {
        self.beat(self.segment(time), time, |beat| {
            (beat + BEAT_EPSILON).floor()
        })
    }

    pub fn next(&self, time: f64) -> Option<f64> {
        let segment = self.segment(time);
        let next = self.beat(segment, time, |beat| (beat + BEAT_EPSILON).floor() + 1.0)?;
        Some(
            self.0
                .get(segment + 1)
                .map_or(next, |anchor| next.min(anchor.start_us as f64)),
        )
    }

    fn previous(&self, time: f64) -> Option<f64> {
        let segment = self
            .0
            .partition_point(|anchor| (anchor.start_us as f64) < time)
            .saturating_sub(1);
        self.beat(segment, time, |beat| (beat - BEAT_EPSILON).ceil() - 1.0)
    }

    fn beat(&self, segment: usize, time: f64, round: impl FnOnce(f64) -> f64) -> Option<f64> {
        let anchor = self.0.get(segment)?;
        let origin = anchor.start_us as f64;
        let period = beat_period(anchor);
        (period.is_finite() && period > 0.0)
            .then(|| origin + round((time - origin) / period) * period)
    }

    pub fn phrase_start(&self, time: f64, width: i32) -> Option<f64> {
        if width <= 0 {
            return None;
        }
        let segment = self.segment(time);
        let mut ordinal = self.0.first()?.beat - 1;
        for pair in self.0[..=segment].windows(2) {
            let [anchor, next] = pair else { continue };
            let period = beat_period(anchor);
            if !period.is_finite() || period <= 0.0 {
                return None;
            }
            // A new anchor can interrupt the preceding beat. That partial beat
            // still counts, just as it does when walking with next/previous.
            let beats = (next.start_us as f64 - anchor.start_us as f64) / period;
            ordinal = ordinal.checked_add((beats - BEAT_EPSILON).ceil() as i64)?;
        }
        let anchor = &self.0[segment];
        let period = beat_period(anchor);
        if !period.is_finite() || period <= 0.0 {
            return None;
        }
        let elapsed = ((time - anchor.start_us as f64) / period + BEAT_EPSILON).floor();
        ordinal = ordinal.checked_add(elapsed as i64)?;
        let position = ordinal.rem_euclid(i64::from(width)) as i32;
        self.offset(time, -position, true)
    }

    pub fn offset(&self, time: f64, count: i32, snap: bool) -> Option<f64> {
        let beat = self.at_or_before(time)?;
        let mut destination = beat;
        for _ in 0..count.unsigned_abs() {
            destination = if count > 0 {
                self.next(destination)?
            } else {
                self.previous(destination)?
            };
        }
        if snap {
            return Some(destination);
        }
        let phase = (time - beat) / (self.next(beat)? - beat);
        Some(destination + phase * (self.next(destination)? - destination))
    }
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
        let step = beat_period(anchor);
        if !step.is_finite() || step < minimum_step || lower >= upper {
            continue;
        }
        let bar = anchor
            .meter
            .split_once('/')
            .and_then(|(beats, _)| beats.trim().parse::<u32>().ok())
            .filter(|&beats| beats > 0)
            .map_or(4, i64::from);
        let first = ((lower - origin) / step - BEAT_EPSILON).ceil() as i64;
        let limit = ((upper - origin) / step - BEAT_EPSILON).ceil() as i64;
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
    waveform: &Waveform,
    grid: &[GridAnchor],
    color: u32,
) {
    let width = bounds.size.width;
    let height = bounds.size.height;
    let mid = bounds.top() + height / 2.0;
    if width <= px(0.0) {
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
                rgba(0xf0f0f195)
            } else {
                rgba(0xccccd244)
            },
        ));
    }
    paint_columns(
        window,
        bounds,
        waveform,
        timeline.track_range(),
        false,
        |_| color,
    );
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
    fn eight_beat_phrases_keep_their_position_across_a_tempo_anchor() {
        let anchors = [
            GridAnchor {
                start_us: 0,
                bpm: 120.0,
                meter: "4/4".into(),
                beat: 1,
            },
            GridAnchor {
                start_us: 2_050_000,
                bpm: 150.0,
                meter: "4/4".into(),
                beat: 2,
            },
        ];
        let grid = BeatGrid(&anchors);
        assert_eq!(grid.phrase_start(3_100_000.0, 8), Some(0.0));
        assert_eq!(grid.phrase_start(3_250_000.0, 8), Some(3_250_000.0));
        assert_eq!(grid.phrase_start(3_400_000.0, 8), Some(3_250_000.0));
    }

    #[test]
    fn beat_offsets_follow_tempo_anchors_and_carry_sub_beat_position() {
        let grid = [
            GridAnchor {
                start_us: 0,
                bpm: 120.0,
                meter: "4/4".into(),
                beat: 1,
            },
            GridAnchor {
                start_us: 1_250_000,
                bpm: 80.0,
                meter: "4/4".into(),
                beat: 1,
            },
        ];
        let grid = BeatGrid(&grid);
        assert_eq!(grid.offset(1_125_000.0, 2, true), Some(2_000_000.0));
        assert_eq!(grid.offset(1_125_000.0, 2, false), Some(2_375_000.0));
        assert_eq!(grid.offset(2_375_000.0, -2, false), Some(1_125_000.0));
        assert_eq!(grid.offset(1_250_000.0, -1, true), Some(1_000_000.0));
        assert_eq!(grid.next(1_250_000.0), Some(2_000_000.0));
        assert_eq!(BeatGrid(&[]).offset(0.0, 4, true), None);
    }

    #[test]
    fn matched_decks_space_beats_equally_at_different_source_tempos() {
        let a = Timeline::new(10_000_000.0, 60_000_000.0, 1.0, 1.0);
        let b = Timeline::new(10_000_000.0, 60_000_000.0, 120.0 / 124.0, 1.0);
        assert!(
            (a.fraction(10_500_000.0) - b.fraction(10_000_000.0 + 60_000_000.0 / 124.0)).abs()
                < 1.0e-6
        );
        assert!((a.track_range().screen_fraction(1.0 / 6.0) - 0.5).abs() < 1.0e-6);
        let zoomed = Timeline::new(10_000_000.0, 60_000_000.0, 1.0, 0.25);
        assert_eq!(zoomed.fraction(10_000_000.0), 0.5);
        assert_eq!(zoomed.fraction(10_500_000.0), 0.75);
    }
}
