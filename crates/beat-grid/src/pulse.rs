use std::f32::consts::TAU;

use crate::{Estimate, fit_grid};

/// Estimate a steady 60–200 BPM pulse from finite, interleaved PCM samples.
/// Pulse tracking does not infer bar starts. Review the grid on syncopated or variable-tempo audio.
pub fn detect_pulse(
    samples: impl IntoIterator<Item = f32>,
    channels: usize,
    sample_rate: u32,
) -> Result<Estimate, String> {
    if channels == 0 || sample_rate < 1_000 {
        return Err("Invalid audio format for beat analysis.".into());
    }
    let hop = (sample_rate as usize / 200).max(1);
    let seconds = hop as f32 / sample_rate as f32;
    let alpha = 1.0 - (-TAU * 160.0 / sample_rate as f32).exp();
    let mut low = vec![0.0; channels];
    let mut energy = [0.0_f32; 2];
    let mut envelope = Vec::new();
    let mut frames = 0_usize;
    let mut samples = samples.into_iter();
    'samples: loop {
        for state in &mut low {
            let Some(sample) = samples.next() else {
                break 'samples;
            };
            let sample = if sample.is_finite() { sample } else { 0.0 };
            *state += alpha * (sample - *state);
            energy[0] += *state * *state;
            energy[1] += sample * sample;
        }
        frames += 1;
        if frames.is_multiple_of(hop) {
            envelope
                .push(energy.map(|sum| (1.0 + 80.0 * (sum / (hop * channels) as f32).sqrt()).ln()));
            energy = [0.0; 2];
        }
    }
    let duration = frames as f64 / f64::from(sample_rate);
    // Bass onsets are often more reliable than hi-hats and subdivisions. Use
    // the full-band envelope when the low band cannot yield a steady pulse.
    for band in 0..2 {
        if let Some(estimate) = find_pulse(&envelope, band, seconds, duration) {
            return Ok(estimate);
        }
    }
    Err("No steady beatgrid found. Set the BPM and downbeat manually.".into())
}

fn find_pulse(envelope: &[[f32; 2]], band: usize, seconds: f32, duration: f64) -> Option<Estimate> {
    let strength: Vec<_> = envelope
        .iter()
        .enumerate()
        .map(|(index, frame)| (frame[band] - envelope[index.saturating_sub(3)][band]).max(0.0))
        .collect();
    let count = strength.len().max(1) as f32;
    let mean = strength.iter().sum::<f32>() / count;
    let rms = (strength.iter().map(|value| value * value).sum::<f32>() / count).sqrt();
    let threshold = (mean + rms * 0.7).max(0.02);
    let mut peaks = Vec::<(usize, f32)>::new();
    for (index, &value) in strength.iter().enumerate() {
        if value >= threshold
            && value
                > strength
                    .get(index.saturating_sub(1))
                    .copied()
                    .unwrap_or_default()
            && value >= strength.get(index + 1).copied().unwrap_or_default()
        {
            if let Some(last) = peaks
                .last_mut()
                .filter(|last| (index - last.0) as f32 * seconds < 0.05)
            {
                if value > last.1 {
                    *last = (index, value);
                }
            } else {
                peaks.push((index, value));
            }
        }
    }
    if peaks.len() < 32 {
        return None;
    }
    let min = (0.3 / seconds).round() as usize;
    let max = (1.0 / seconds).round() as usize;
    let mut periods = vec![0.0; max + 1];
    for (index, &(start, weight)) in peaks.iter().enumerate() {
        for &(end, next_weight) in &peaks[index + 1..] {
            let gap = end - start;
            if gap > max {
                break;
            }
            if gap >= min {
                periods[gap] += weight * next_weight;
            }
        }
    }
    let smooth: Vec<f32> = periods
        .iter()
        .enumerate()
        .map(|(index, _)| {
            periods[index.saturating_sub(2)..=(index + 2).min(max)]
                .iter()
                .sum()
        })
        .collect();
    let mut candidates: Vec<_> = (min..=max)
        .filter(|&i| {
            smooth[i] > 0.0 && smooth[i] > smooth[i - 1] && smooth[i] >= smooth[(i + 1).min(max)]
        })
        .collect();
    candidates.sort_unstable_by(|&a, &b| {
        // Keep the faster pulse when a correlation peak and its double have
        // nearly equal evidence, as happens with clean four-on-the-floor audio.
        (smooth[b] / (b as f32).powf(0.12)).total_cmp(&(smooth[a] / (a as f32).powf(0.12)))
    });
    for lag in candidates.into_iter().take(6) {
        let neighbors = lag.saturating_sub(2)..=(lag + 2).min(max);
        let period = neighbors.map(|i| i as f32 * periods[i]).sum::<f32>() / smooth[lag];
        let beats = select_pulse(&peaks, period, seconds);
        if let Ok(fit) = fit_grid(&beats, &[], duration)
            && ((60.0 / fit.grid.bpm as f32) / (period * seconds) - 1.0).abs() < 0.035
        {
            return Some(fit);
        }
    }
    None
}

fn select_pulse(peaks: &[(usize, f32)], period: f32, seconds: f32) -> Vec<f32> {
    // Pick a phase using the first few seconds, then follow nearby transients.
    // Updating the reference avoids accumulating the quantization error of a
    // hop-rate period over the full track.
    let end = peaks.partition_point(|peak| (peak.0 - peaks[0].0) as f32 * seconds < 7.0);
    let tolerance = (0.045 / seconds).max(2.0);
    let window = &peaks[..end];
    let matches = |origin: usize, index: usize| {
        let distance = origin.abs_diff(index) as f32;
        (distance - (distance / period).round() * period).abs() <= tolerance
    };
    let score = |origin| {
        window
            .iter()
            .filter(|peak| matches(origin, peak.0))
            .map(|peak| peak.1)
            .sum::<f32>()
    };
    let Some((reference, _)) = window
        .iter()
        .copied()
        .max_by(|a, b| score(a.0).total_cmp(&score(b.0)))
    else {
        return Vec::new();
    };
    let origin = peaks.partition_point(|peak| peak.0 < reference);
    let mut beats = follow(&peaks[..origin], true, reference, period, tolerance);
    beats.reverse();
    beats.push(reference);
    beats.extend(follow(
        &peaks[origin + 1..],
        false,
        reference,
        period,
        tolerance,
    ));
    beats
        .into_iter()
        .map(|index| (index as f32 + 0.5) * seconds)
        .collect()
}

fn follow(
    peaks: &[(usize, f32)],
    backwards: bool,
    mut reference: usize,
    period: f32,
    tolerance: f32,
) -> Vec<usize> {
    let mut output = Vec::new();
    let mut pending: Option<(usize, f32)> = None;
    for index in 0..peaks.len() {
        let peak = peaks[if backwards {
            peaks.len() - index - 1
        } else {
            index
        }];
        if let Some((position, _)) = pending
            && position.abs_diff(peak.0) as f32 > 2.0 * tolerance
        {
            output.push(position);
            reference = position;
            pending = None;
        }
        let gap = reference.abs_diff(peak.0) as f32;
        let steps = (gap / period).round();
        if steps >= 1.0
            && (gap - steps * period).abs() <= tolerance
            && pending.is_none_or(|best| peak.1 > best.1)
        {
            pending = Some(peak);
        }
    }
    if let Some((position, _)) = pending {
        output.push(position);
    }
    output
}
