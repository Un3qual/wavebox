use crate::BeatGrid;

#[derive(Clone, Copy, Debug)]
pub struct Estimate {
    pub grid: BeatGrid,
    pub bar_aligned: bool,
    pub error_ms: f64,
}

// The model resolves events to 20 ms. Fit integer beat indices over stable
// windows, then across the track; median gaps alone bias many common tempos.
pub fn fit_grid(beats: &[f32], downbeats: &[f32], duration: f64) -> Result<Estimate, String> {
    let unstable = "Beats vary too much for a constant grid. Set BPM and beat 1 manually.";
    if !duration.is_finite()
        || duration <= 0.0
        || beats
            .iter()
            .any(|t| !t.is_finite() || *t < 0.0 || f64::from(*t) > duration)
        || !beats.is_sorted_by(|a, b| a < b)
    {
        return Err("Invalid beat timestamps.".into());
    }
    let times: Vec<f64> = beats
        .iter()
        .copied()
        .map(f64::from)
        .filter(|t| *t >= 5.0)
        .collect();
    if times.len() < 32 || times[times.len() - 1] - times[0] < 12.0 {
        return Err("Not enough steady beats. Try longer audio or set the grid manually.".into());
    }
    let mut periods = Vec::new();
    let mut anchor = 0;
    for start in (0..=times.len() - 32).step_by(16) {
        let window = &times[start..start + 32];
        let mut gaps: Vec<_> = window.windows(2).map(|w| w[1] - w[0]).collect();
        if let Some(indices) = beat_indices(window, median(&mut gaps)) {
            let (period, phase) = regression(window, &indices);
            if (BeatGrid::MIN_PERIOD_SECONDS..=BeatGrid::MAX_PERIOD_SECONDS).contains(&period)
                && residual(window, &indices, period, phase) <= 0.045
            {
                if periods.is_empty() {
                    anchor = start;
                }
                periods.push(period);
            }
        }
    }
    if periods.is_empty() {
        return Err(unstable.into());
    }
    let seed = median(&mut periods);
    let mut best = None;
    // Try only octaves actually supported by stable windows. Prefer the dominant
    // pulse when equally plausible, but use whole-track and four-beat bar evidence
    // when half-time windows outnumber full-time ones.
    for candidate in [seed, seed / 2.0, seed * 2.0] {
        if periods.iter().any(|p| (p / candidate - 1.0).abs() <= 0.01)
            && let Ok(fit) = fit_candidate(&times, downbeats, &periods, anchor, candidate, duration)
        {
            if fit.bar_aligned {
                return Ok(fit);
            }
            best.get_or_insert(fit);
        }
    }
    best.ok_or_else(|| unstable.into())
}
fn fit_candidate(
    times: &[f64],
    downbeats: &[f32],
    periods: &[f64],
    anchor: usize,
    seed: f64,
    duration: f64,
) -> Result<Estimate, String> {
    let unstable = "Beats vary too much for a constant grid. Set BPM and beat 1 manually.";
    // Half-time detections skip every other beat of the same pulse. Count them
    // as agreement here; the whole-track fit must still align their timestamps.
    if periods
        .iter()
        .filter(|p| {
            let ratio = **p / seed;
            [0.5, 1.0, 2.0]
                .iter()
                .any(|octave| (ratio / octave - 1.0).abs() <= 0.01)
        })
        .count()
        * 5
        < periods.len() * 4
    {
        return Err(unstable.into());
    }
    // Walk outward from a reliable beat. Off-pulse detections do not advance
    // the count, but still participate in the whole-track residual check.
    let mut indices = vec![0.0; times.len()];
    let mut matched = vec![false; times.len()];
    matched[anchor] = true;
    let mut reference = (times[anchor], 0.0);
    for i in (anchor + 1..times.len()).chain((0..=anchor).rev()) {
        if i == anchor {
            reference = (times[anchor], 0.0);
            continue;
        }
        let gap = times[i] - reference.0;
        let steps = (gap / seed).round();
        indices[i] = reference.1 + steps;
        if steps.abs() >= 1.0 && (gap - steps * seed).abs() <= 0.08 {
            matched[i] = true;
            reference = (times[i], indices[i]);
        }
    }
    let (fit_times, fit_indices): (Vec<_>, Vec<_>) = times
        .iter()
        .zip(&indices)
        .zip(&matched)
        .filter_map(|((&time, &index), &matched)| matched.then_some((time, index)))
        .unzip();
    if fit_times.len() < 32 {
        return Err(unstable.into());
    }
    let (period, phase) = regression(&fit_times, &fit_indices);
    let error = residual(times, &indices, period, phase);
    if !period.is_finite() || error > 0.045 || (period / seed - 1.0).abs() > 0.01 {
        return Err(unstable.into());
    }
    let mut votes = [0_usize; BeatGrid::BEATS_PER_BAR as usize];
    let mut total = 0;
    let mut bar_indices = Vec::new();
    for &time in downbeats {
        let time = f64::from(time);
        if !time.is_finite() || time < times[0] || time > duration {
            continue;
        }
        total += 1;
        let index = ((time - phase) / period).round();
        if (time - (phase + index * period)).abs() <= 0.045 {
            votes[(index as i64).rem_euclid(BeatGrid::BEATS_PER_BAR) as usize] += 1;
            bar_indices.push(index as i64);
        }
    }
    let (bar, count) = votes
        .iter()
        .enumerate()
        .max_by_key(|(_, n)| **n)
        .ok_or(unstable)?;
    let bar_indices: Vec<_> = bar_indices
        .into_iter()
        .filter(|i| i.rem_euclid(BeatGrid::BEATS_PER_BAR) as usize == bar)
        .collect();
    let gaps: Vec<_> = bar_indices.windows(2).map(|w| w[1] - w[0]).collect();
    // Modulo agreement alone also accepts eight-beat or sparse, irregular bars.
    // Require mostly consecutive four-beat bars, allowing an occasional miss.
    let bar_aligned = *count >= 3
        && *count * 5 >= total * 4
        && gaps
            .iter()
            .filter(|gap| **gap == BeatGrid::BEATS_PER_BAR)
            .count()
            * 5
            >= gaps.len() * 4
        && gaps
            .iter()
            .all(|gap| [BeatGrid::BEATS_PER_BAR, 2 * BeatGrid::BEATS_PER_BAR].contains(gap));
    let first = if bar_aligned {
        (phase + bar as f64 * period).rem_euclid(BeatGrid::BEATS_PER_BAR as f64 * period)
    } else {
        phase.rem_euclid(period)
    };
    Ok(Estimate {
        grid: BeatGrid::new(60.0 / period, first, duration).map_err(str::to_owned)?,
        bar_aligned,
        error_ms: error * 1000.0,
    })
}
fn median(values: &mut [f64]) -> f64 {
    let middle = values.len() / 2;
    *values.select_nth_unstable_by(middle, f64::total_cmp).1
}
fn beat_indices(times: &[f64], period: f64) -> Option<Vec<f64>> {
    if !(BeatGrid::MIN_PERIOD_SECONDS..=BeatGrid::MAX_PERIOD_SECONDS).contains(&period) {
        return None;
    }
    let mut indices = vec![0.0];
    for pair in times.windows(2) {
        let gap = pair[1] - pair[0];
        let steps = (gap / period).round();
        if !(1.0..=4.0).contains(&steps) || (gap - steps * period).abs() > 0.08 {
            return None;
        }
        indices.push(indices[indices.len() - 1] + steps);
    }
    Some(indices)
}
fn regression(times: &[f64], indices: &[f64]) -> (f64, f64) {
    let mean_t = times.iter().sum::<f64>() / times.len() as f64;
    let mean_i = indices.iter().sum::<f64>() / indices.len() as f64;
    let period = times
        .iter()
        .zip(indices)
        .map(|(t, i)| (t - mean_t) * (i - mean_i))
        .sum::<f64>()
        / indices.iter().map(|i| (i - mean_i).powi(2)).sum::<f64>();
    (period, mean_t - mean_i * period)
}
fn residual(times: &[f64], indices: &[f64], period: f64, phase: f64) -> f64 {
    let mut errors: Vec<_> = times
        .iter()
        .zip(indices)
        .map(|(t, i)| (t - phase - i * period).abs())
        .collect();
    let rank = ((errors.len() as f64 * 0.95).ceil() as usize - 1).min(errors.len() - 1);
    *errors.select_nth_unstable_by(rank, f64::total_cmp).1
}
