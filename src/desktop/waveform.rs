use gpui::{Bounds, Pixels, Window, fill, point, px, rgb, size};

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
    timeline: Option<(f64, f64)>,
    color: impl Fn(f32) -> u32,
) {
    let columns = (f32::from(bounds.size.width) / 3.0).ceil() as usize;
    let columns = if timeline.is_none() {
        columns.min(waveform.overview.len())
    } else {
        columns
    };
    if columns == 0 {
        return;
    }
    let step = bounds.size.width / columns as f32;
    let mid = bounds.top() + bounds.size.height / 2.0;
    for column in 0..columns {
        let amplitude = if let Some((start, end)) = timeline {
            let bin = (end - start) / columns as f64;
            let left = start + bin * column as f64;
            waveform.peak(left, left + bin)
        } else {
            waveform.overview_peak(column, columns)
        };
        let height = bounds.size.height * (amplitude * 0.84);
        if height >= px(1.0) {
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.left() + step * column as f32, mid - height / 2.0),
                    size((step * 0.7).max(px(1.0)), height),
                ),
                rgb(color(column as f32 / columns as f32)),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
