use std::{ops::Range, sync::Arc};

const MAX_SPEED_DELTA: f64 = 0.55;
const OVERLAP_MS: usize = 8;
const CORRELATION_RATE: usize = 8_000;
// Rounding the sample stride down can nearly double the correlation rate.
const MAX_OVERLAP_POINTS: usize = OVERLAP_MS * CORRELATION_RATE * 2 / 1_000;

/// Track sharp increases in the high-frequency envelope. Keeping these
/// neighborhoods on the direct transport read prevents two grains from
/// playing the same drum attack, or moving it to a different beat.
pub(super) fn attacks(samples: &[f32], channels: usize, rate: u32) -> Arc<[usize]> {
    let block = (rate as usize / 1_000).max(1);
    let sample_block = block * channels;
    let mut envelope = 0.0_f32;
    let mut attacks = Vec::new();
    for (index, chunk) in samples.chunks(sample_block).enumerate() {
        let start = index * sample_block;
        let mut peak = 0.0_f32;
        for (offset, &sample) in chunk.iter().enumerate() {
            let previous = (start + offset)
                .checked_sub(channels)
                .map_or(0.0, |previous| samples[previous]);
            peak = peak.max((sample - previous).abs());
        }
        let frame = index * block;
        if peak > 0.003
            && peak > envelope * 2.8
            && attacks
                .last()
                .is_none_or(|&last| frame - last >= 16 * block)
        {
            attacks.push(frame);
        }
        envelope = peak.max(envelope * 0.975);
    }
    attacks.into()
}

pub(super) struct StretchInput<'a> {
    pub samples: &'a [f32],
    pub channels: usize,
    pub position: f64,
    pub speed: f64,
    pub pitch: f64,
    pub bounds: Range<usize>,
}

#[derive(Clone, Copy)]
pub(super) struct StretchRead {
    pub previous: f64,
    pub current: f64,
    pub overlap: f32,
    pub mix: f32,
}

struct Grains {
    previous: f64,
    current: f64,
    age: usize,
}

pub(super) struct KeyLock {
    hop: usize,
    overlap: usize,
    search: usize,
    stride: usize,
    ramp: f32,
    pitch_slew: f64,
    pitch_step: f64,
    attack_margin: f64,
    attacks: Arc<[usize]>,
    next_attack: usize,
    previous_position: f64,
    mix: f32,
    grains: Option<Grains>,
}

impl KeyLock {
    pub fn new(rate: u32, attacks: Arc<[usize]>) -> Self {
        let hop = (rate as usize * 16 / 1_000).max(1);
        let overlap = (rate as usize * OVERLAP_MS / 1_000).max(1);
        let search = (rate as usize * 22 / 1_000).max(1);
        Self {
            hop,
            overlap,
            search,
            stride: (rate as usize / CORRELATION_RATE).max(1),
            ramp: (rate as f32 * 0.006).max(1.0).recip(),
            pitch_slew: (f64::from(rate) * 0.020).max(1.0).recip(),
            pitch_step: 1.0,
            attack_margin: f64::from(rate) * 0.0015,
            attacks,
            next_attack: 0,
            previous_position: f64::INFINITY,
            mix: 0.0,
            grains: None,
        }
    }

    pub fn reset(&mut self) {
        self.grains = None;
        self.mix = 0.0;
        self.previous_position = f64::INFINITY;
    }

    pub fn advance(&mut self, enabled: bool, mut input: StretchInput<'_>) -> Option<StretchRead> {
        let position = input.position;
        let speed_delta = (input.speed - input.pitch).abs();
        let requested = enabled
            && (input.pitch.abs() != 1.0 || speed_delta <= MAX_SPEED_DELTA)
            && (speed_delta > 0.0001
                || (self.grains.is_some() && (input.speed - self.pitch_step).abs() > 0.0001));
        if !requested && self.mix == 0.0 {
            self.grains = None;
            return None;
        }

        if self.grains.is_none() || self.pitch_step.signum() != input.pitch.signum() {
            self.pitch_step = input.pitch;
        } else {
            self.pitch_step +=
                (input.pitch - self.pitch_step).clamp(-self.pitch_slew, self.pitch_slew);
        }
        let distance = if requested {
            if (position - self.previous_position) * input.pitch < 0.0 {
                self.grains = None;
                self.mix = 0.0;
            }
            self.distance_to_attack(position)
                .min(position - input.bounds.start as f64)
                .min(input.bounds.end as f64 - position)
        } else {
            0.0
        };
        input.pitch = self.pitch_step;
        let grains = self.grains.get_or_insert(Grains {
            previous: position,
            current: position,
            age: 0,
        });
        // Defer a join until it can use the full search without bringing
        // an unprotected attack into the stretch. Keep the current grain
        // moving at its original pitch in the meantime.
        let safe_join =
            distance > self.attack_margin + f64::from(self.ramp.recip()) + self.search as f64;
        if requested && grains.age >= self.hop && (safe_join || self.mix == 0.0) {
            grains.previous = grains.current;
            grains.current = best_join(
                &input,
                grains.previous,
                self.overlap,
                self.search,
                self.stride,
                &self.attacks,
                self.attack_margin as usize,
            );
            grains.age = 0;
        }
        let offset = if grains.age < self.overlap {
            (grains.current - position)
                .abs()
                .max((grains.previous - position).abs())
        } else {
            (grains.current - position).abs()
        };
        let safe_mix =
            ((distance - offset - self.attack_margin) as f32 * self.ramp).clamp(0.0, 1.0);
        self.mix += (safe_mix - self.mix).clamp(-self.ramp, self.ramp);
        // The read heads advance even during a protected attack, so a
        // brief direct blend doesn't restart the stretcher's tonal phase.
        // Clamp the blend before a wet head can read past the attack.
        if requested {
            self.mix = self.mix.min(safe_mix);
        }
        let progress = (grains.age as f32 / self.overlap as f32).min(1.0);
        let read = StretchRead {
            previous: grains.previous,
            current: grains.current,
            overlap: progress * progress * (3.0 - 2.0 * progress),
            mix: self.mix,
        };
        grains.previous += self.pitch_step;
        grains.current += self.pitch_step;
        grains.age += 1;
        if !requested && self.mix < self.ramp * 0.01 {
            self.mix = 0.0;
            self.grains = None;
        }
        (read.mix > 0.0).then_some(read)
    }

    fn distance_to_attack(&mut self, position: f64) -> f64 {
        // Walk the marker list for continuous playback and re-index after a seek.
        if (position - self.previous_position).abs() >= self.hop as f64 {
            self.next_attack = self
                .attacks
                .partition_point(|&attack| attack as f64 <= position);
        } else {
            while self.next_attack > 0 && self.attacks[self.next_attack - 1] as f64 > position {
                self.next_attack -= 1;
            }
            while self
                .attacks
                .get(self.next_attack)
                .is_some_and(|&attack| attack as f64 <= position)
            {
                self.next_attack += 1;
            }
        }
        self.previous_position = position;
        let next = self
            .attacks
            .get(self.next_attack)
            .map_or(f64::INFINITY, |&frame| frame as f64 - position);
        let previous = self
            .next_attack
            .checked_sub(1)
            .map_or(f64::INFINITY, |index| position - self.attacks[index] as f64);
        previous.min(next)
    }
}

fn best_join(
    input: &StretchInput<'_>,
    reference: f64,
    overlap: usize,
    search: usize,
    stride: usize,
    attacks: &[usize],
    margin: usize,
) -> f64 {
    let fraction = reference.fract();
    let reference = reference as usize;
    let center = input.position as usize;
    let offset = |frame: usize| (fraction + frame as f64 * input.pitch).floor() as isize;
    let span = offset(overlap);
    let before = (-span.min(0)) as usize;
    let after = span.max(0) as usize;
    let first = input.bounds.start + before;
    let Some(last) = input.bounds.end.checked_sub(after + 1) else {
        return input.position;
    };
    let lower = center.saturating_sub(search).max(first);
    let upper = center.saturating_add(search).min(last);
    if lower >= upper || reference < first || reference > last {
        return input.position;
    }

    // Each overlap can touch at most one marked attack. Score the pitched
    // signal in the rest of the overlap so loud drum hits don't steer it.
    let attack_near = |start: usize| {
        let first =
            attacks.partition_point(|&attack| attack < (start - before).saturating_sub(margin));
        attacks
            .get(first)
            .copied()
            .filter(|&attack| attack <= start + after + margin)
    };
    let reference_attack = attack_near(reference);
    // Every candidate uses the same pitched offsets relative to its start.
    let mut offsets = [0; MAX_OVERLAP_POINTS];
    let offsets = &mut offsets[..overlap.div_ceil(stride)];
    for (value, frame) in offsets.iter_mut().zip((0..overlap).step_by(stride)) {
        *value = offset(frame);
    }
    let sample = |frame, channel| f64::from(input.samples[frame * input.channels + channel]);

    // A single offset applies to all channels. Score the two strongest
    // separately, including when the main signal is a surround center channel.
    let mut strongest = [(0, 0.0), (0, 0.0)];
    for channel in 0..input.channels {
        let energy = offsets
            .iter()
            .map(|&offset| reference.saturating_add_signed(offset))
            .filter(|&frame| reference_attack.is_none_or(|attack| frame.abs_diff(attack) > margin))
            .map(|frame| sample(frame, channel).powi(2))
            .sum();
        if energy > strongest[0].1 {
            strongest[1] = strongest[0];
            strongest[0] = (channel, energy);
        } else if energy > strongest[1].1 {
            strongest[1] = (channel, energy);
        }
    }
    if strongest[0].1 < 1.0e-10 {
        return input.position;
    }
    let active = &strongest[..if strongest[1].1 > 1.0e-10 { 2 } else { 1 }];
    let minimum_pairs = offsets.len() / 3;
    let score = |candidate: usize| {
        let candidate_attack = attack_near(candidate);
        let mut product = 0.0;
        let mut energy = 0.0;
        let mut reference_energy = 0.0;
        let mut pairs = 0;
        for &offset in offsets.iter() {
            let original = reference.saturating_add_signed(offset);
            let shifted = candidate.saturating_add_signed(offset);
            if reference_attack.is_some_and(|attack| original.abs_diff(attack) <= margin)
                || candidate_attack.is_some_and(|attack| shifted.abs_diff(attack) <= margin)
            {
                continue;
            }
            pairs += 1;
            for &(channel, _) in active {
                let value = sample(shifted, channel);
                let original = sample(original, channel);
                product += original * value;
                energy += value * value;
                reference_energy += original * original;
            }
        }
        if pairs < minimum_pairs {
            return f64::NEG_INFINITY;
        }
        let distance = candidate.abs_diff(center) as f64 / search as f64;
        product / (energy * reference_energy).max(1.0e-20).sqrt() - 0.025 * distance * distance
    };

    let mut best = center.clamp(lower, upper);
    let mut best_score = score(best);
    let aligned = reference.clamp(lower, upper);
    let aligned_score = score(aligned);
    if aligned_score > best_score {
        (best, best_score) = (aligned, aligned_score);
    }
    for candidate in (lower..=upper).step_by(stride) {
        let value = score(candidate);
        if value > best_score {
            (best, best_score) = (candidate, value);
        }
    }
    let fine = best.saturating_sub(stride - 1).max(lower)..=(best + stride - 1).min(upper);
    for candidate in fine {
        let value = score(candidate);
        if value > best_score {
            (best, best_score) = (candidate, value);
        }
    }
    best as f64 + fraction
}
