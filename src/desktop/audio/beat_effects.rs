use super::echo::{EffectControl, EffectKind, EffectTempo, FxFrame, FxTiming};

pub(super) struct BeatEffects {
    tempo: EffectTempo,
    tempo_revision: usize,
    rate: f64,
    ramp_step: f32,
    trans_gain: f32,
    flanger_mix: f32,
    phaser_mix: f32,
    phaser_coefficient: f32,
    phaser_states: Vec<[f32; 4]>,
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
            phaser_mix: 0.0,
            phaser_coefficient: 0.0,
            phaser_states: vec![[0.0; 4]; channels],
            delay: 1.0,
            delay_line: vec![0.0; delay_capacity * channels],
            delay_capacity,
            delay_write: 0,
            delay_valid: 0,
            channels,
            initialized: false,
        }
    }

    pub fn begin_frame(
        &mut self,
        control: &EffectControl,
        frame: FxFrame,
        timing: FxTiming,
        echo_out: bool,
    ) {
        let (mut trans_gain, mut flanger_mix, mut phaser_mix) = (1.0, 0.0, 0.0);
        let trans = frame.effect(EffectKind::Trans);
        let flanger = frame.effect(EffectKind::Flanger);
        let phaser = frame.effect(EffectKind::Phaser);
        if !echo_out && (trans.is_some() || flanger.is_some() || phaser.is_some()) {
            let beat_position = match timing {
                FxTiming::Deck { source_frame, .. } => {
                    control.refresh_tempo(&mut self.tempo_revision, &mut self.tempo);
                    let source_us = source_frame * 1_000_000.0 / self.rate;
                    self.tempo.beat_position(source_us)
                }
                FxTiming::Tap { beat, .. } => Some(beat),
            };
            if let Some(beats) = beat_position {
                let cycle = |division: super::echo::EchoDivision| {
                    (beats / division.beats()).rem_euclid(1.0)
                };
                let sweep = |division| 1.0 - (2.0 * cycle(division) - 1.0).abs();
                if let Some(effect) = trans
                    && cycle(effect.division) >= 0.5
                {
                    trans_gain = 1.0 - effect.mix();
                }
                if let Some(effect) = flanger {
                    self.delay = (self.rate * (0.001 + sweep(effect.division) * 0.007)).max(1.0);
                    flanger_mix = effect.mix() * 0.5;
                }
                if let Some(effect) = phaser {
                    let tuned = (0.025 + sweep(effect.division) * 0.55) * (48_000.0 / self.rate);
                    let g = tuned.min(4.0) as f32;
                    self.phaser_coefficient = (g - 1.0) / (g + 1.0);
                    phaser_mix = effect.mix() * 0.5;
                }
            }
        }
        let previous_phaser_mix = self.phaser_mix;
        if self.initialized {
            self.trans_gain +=
                (trans_gain - self.trans_gain).clamp(-self.ramp_step, self.ramp_step);
            self.flanger_mix +=
                (flanger_mix - self.flanger_mix).clamp(-self.ramp_step, self.ramp_step);
            self.phaser_mix +=
                (phaser_mix - self.phaser_mix).clamp(-self.ramp_step, self.ramp_step);
        } else {
            self.initialized = true;
            self.trans_gain = trans_gain;
            self.flanger_mix = flanger_mix;
            self.phaser_mix = phaser_mix;
        }
        if self.flanger_mix == 0.0 {
            self.delay_valid = 0;
        }
        if previous_phaser_mix != 0.0 && self.phaser_mix == 0.0 {
            self.phaser_states.fill([0.0; 4]);
        }
    }

    pub fn sample(&mut self, channel: usize, dry: f32) -> f32 {
        let mut dry = dry * self.trans_gain;
        if self.phaser_mix != 0.0 {
            let mut wet = dry;
            for state in &mut self.phaser_states[channel] {
                let next = *state + self.phaser_coefficient * wet;
                *state = wet - self.phaser_coefficient * next;
                wet = next;
            }
            dry += (wet - dry) * self.phaser_mix;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::audio::echo::EchoDivision;
    use crate::{GridAnchor, TrackPreparation};
    use std::sync::Arc;

    #[test]
    fn phaser_moves_its_response_with_grid_phase_and_division_and_bypasses_without_tempo() {
        let rate = 8_000;
        let control = EffectControl::default();
        control.set_enabled(true);
        control.set_kind(EffectKind::Phaser);
        control.set_mix(1.0);
        let impulse = |source_frame| {
            let mut effects = BeatEffects::new(rate, 2);
            let mut output = Vec::new();
            for frame in 0..64 {
                let timing = FxTiming::Deck {
                    source_frame,
                    speed: 1.0,
                };
                effects.begin_frame(&control, control.frame(), timing, false);
                output.push(effects.sample(0, if frame == 0 { 0.5 } else { 0.0 }));
                assert_eq!(effects.sample(1, 0.0), 0.0);
            }
            output
        };
        let bypass = impulse(1_000.0);
        assert_eq!(bypass[0], 0.5);
        assert!(bypass[1..].iter().all(|&sample| sample == 0.0));
        control.set_preparation(
            Some(Arc::new(TrackPreparation {
                grid: vec![GridAnchor {
                    start_us: 125_000,
                    bpm: 120.0,
                    meter: "4/4".into(),
                    beat: 1,
                }],
                ..TrackPreparation::default()
            })),
            Some(86.0),
        );
        control.set_division(EchoDivision::Half);
        let at_anchor = impulse(1_000.0);
        let halfway = impulse(2_000.0);
        assert_ne!(at_anchor, bypass);
        assert_ne!(at_anchor, halfway);
        assert_eq!(at_anchor, impulse(3_000.0));
        assert!(
            halfway
                .iter()
                .all(|sample| sample.is_finite() && sample.abs() <= 0.5)
        );
        control.set_division(EchoDivision::One);
        assert_ne!(halfway, impulse(2_000.0));
    }
}
