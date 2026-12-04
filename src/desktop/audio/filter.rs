use std::f64::consts::{PI, SQRT_2};

pub(super) struct DeckFilter {
    rate: f64,
    position: f64,
    target: f64,
    ramp: u32,
    mix: f64,
    coefficients: [f64; 3],
    states: Vec<[f64; 2]>,
}

impl DeckFilter {
    pub fn new(rate: u32, channels: usize, position: f32) -> Self {
        let mut filter = Self {
            rate: f64::from(rate),
            position: f64::from(position),
            target: f64::from(position),
            ramp: 0,
            mix: 0.0,
            coefficients: [0.0; 3],
            states: vec![[0.0; 2]; channels],
        };
        filter.update_cutoff();
        filter
    }

    pub fn set_position(&mut self, position: f32) {
        let position = f64::from(position);
        if position != self.target {
            self.target = position;
            self.ramp = (self.rate as u32 / 50).max(1);
        }
    }

    pub fn begin_frame(&mut self) {
        if self.ramp == 0 {
            return;
        }

        let previous = self.position;
        self.position += (self.target - self.position) / f64::from(self.ramp);
        self.ramp -= 1;
        if self.position == 0.0 || previous.is_sign_negative() != self.position.is_sign_negative() {
            // Clear the outgoing poles while the blend is almost entirely dry.
            self.states.fill([0.0; 2]);
        }
        self.update_cutoff();
    }

    fn update_cutoff(&mut self) {
        let amount = self.position.abs();
        let wet = (amount / 0.12).min(1.0);
        self.mix = wet * wet * (3.0 - 2.0 * wet);
        if self.mix == 0.0 {
            return;
        }

        let limit = self.rate * 0.44;
        let (start, finish) = if self.position < 0.0 {
            let top = 18_000.0_f64.min(limit);
            (top, 70.0_f64.min(top * 0.5))
        } else {
            let top = 12_000.0_f64.min(limit);
            (30.0_f64.min(top * 0.5), top)
        };
        let cutoff = start * (finish / start).powf(amount);
        // Andrew Simper's trapezoidal state-variable filter, with Butterworth
        // damping. The integrators stay stable as the cutoff moves.
        // https://www.cytomic.com/files/dsp/SvfLinearTrapOptimised.pdf
        let g = (PI * cutoff / self.rate).tan();
        let a1 = 1.0 / (1.0 + g * (g + SQRT_2));
        let a2 = g * a1;
        self.coefficients = [a1, a2, g * a2];
    }

    pub fn sample(&mut self, channel: usize, input: f64) -> f64 {
        if self.mix == 0.0 {
            return input;
        }
        let [a1, a2, a3] = self.coefficients;
        let state = &mut self.states[channel];
        let delta = input - state[1];
        let band = a1 * state[0] + a2 * delta;
        let low = state[1] + a2 * state[0] + a3 * delta;
        *state = [2.0 * band - state[0], 2.0 * low - state[1]];
        let filtered = if self.position < 0.0 {
            low
        } else {
            input - SQRT_2 * band - low
        };
        input + (filtered - input) * self.mix
    }
}
