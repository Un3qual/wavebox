use std::{
    f64::consts::TAU,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32, Ordering},
    },
};

use super::{
    beat_effects::BeatEffects,
    echo::{Echo, EffectControl, EffectKind},
    filter::{ColorKind, Crush, DeckFilter, ExtraColor},
    meter::{Peak, PeakCapture},
    reverb::Reverb,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::desktop) enum EqBand {
    Low,
    Mid,
    High,
}

impl EqBand {
    pub const ALL: [Self; 3] = [Self::Low, Self::Mid, Self::High];

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Mid => "Mid",
            Self::High => "High",
        }
    }

    fn frequency(self) -> f64 {
        match self {
            Self::Low => 250.0,
            Self::Mid => 1_000.0,
            Self::High => 4_000.0,
        }
    }
}

pub(super) struct DeckTone {
    db: [AtomicU32; 3],
    filter: AtomicU32,
    color_kind: AtomicU8,
    auto_gain: AtomicU32,
    pub(super) effects: EffectControl,
}

impl Default for DeckTone {
    fn default() -> Self {
        Self {
            db: Default::default(),
            filter: AtomicU32::new(0),
            color_kind: AtomicU8::new(ColorKind::default() as u8),
            auto_gain: AtomicU32::new(1.0_f32.to_bits()),
            effects: EffectControl::default(),
        }
    }
}

impl DeckTone {
    pub fn set(&self, band: EqBand, db: f32) {
        self.db[band as usize].store(db.clamp(-24.0, 6.0).to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self, band: EqBand) -> f32 {
        f32::from_bits(self.db[band as usize].load(Ordering::Relaxed))
    }

    pub fn set_filter(&self, position: f32) {
        if position.is_finite() {
            self.filter
                .store(position.clamp(-1.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }

    pub fn filter(&self) -> f32 {
        f32::from_bits(self.filter.load(Ordering::Relaxed))
    }

    pub fn set_color_kind(&self, kind: ColorKind) {
        self.color_kind.store(kind as u8, Ordering::Relaxed);
    }

    pub fn color_kind(&self) -> ColorKind {
        ColorKind::ALL[self.color_kind.load(Ordering::Relaxed) as usize]
    }

    fn color_positions(&self) -> [f32; ColorKind::ALL.len()] {
        let mut positions = [0.0; ColorKind::ALL.len()];
        positions[self.color_kind() as usize] = self.filter();
        positions
    }

    pub fn set_auto_gain(&self, gain: f32) {
        self.auto_gain.store(gain.to_bits(), Ordering::Relaxed);
    }

    fn auto_gain(&self) -> f32 {
        f32::from_bits(self.auto_gain.load(Ordering::Relaxed))
    }
}

const UPDATE_FRAMES: u32 = 64;

fn biquad(band: EqBand, db: f32, rate: u32) -> [f64; 5] {
    // Keep the matching numerator and denominator at 0 dB. Interpolating
    // from an identity with different poles can introduce a transient boost.
    // Robert Bristow-Johnson's shelf and peaking filters, normalized by a0.
    // https://www.w3.org/TR/audio-eq-cookbook/
    let rate = f64::from(rate);
    let radians = TAU * (band.frequency() / rate).min(0.45);
    let (sin, cos) = radians.sin_cos();
    let a = 10.0_f64.powf(f64::from(db) / 40.0);
    let alpha = sin / std::f64::consts::SQRT_2;
    let shelf = 2.0 * a.sqrt() * alpha;
    let plus = a + 1.0;
    let minus = a - 1.0;
    let (numerator, denominator) = match band {
        EqBand::Low => (
            [
                a * (plus - minus * cos + shelf),
                2.0 * a * (minus - plus * cos),
                a * (plus - minus * cos - shelf),
            ],
            [
                plus + minus * cos + shelf,
                -2.0 * (minus + plus * cos),
                plus + minus * cos - shelf,
            ],
        ),
        EqBand::Mid => (
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        ),
        EqBand::High => (
            [
                a * (plus + minus * cos + shelf),
                -2.0 * a * (minus + plus * cos),
                a * (plus + minus * cos - shelf),
            ],
            [
                plus - minus * cos + shelf,
                2.0 * (minus - plus * cos),
                plus - minus * cos - shelf,
            ],
        ),
    };
    let [b0, b1, b2] = numerator;
    let [a0, a1, a2] = denominator;
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}

pub(super) struct DeckProcessor {
    control: Arc<DeckTone>,
    capture: PeakCapture,
    rate: u32,
    db: [f32; 3],
    current: [[f64; 5]; 3],
    target: [[f64; 5]; 3],
    states: Vec<[[f64; 2]; 3]>,
    ramp: u32,
    until_update: u32,
    auto_gain: f32,
    auto_gain_target: f32,
    auto_gain_ramp: u32,
    active: bool,
    filter: DeckFilter,
    crush: Crush,
    extra_color: ExtraColor,
    echo: Echo,
    beat_effects: BeatEffects,
    reverb: Reverb,
}

impl DeckProcessor {
    pub fn new(control: Arc<DeckTone>, peak: Arc<Peak>, rate: u32, channels: usize) -> Self {
        let db = EqBand::ALL.map(|band| control.get(band));
        let current = std::array::from_fn(|i| biquad(EqBand::ALL[i], db[i], rate));
        let auto_gain = control.auto_gain();
        let [filter, crush, noise, dub] = control.color_positions();
        Self {
            echo: Echo::new(rate, channels),
            beat_effects: BeatEffects::new(rate, channels),
            reverb: Reverb::new(rate, channels),
            filter: DeckFilter::new(rate, channels, filter),
            crush: Crush::new(rate, channels, crush),
            extra_color: ExtraColor::new(rate, channels, [noise, dub]),
            capture: PeakCapture::new(peak, rate, channels),
            control,
            rate,
            db,
            current,
            target: current,
            states: vec![[[0.0; 2]; 3]; channels],
            ramp: 0,
            until_update: UPDATE_FRAMES,
            auto_gain,
            auto_gain_target: auto_gain,
            auto_gain_ramp: 0,
            active: db != [0.0; 3],
        }
    }

    pub fn begin_frame(&mut self) {
        self.until_update -= 1;
        if self.until_update == 0 {
            self.until_update = UPDATE_FRAMES;
            let [filter, crush, noise, dub] = self.control.color_positions();
            self.filter.set_position(filter);
            self.crush.set_position(crush);
            self.extra_color.set_positions([noise, dub]);
            let gain = self.control.auto_gain();
            if gain != self.auto_gain_target {
                self.auto_gain_target = gain;
                self.auto_gain_ramp = (self.rate / 100).max(1);
            }
            let db = EqBand::ALL.map(|band| self.control.get(band));
            if db != self.db {
                self.db = db;
                self.target = std::array::from_fn(|i| biquad(EqBand::ALL[i], db[i], self.rate));
                self.ramp = (self.rate / 100).max(1);
                self.active = true;
            }
        }
        if self.auto_gain_ramp > 0 {
            self.auto_gain += (self.auto_gain_target - self.auto_gain) / self.auto_gain_ramp as f32;
            self.auto_gain_ramp -= 1;
            if self.auto_gain_ramp == 0 {
                self.auto_gain = self.auto_gain_target;
            }
        }
        self.filter.begin_frame();
        self.crush.begin_frame();
        self.extra_color.begin_frame();
        if self.ramp > 0 {
            let frames = f64::from(self.ramp);
            for (current, target) in self.current.iter_mut().zip(self.target) {
                for (coefficient, target) in current.iter_mut().zip(target) {
                    *coefficient += (target - *coefficient) / frames;
                }
            }
            self.ramp -= 1;
            if self.ramp == 0 {
                self.current = self.target;
                self.active = self.db != [0.0; 3];
                for (index, db) in self.db.into_iter().enumerate() {
                    if db == 0.0 {
                        for channel in &mut self.states {
                            channel[index] = [0.0; 2];
                        }
                    }
                }
            }
        }
    }

    pub fn effects_frame(&mut self, phase: f64, speed: f64, echo_out: bool) {
        let control = &self.control.effects;
        let frame = control.frame();
        let reverb = (!echo_out)
            .then(|| frame.effect(EffectKind::Reverb))
            .flatten();
        self.reverb
            .begin_frame(reverb.map_or(0.0, |effect| effect.mix()));
        self.beat_effects
            .begin_frame(control, frame, phase, echo_out);
        self.echo
            .begin_frame(control, frame.delay(), phase, speed, echo_out);
    }

    pub fn echo_out_finished(&self) -> bool {
        self.echo.echo_out_finished()
    }

    pub fn sample(&mut self, channel: usize, sample: f32, mute: bool) -> f32 {
        let mut sample = f64::from(sample) * f64::from(self.auto_gain);
        if self.active {
            for (coefficients, state) in self.current.iter().zip(&mut self.states[channel]) {
                let [b0, b1, b2, a1, a2] = *coefficients;
                let filtered = b0 * sample + state[0];
                state[0] = b1 * sample - a1 * filtered + state[1];
                state[1] = b2 * sample - a2 * filtered;
                sample = filtered;
            }
        }
        let sample = self.filter.sample(channel, sample);
        let sample = self.crush.sample(channel, sample) as f32;
        let sample = self.extra_color.sample(channel, sample);
        let sample = self.reverb.sample(channel, sample);
        let sample = self.beat_effects.sample(channel, sample);
        let sample = self.echo.sample(channel, sample);
        let sample = if mute { 0.0 } else { sample };
        self.capture.push(sample);
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_adds_bipolar_stereo_texture_and_returns_to_dry_at_center() {
        let render = |position| {
            let tone = Arc::new(DeckTone::default());
            tone.set_color_kind(ColorKind::Noise);
            tone.set_filter(position);
            let mut processor = DeckProcessor::new(tone.clone(), Arc::default(), 8_000, 2);
            let mut frames = Vec::new();
            for _ in 0..2_048 {
                processor.begin_frame();
                frames.push([
                    processor.sample(0, 0.0, false),
                    processor.sample(1, 0.0, false),
                ]);
            }
            tone.set_filter(0.0);
            for _ in 0..240 {
                processor.begin_frame();
                processor.sample(0, 0.125, false);
                processor.sample(1, -0.25, false);
            }
            assert_eq!(
                [
                    processor.sample(0, 0.125, false),
                    processor.sample(1, -0.25, false)
                ],
                [0.125, -0.25]
            );
            frames
        };
        let dark = render(-1.0);
        let bright = render(1.0);
        assert!(
            bright
                .iter()
                .any(|frame| frame[0].abs() > 0.06 && frame[0] != frame[1])
        );
        assert!(bright.iter().flatten().all(|sample| sample.abs() < 0.3));
        let roughness = |pcm: &[[f32; 2]]| {
            let power: f32 = pcm.iter().map(|frame| frame[0].powi(2)).sum();
            let delta: f32 = pcm
                .windows(2)
                .map(|pair| (pair[1][0] - pair[0][0]).powi(2))
                .sum();
            delta / power
        };
        assert!(roughness(&bright) > roughness(&dark) * 1.8);
    }

    #[test]
    fn dub_echo_repeats_transients_without_crossing_channels_or_resurrecting_its_tail() {
        let rate = 8_000;
        let tone = Arc::new(DeckTone::default());
        tone.set_color_kind(ColorKind::DubEcho);
        tone.set_filter(1.0);
        let mut processor = DeckProcessor::new(tone.clone(), Arc::default(), rate, 2);
        let tap = rate as usize * 18 / 100;
        let mut repeats = Vec::new();
        for frame in 0..=tap * 2 {
            processor.begin_frame();
            let dry = if frame == 0 { 0.5 } else { 0.0 };
            let left = processor.sample(0, dry, false);
            let right = processor.sample(1, 0.0, false);
            assert_eq!(right, 0.0);
            if frame > 0 && frame < tap {
                assert_eq!(left, 0.0);
            }
            if frame == tap || frame == tap * 2 {
                repeats.push(left);
            }
        }
        assert!(repeats[0] > 0.15 && repeats[1] > 0.06 && repeats[1] < repeats[0]);
        for position in [0.0, 1.0] {
            tone.set_filter(position);
            for _ in 0..240 {
                processor.begin_frame();
                processor.sample(0, 0.0, false);
                processor.sample(1, 0.0, false);
            }
        }
        for _ in 0..tap {
            processor.begin_frame();
            assert_eq!(processor.sample(0, 0.0, false), 0.0);
            assert_eq!(processor.sample(1, 0.0, false), 0.0);
        }
    }

    #[test]
    fn filter_directions_attenuate_opposite_bands_and_bypass_preserves_stereo() {
        let rate = 48_000;
        for (position, passed, rejected) in [(-0.7, 80.0, 8_000.0), (0.7, 8_000.0, 80.0)] {
            let control = Arc::new(DeckTone::default());
            control.set_filter(position);
            let mut processor = DeckProcessor::new(control.clone(), Arc::default(), rate, 2);
            let mut energies = [0.0; 2];
            for frame in 0..9_600 {
                processor.begin_frame();
                let tone =
                    |hz: f64| 0.35 * (TAU * f64::from(frame) * hz / f64::from(rate)).sin() as f32;
                let values = [
                    processor.sample(0, tone(passed), false),
                    processor.sample(1, tone(rejected), false),
                ];
                if frame >= 4_800 {
                    for (energy, sample) in energies.iter_mut().zip(values) {
                        *energy += sample * sample;
                    }
                }
            }
            assert!(
                energies[0] > 270.0,
                "{position}: passing energy {}",
                energies[0]
            );
            assert!(
                energies[1] < 0.3,
                "{position}: rejected energy {}",
                energies[1]
            );

            control.set_filter(0.0);
            for _ in 0..1_200 {
                processor.begin_frame();
                processor.sample(0, 0.3, false);
                assert!(processor.sample(1, 0.0, false).is_finite());
            }
            assert_eq!(processor.sample(0, -0.35, false), -0.35);
            assert_eq!(processor.sample(1, 0.45, false), 0.45);
        }
    }

    #[test]
    fn cutting_from_flat_does_not_create_a_transient_boost() {
        for (rate, band, frequency) in [
            (48_000, EqBand::Low, 2_000.0),
            (384_000, EqBand::High, 16_000.0),
        ] {
            let control = Arc::new(DeckTone::default());
            let mut eq = DeckProcessor::new(control.clone(), Arc::default(), rate, 1);
            let mut peak = 0.0_f32;
            for frame in 0..rate / 20 {
                if frame == 256 {
                    control.set(band, -24.0);
                }
                eq.begin_frame();
                let signal =
                    (TAU * f64::from(frame) * frequency / f64::from(rate)).sin() as f32 * 0.5;
                peak = peak.max(eq.sample(0, signal, false).abs());
            }
            assert!(peak <= 0.52, "{rate} Hz transition peaked at {peak}");
        }
    }

    #[test]
    fn all_bands_cut_the_intended_frequencies_and_reset_to_transparent_stereo() {
        let rate = 48_000;
        for (band, frequency) in [
            (EqBand::Low, 60.0),
            (EqBand::Mid, 1_000.0),
            (EqBand::High, 10_000.0),
        ] {
            let control = Arc::new(DeckTone::default());
            let mut eq = DeckProcessor::new(control.clone(), Arc::default(), rate, 2);
            control.set(band, -24.0);
            let mut input_energy = 0.0_f32;
            let mut output_energy = 0.0_f32;
            for frame in 0..9_600 {
                eq.begin_frame();
                let signal =
                    (TAU * f64::from(frame) * frequency / f64::from(rate)).sin() as f32 * 0.5;
                let processed = eq.sample(0, signal, false);
                assert_eq!(eq.sample(1, 0.0, false), 0.0);
                if frame >= 4_800 {
                    input_energy += signal * signal;
                    output_energy += processed * processed;
                }
            }
            assert!(output_energy / input_energy < 0.03);

            control.set(band, 0.0);
            for _ in 0..1_000 {
                eq.begin_frame();
                eq.sample(0, 0.0, false);
                eq.sample(1, 0.0, false);
            }
            eq.begin_frame();
            assert_eq!(eq.sample(0, -0.35, false), -0.35);
            assert_eq!(eq.sample(1, 0.45, false), 0.45);
        }
    }
}
