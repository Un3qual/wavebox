use super::delay::DelayLine;

const COMBS_MS: [usize; 4] = [30, 37, 41, 44];
const DIFFUSERS_MS: [usize; 2] = [5, 2];
const MAX_LINE_SAMPLES: usize = 192_000 * 2 / 20;
const COMB_FEEDBACK: f32 = 0.69;
const ALLPASS_FEEDBACK: f32 = 0.5;

type Delay = (DelayLine, [usize; 2]);

pub(super) struct Reverb {
    combs: [Delay; COMBS_MS.len()],
    diffusers: [Delay; DIFFUSERS_MS.len()],
    damping: Vec<[f32; COMBS_MS.len()]>,
    mix: f32,
    ramp_step: f32,
    initialized: bool,
}

impl Reverb {
    pub fn new(rate: u32, channels: usize) -> Self {
        let max_delay = (MAX_LINE_SAMPLES / channels).max(2) - 1;
        // Keep the room size within the per-line allocation bound.
        let rate_for_taps = (rate as usize).min(max_delay * 1_000 / (COMBS_MS[3] + 1));
        let delay = |ms: usize| {
            let tap = (rate_for_taps * ms / 1_000).max(1);
            let offset_tap = (tap + (rate_for_taps / 1_000).max(1)).min(max_delay);
            (DelayLine::new(offset_tap + 1, channels), [tap, offset_tap])
        };
        Self {
            combs: COMBS_MS.map(delay),
            diffusers: DIFFUSERS_MS.map(delay),
            damping: vec![[0.0; COMBS_MS.len()]; channels],
            mix: 0.0,
            ramp_step: (rate as f32 * 0.01).max(1.0).recip(),
            initialized: false,
        }
    }

    pub fn begin_frame(&mut self, mix: f32) {
        if self.initialized {
            self.mix += (mix - self.mix).clamp(-self.ramp_step, self.ramp_step);
        } else {
            self.mix = mix;
            self.initialized = true;
        }
        if self.mix == 0.0 && self.combs[0].0.has_history() {
            for (line, _) in self.combs.iter_mut().chain(&mut self.diffusers) {
                line.clear();
            }
        }
    }

    pub fn sample(&mut self, channel: usize, dry: f32) -> f32 {
        if self.mix == 0.0 {
            return dry;
        }
        let damping = &mut self.damping[channel];
        if !self.combs[0].0.has_history() {
            *damping = [0.0; COMBS_MS.len()];
        }
        // Parallel damped combs build the decay. Short all-pass stages
        // diffuse the individual repeats without changing their energy.
        let mut wet = 0.0;
        for ((line, taps), damped) in self.combs.iter_mut().zip(damping) {
            let delayed = line.read(channel, taps[channel % 2]);
            *damped += (delayed - *damped) * 0.55;
            line.push(channel, dry + *damped * COMB_FEEDBACK);
            wet += delayed * (1.0 - COMB_FEEDBACK) / COMBS_MS.len() as f32;
        }
        for (line, taps) in &mut self.diffusers {
            let delayed = line.read(channel, taps[channel % 2]);
            line.push(channel, wet + delayed * ALLPASS_FEEDBACK);
            wet = delayed - wet * ALLPASS_FEEDBACK;
        }
        dry * (1.0 - self.mix) + wet * self.mix
    }
}
