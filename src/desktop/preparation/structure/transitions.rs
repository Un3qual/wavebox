use crate::{
    GridAnchor,
    desktop::{beatgrid::BeatGrid, waveform::Waveform},
};

use super::first_boundary;

const MAX_ANALYZED_BARS: usize = 2_048;
const PEAKS_PER_BAR: u32 = 12;
const MAX_CHANGES: usize = 8;

pub(super) struct AudioChange {
    pub start_us: i64,
    pub rises: bool,
}

pub(super) fn audio_changes(
    anchors: &[GridAnchor],
    duration_us: i64,
    waveform: &Waveform,
) -> Vec<AudioChange> {
    let Some(anchor) = anchors.first() else {
        return Vec::new();
    };
    let beats_per_bar = anchor
        .meter
        .split_once('/')
        .and_then(|(count, _)| count.parse::<i32>().ok())
        .filter(|count| (1..=32).contains(count))
        .unwrap_or(4);
    let grid = BeatGrid(anchors);
    let Some(mut start) = first_boundary(&grid, beats_per_bar) else {
        return Vec::new();
    };

    let duration = duration_us as f64;
    let mut bars = Vec::new();
    for _ in 0..MAX_ANALYZED_BARS {
        let Some(end) = grid
            .offset(start, beats_per_bar, true)
            .filter(|&end| start >= 0.0 && end > start && end <= duration)
        else {
            break;
        };
        let left = start / duration;
        let width = (end / duration - left) / f64::from(PEAKS_PER_BAR);
        let level = (0..PEAKS_PER_BAR)
            .map(|peak| {
                let from = left + f64::from(peak) * width;
                waveform.peak(from, from + width)
            })
            .sum::<f32>()
            / PEAKS_PER_BAR as f32;
        bars.push((start.round() as i64, level));
        start = end;
    }

    // Compare two complete bars on each side. A section-level change should
    // exceed the fluctuation inside either side of the boundary.
    let mut candidates = Vec::new();
    for (index, window) in bars.windows(4).enumerate() {
        let [(_, first), (_, second), (start_us, third), (_, fourth)] = window else {
            continue;
        };
        let before = (first + second) * 0.5;
        let after = (third + fourth) * 0.5;
        let difference = (after - before).abs();
        let fluctuation = (first - second).abs().max((third - fourth).abs());
        if difference >= 0.07
            && difference > fluctuation
            && before.max(after) >= before.min(after) * 1.35
        {
            candidates.push((
                difference,
                index + 2,
                AudioChange {
                    start_us: *start_us,
                    rises: after > before,
                },
            ));
        }
    }

    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut selected = Vec::<(usize, AudioChange)>::new();
    for (_, index, change) in candidates {
        if selected.iter().all(|(other, _)| index.abs_diff(*other) > 2) {
            selected.push((index, change));
            if selected.len() == MAX_CHANGES {
                break;
            }
        }
    }
    selected.sort_by_key(|(index, _)| *index);
    selected.into_iter().map(|(_, change)| change).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GridAnchor, desktop::waveform::Waveform};

    fn fixed_grid() -> [GridAnchor; 1] {
        [GridAnchor {
            start_us: 0,
            bpm: 120.0,
            meter: "4/4".into(),
            beat: 1,
        }]
    }

    #[test]
    fn sustained_audio_level_changes_find_bar_boundaries_between_grid_guides() {
        let mut samples = vec![0.12; 3_200];
        samples[1_200..2_000].fill(0.75);
        let waveform = Waveform::new(&samples, 1, 100);
        let changes = audio_changes(&fixed_grid(), 32_000_000, &waveform);
        assert_eq!(
            changes
                .iter()
                .map(|change| (change.start_us, change.rises))
                .collect::<Vec<_>>(),
            [(12_000_000, true), (20_000_000, false)]
        );
    }

    #[test]
    fn ignores_an_isolated_loud_event_and_has_no_bar_boundaries_without_a_grid() {
        let mut samples = vec![0.22; 3_200];
        samples[1_200..1_225].fill(1.0);
        let waveform = Waveform::new(&samples, 1, 100);
        assert!(audio_changes(&fixed_grid(), 32_000_000, &waveform).is_empty());
        assert!(audio_changes(&[], 32_000_000, &waveform).is_empty());
    }
}
