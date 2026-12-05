use std::sync::atomic::{AtomicU32, Ordering};

const SEED_STEP: u32 = 0x9e37_79b9;
static NEXT_NOISE_SEED: AtomicU32 = AtomicU32::new(0x891a_24b7);

struct NoiseChannel {
    seed: u32,
    low: f32,
}

impl NoiseChannel {
    fn next(&mut self, coefficient: f32, dark: bool) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let white = (self.seed >> 8) as f32 / 8_388_608.0 - 1.0;
        self.low += (white - self.low) * coefficient;
        if dark {
            self.low
        } else {
            (white - self.low) * 0.65
        }
    }
}

pub(in crate::desktop::audio) struct ExtraColor {
    noise: Vec<NoiseChannel>,
    noise_coefficient: f32,
    dub_line: Vec<f32>,
    dub_low: Vec<f32>,
    dub_coefficients: [f32; 2],
    dub_tap: usize,
    dub_write: usize,
    dub_valid: usize,
    positions: [f32; 2],
    targets: [f32; 2],
    ramp_step: f32,
}

impl ExtraColor {
    pub fn new(rate: u32, channels: usize, positions: [f32; 2]) -> Self {
        let coefficient = |cutoff: f32| 1.0 - (-std::f32::consts::TAU * cutoff / rate as f32).exp();
        let tap = (f64::from(rate) * 0.18).round() as usize;
        let tap = tap.clamp(1, (192_000 / channels).max(1));
        let noise = (0..channels)
            .map(|_| NoiseChannel {
                seed: NEXT_NOISE_SEED
                    .fetch_add(SEED_STEP, Ordering::Relaxed)
                    .max(1),
                low: 0.0,
            })
            .collect();
        Self {
            noise,
            noise_coefficient: coefficient(950.0),
            dub_line: vec![0.0; tap * channels],
            dub_low: vec![0.0; channels],
            dub_coefficients: [coefficient(900.0), coefficient(4_200.0)],
            dub_tap: tap,
            dub_write: 0,
            dub_valid: 0,
            positions,
            targets: positions,
            ramp_step: (rate as f32 * 0.02).max(1.0).recip(),
        }
    }

    pub fn set_positions(&mut self, positions: [f32; 2]) {
        self.targets = positions;
    }

    pub fn begin_frame(&mut self) {
        let previous_dub = self.positions[1];
        for (position, target) in self.positions.iter_mut().zip(self.targets) {
            *position += (target - *position).clamp(-self.ramp_step, self.ramp_step);
        }
        if previous_dub != 0.0 && self.positions[1] == 0.0 {
            self.dub_valid = 0;
            self.dub_low.fill(0.0);
        }
    }

    pub fn sample(&mut self, channel: usize, mut dry: f32) -> f32 {
        let [noise, dub] = self.positions;
        if noise != 0.0 {
            let texture = self.noise[channel].next(self.noise_coefficient, noise < 0.0);
            dry += (texture.clamp(-1.0, 1.0) - dry) * (noise.abs() * 0.22);
        }
        if dub == 0.0 {
            return dry;
        }
        let channels = self.dub_low.len();
        let index = self.dub_write * channels + channel;
        let delayed = if self.dub_valid == self.dub_tap {
            self.dub_line[index]
        } else {
            0.0
        };
        let low = &mut self.dub_low[channel];
        *low += (delayed - *low) * self.dub_coefficients[usize::from(dub > 0.0)];
        let wet = *low;
        let amount = dub.abs();
        let feedback = 0.22 + 0.28 * amount;
        self.dub_line[index] = dry * (1.0 - feedback) + wet * feedback;
        if channel + 1 == channels {
            self.dub_write = (self.dub_write + 1) % self.dub_tap;
            self.dub_valid = (self.dub_valid + 1).min(self.dub_tap);
        }
        dry + (wet - dry) * (0.65 * amount)
    }
}
