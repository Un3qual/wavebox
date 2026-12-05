use super::echo::{EffectControl, EffectKind, EffectTempo};

pub(super) struct BeatEffects {
    tempo: EffectTempo,
    tempo_revision: usize,
    rate: f64,
    ramp_step: f32,
    trans_gain: f32,
    flanger_mix: f32,
    delay: f64,
    delay_line: Vec<f32>,
    delay_capacity: usize,
    delay_write: usize,
    delay_valid: usize,
    channels: usize,
    initialized: bool,
}

impl BeatEffects {
    pub fn new(rate: u32, channels: usize) -> Self {
        let delay_capacity = (f64::from(rate) * 0.008).ceil() as usize + 2;
        Self {
            tempo: EffectTempo::default(),
            tempo_revision: 0,
            rate: f64::from(rate),
            ramp_step: (rate as f32 * 0.005).max(1.0).recip(),
            trans_gain: 1.0,
            flanger_mix: 0.0,
            delay: 1.0,
            delay_line: vec![0.0; delay_capacity * channels],
            delay_capacity,
            delay_write: 0,
            delay_valid: 0,
            channels,
            initialized: false,
        }
    }

    pub fn begin_frame(&mut self, control: &EffectControl, source_frame: f64, echo_out: bool) {
        let (mut trans_gain, mut flanger_mix) = (1.0, 0.0);
        let kind = control.kind();
        if !echo_out && control.enabled() && matches!(kind, EffectKind::Trans | EffectKind::Flanger)
        {
            control.refresh_tempo(&mut self.tempo_revision, &mut self.tempo);
            let source_us = source_frame * 1_000_000.0 / self.rate;
            if let Some(beats) = self.tempo.beat_position(source_us) {
                let cycle = (beats / control.division().beats()).rem_euclid(1.0);
                match kind {
                    EffectKind::Trans if cycle >= 0.5 => trans_gain = 1.0 - control.mix(),
                    EffectKind::Flanger => {
                        let sweep = 1.0 - (2.0 * cycle - 1.0).abs();
                        self.delay = (self.rate * (0.001 + sweep * 0.007)).max(1.0);
                        flanger_mix = control.mix() * 0.5;
                    }
                    _ => {}
                }
            }
        }
        if self.initialized {
            self.trans_gain +=
                (trans_gain - self.trans_gain).clamp(-self.ramp_step, self.ramp_step);
            self.flanger_mix +=
                (flanger_mix - self.flanger_mix).clamp(-self.ramp_step, self.ramp_step);
        } else {
            self.initialized = true;
            self.trans_gain = trans_gain;
            self.flanger_mix = flanger_mix;
        }
        if self.flanger_mix == 0.0 {
            self.delay_valid = 0;
        }
    }

    pub fn sample(&mut self, channel: usize, dry: f32) -> f32 {
        let dry = dry * self.trans_gain;
        if self.flanger_mix == 0.0 {
            return dry;
        }
        let lower = self.delay.floor() as usize;
        let fraction = (self.delay - lower as f64) as f32;
        let front = self.delayed(channel, lower);
        let back = self.delayed(channel, lower + 1);
        let wet = front + (back - front) * fraction;
        self.delay_line[self.delay_write * self.channels + channel] = dry;
        if channel + 1 == self.channels {
            self.delay_write = (self.delay_write + 1) % self.delay_capacity;
            self.delay_valid = (self.delay_valid + 1).min(self.delay_capacity - 1);
        }
        dry * (1.0 - self.flanger_mix) + wet * self.flanger_mix
    }

    fn delayed(&self, channel: usize, delay: usize) -> f32 {
        if delay > self.delay_valid {
            return 0.0;
        }
        let frame = (self.delay_write + self.delay_capacity - delay) % self.delay_capacity;
        self.delay_line[frame * self.channels + channel]
    }
}
