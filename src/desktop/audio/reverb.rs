const COMBS_MS: [usize; 4] = [30, 37, 41, 44];
const DIFFUSERS_MS: [usize; 2] = [5, 2];
const MAX_LINE_SAMPLES: usize = 192_000 * 2 / 20;
const COMB_FEEDBACK: f32 = 0.69;
const ALLPASS_FEEDBACK: f32 = 0.5;

struct Delay {
    samples: Vec<f32>,
    channels: usize,
    frames: usize,
    taps: [usize; 2],
    head: usize,
}

impl Delay {
    fn new(ms: usize, rate: usize, channels: usize) -> Self {
        let max_delay = (MAX_LINE_SAMPLES / channels).max(2) - 1;
        // Compress the room size uniformly if a wide or high-rate source
        // would exceed the per-line allocation bound.
        let rate = rate.min(max_delay * 1_000 / (COMBS_MS[3] + 1));
        let tap = (rate * ms / 1_000).max(1);
        let offset_tap = (tap + (rate / 1_000).max(1)).min(max_delay);
        let frames = offset_tap + 1;
        Self {
            samples: vec![0.0; frames * channels],
            channels,
            frames,
            taps: [tap, offset_tap],
            head: 0,
        }
    }

    fn read(&self, channel: usize, valid: usize) -> f32 {
        let tap = self.taps[channel % 2];
        if valid < tap {
            0.0
        } else {
            let frame = (self.head + self.frames - tap) % self.frames;
            self.samples[frame * self.channels + channel]
        }
    }

    fn write(&mut self, channel: usize, value: f32) {
        self.samples[self.head * self.channels + channel] = value;
        if channel + 1 == self.channels {
            self.head = (self.head + 1) % self.frames;
        }
    }
}

pub(super) struct Reverb {
    combs: [Delay; COMBS_MS.len()],
    diffusers: [Delay; DIFFUSERS_MS.len()],
    damping: Vec<[f32; COMBS_MS.len()]>,
    mix: f32,
    ramp_step: f32,
    valid: usize,
    initialized: bool,
}

impl Reverb {
    pub fn new(rate: u32, channels: usize) -> Self {
        let delay = |ms| Delay::new(ms, rate as usize, channels);
        Self {
            combs: COMBS_MS.map(delay),
            diffusers: DIFFUSERS_MS.map(delay),
            damping: vec![[0.0; COMBS_MS.len()]; channels],
            mix: 0.0,
            ramp_step: (rate as f32 * 0.01).max(1.0).recip(),
            valid: 0,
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
        if self.mix == 0.0 {
            self.valid = 0;
        }
    }

    pub fn sample(&mut self, channel: usize, dry: f32) -> f32 {
        if self.mix == 0.0 {
            return dry;
        }
        let damping = &mut self.damping[channel];
        if self.valid == 0 {
            *damping = [0.0; COMBS_MS.len()];
        }
        // Parallel damped combs build the decay. Short all-pass stages
        // diffuse the individual repeats without changing their energy.
        let mut wet = 0.0;
        for (delay, damped) in self.combs.iter_mut().zip(damping) {
            let delayed = delay.read(channel, self.valid);
            *damped += (delayed - *damped) * 0.55;
            delay.write(channel, dry + *damped * COMB_FEEDBACK);
            wet += delayed * (1.0 - COMB_FEEDBACK) / COMBS_MS.len() as f32;
        }
        for delay in &mut self.diffusers {
            let delayed = delay.read(channel, self.valid);
            delay.write(channel, wet + delayed * ALLPASS_FEEDBACK);
            wet = delayed - wet * ALLPASS_FEEDBACK;
        }
        if channel + 1 == self.damping.len() {
            self.valid = self.valid.saturating_add(1);
        }
        dry * (1.0 - self.mix) + wet * self.mix
    }
}
