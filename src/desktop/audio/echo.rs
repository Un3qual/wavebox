use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::{TrackPreparation, desktop::beatgrid::bpm_at};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum EchoDivision {
    Quarter = 0,
    Half = 1,
    One = 2,
    Two = 3,
    Sixteenth = 4,
    Eighth = 5,
    Four = 6,
    Eight = 7,
}

impl EchoDivision {
    pub(super) const ALL: [Self; 8] = [
        Self::Quarter,
        Self::Half,
        Self::One,
        Self::Two,
        Self::Sixteenth,
        Self::Eighth,
        Self::Four,
        Self::Eight,
    ];

    pub fn next(self) -> Self {
        match self {
            Self::Sixteenth => Self::Eighth,
            Self::Eighth => Self::Quarter,
            Self::Quarter => Self::Half,
            Self::Half => Self::One,
            Self::One => Self::Two,
            Self::Two => Self::Four,
            Self::Four => Self::Eight,
            Self::Eight => Self::Sixteenth,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Quarter => "¼",
            Self::Half => "½",
            Self::One => "1",
            Self::Two => "2",
            Self::Sixteenth => "1/16",
            Self::Eighth => "⅛",
            Self::Four => "4",
            Self::Eight => "8",
        }
    }

    pub(in crate::desktop) fn beats(self) -> f64 {
        [0.25, 0.5, 1.0, 2.0, 0.0625, 0.125, 4.0, 8.0][self as usize]
    }
}

#[derive(Clone, Default)]
pub(super) struct EffectTempo {
    preparation: Option<Arc<TrackPreparation>>,
    fallback_bpm: Option<f64>,
}

impl EffectTempo {
    pub(super) fn bpm_at(&self, time_us: i64) -> Option<f64> {
        self.preparation
            .as_ref()
            .and_then(|preparation| bpm_at(&preparation.grid, time_us))
            .or(self.fallback_bpm)
    }

    pub(super) fn beat_position(&self, time_us: f64) -> Option<f64> {
        let anchor = self.preparation.as_ref().and_then(|preparation| {
            let grid = &preparation.grid;
            let segment = grid
                .partition_point(|anchor| (anchor.start_us as f64) <= time_us)
                .saturating_sub(1);
            grid.get(segment)
        });
        let (origin, offset, bpm) = if let Some(anchor) = anchor {
            (anchor.start_us as f64, anchor.beat as f64 - 1.0, anchor.bpm)
        } else {
            (0.0, 0.0, self.fallback_bpm?)
        };
        (time_us.is_finite() && bpm.is_finite() && bpm > 0.0)
            .then(|| (time_us - origin) * bpm / 60_000_000.0 + offset)
    }
}

#[derive(Clone, Copy)]
pub(super) enum FxTiming {
    Deck { source_frame: f64, speed: f64 },
    Tap { bpm: f64, beat: f64 },
}

impl FxTiming {
    pub fn bpm(self, rate: f64, tempo: &EffectTempo) -> Option<f64> {
        match self {
            Self::Deck {
                source_frame,
                speed,
            } => {
                let source_us = (source_frame * 1_000_000.0 / rate).round() as i64;
                tempo.bpm_at(source_us).map(|bpm| bpm * speed)
            }
            Self::Tap { bpm, .. } => Some(bpm),
        }
    }

    pub fn beat_position(self, rate: f64, tempo: &EffectTempo) -> Option<f64> {
        match self {
            Self::Deck { source_frame, .. } => {
                tempo.beat_position(source_frame * 1_000_000.0 / rate)
            }
            Self::Tap { beat, .. } => Some(beat),
        }
    }

    pub fn release_bpm(self, rate: f64, tempo: &EffectTempo) -> f64 {
        self.bpm(rate, tempo)
            .filter(|bpm| bpm.is_finite() && *bpm > 0.0)
            .unwrap_or_else(|| match self {
                Self::Deck { speed, .. } if speed.is_finite() && speed > 0.0 => 120.0 * speed,
                _ => 120.0,
            })
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum EffectKind {
    #[default]
    Echo,
    Reverb,
    PingPong,
    Trans,
    Flanger,
    Phaser,
}

impl EffectKind {
    pub(super) const ALL: [Self; 6] = [
        Self::Echo,
        Self::Reverb,
        Self::PingPong,
        Self::Trans,
        Self::Flanger,
        Self::Phaser,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Echo => "Echo",
            Self::Reverb => "Reverb",
            Self::PingPong => "Ping-Pong",
            Self::Trans => "Trans",
            Self::Flanger => "Flanger",
            Self::Phaser => "Phaser",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    pub fn needs_tempo(self) -> bool {
        self != Self::Reverb
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::desktop) struct FxPreset {
    pub kind: EffectKind,
    pub division: EchoDivision,
    pub depth: u8,
}

impl FxPreset {
    pub const fn new(kind: EffectKind, division: EchoDivision, depth: u8) -> Self {
        Self {
            kind,
            division,
            depth,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ActiveFx {
    pub kind: EffectKind,
    pub division: EchoDivision,
    mix: f32,
}

impl ActiveFx {
    pub fn mix(self) -> f32 {
        self.mix
    }
}

const PAD_DEPTH_MASK: u64 = 0x7f;
const PAD_BITS: usize = 10;
const PAD_MASK: u64 = (1 << PAD_BITS) - 1;
const _: () = assert!(EffectKind::ALL.len() * PAD_BITS <= 64);
const _: () = assert!(EchoDivision::ALL.len() << 7 <= 1 << PAD_BITS);

#[derive(Clone, Copy, Default)]
pub(super) struct FxFrame {
    manual: Option<ActiveFx>,
    pads: u64,
}

impl FxFrame {
    pub fn single(preset: Option<FxPreset>) -> Self {
        Self {
            manual: preset.map(|preset| ActiveFx {
                kind: preset.kind,
                division: preset.division,
                mix: f32::from(preset.depth) * 0.01,
            }),
            pads: 0,
        }
    }

    fn packed(presets: u64, kind: EffectKind) -> Option<ActiveFx> {
        let value = (presets >> (kind as usize * PAD_BITS)) & PAD_MASK;
        let depth = (value & PAD_DEPTH_MASK) as u8;
        (depth > 0).then_some(ActiveFx {
            kind,
            division: EchoDivision::ALL[(value >> 7) as usize],
            mix: f32::from(depth) * 0.01,
        })
    }

    pub fn effect(self, kind: EffectKind) -> Option<ActiveFx> {
        Self::packed(self.pads, kind).or(self.manual.filter(|effect| effect.kind == kind))
    }

    pub fn delay(self) -> Option<ActiveFx> {
        Self::packed(self.pads, EffectKind::Echo)
            .or_else(|| Self::packed(self.pads, EffectKind::PingPong))
            .or(self
                .manual
                .filter(|effect| matches!(effect.kind, EffectKind::Echo | EffectKind::PingPong)))
    }

    pub fn is_active(self) -> bool {
        self.pads != 0 || self.manual.is_some()
    }
}

pub(super) fn pack_presets(presets: impl IntoIterator<Item = FxPreset>) -> u64 {
    let mut packed = 0;
    for preset in presets {
        let clear = match preset.kind {
            EffectKind::Echo | EffectKind::PingPong => {
                (PAD_MASK << (EffectKind::Echo as usize * PAD_BITS))
                    | (PAD_MASK << (EffectKind::PingPong as usize * PAD_BITS))
            }
            kind => PAD_MASK << (kind as usize * PAD_BITS),
        };
        let value = (u64::from(preset.division as u8) << 7) | u64::from(preset.depth.min(100));
        packed = (packed & !clear) | (value << (preset.kind as usize * PAD_BITS));
    }
    packed
}

pub(super) struct EffectControl {
    kind: AtomicU8,
    enabled: AtomicBool,
    division: AtomicU8,
    mix: AtomicU32,
    pads: AtomicU64,
    tempo: Mutex<EffectTempo>,
    tempo_revision: AtomicUsize,
    pub rack: super::fx_units::RackControl,
}

impl Default for EffectControl {
    fn default() -> Self {
        Self {
            kind: AtomicU8::new(EffectKind::default() as u8),
            enabled: AtomicBool::new(false),
            division: AtomicU8::new(EchoDivision::One as u8),
            mix: AtomicU32::new(0.35_f32.to_bits()),
            pads: AtomicU64::new(0),
            tempo: Mutex::default(),
            tempo_revision: AtomicUsize::new(0),
            rack: Default::default(),
        }
    }
}

impl EffectControl {
    pub fn kind(&self) -> EffectKind {
        EffectKind::ALL[usize::from(self.kind.load(Ordering::Relaxed))]
    }

    pub fn set_kind(&self, kind: EffectKind) {
        self.kind.store(kind as u8, Ordering::Relaxed);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn division(&self) -> EchoDivision {
        EchoDivision::ALL[usize::from(self.division.load(Ordering::Relaxed))]
    }

    pub fn set_division(&self, division: EchoDivision) {
        self.division.store(division as u8, Ordering::Relaxed);
    }

    pub fn mix(&self) -> f32 {
        f32::from_bits(self.mix.load(Ordering::Relaxed))
    }

    pub fn set_mix(&self, mix: f32) {
        if mix.is_finite() {
            self.mix
                .store(mix.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }

    pub fn frame(&self) -> FxFrame {
        let mix = self.mix();
        FxFrame {
            manual: (self.enabled() && mix > 0.0).then(|| ActiveFx {
                kind: self.kind(),
                division: self.division(),
                mix,
            }),
            pads: self.pads.load(Ordering::Relaxed),
        }
    }

    pub fn set_pads(&self, presets: impl IntoIterator<Item = FxPreset>) {
        self.pads.store(pack_presets(presets), Ordering::Relaxed);
    }

    pub fn set_preparation(&self, preparation: Option<Arc<TrackPreparation>>, bpm: Option<f64>) {
        let mut tempo = self.tempo.lock().unwrap_or_else(|error| error.into_inner());
        *tempo = EffectTempo {
            preparation,
            fallback_bpm: bpm,
        };
        self.tempo_revision.fetch_add(1, Ordering::Release);
    }

    pub(super) fn refresh_tempo(&self, seen: &mut usize, cached: &mut EffectTempo) {
        let revision = self.tempo_revision.load(Ordering::Acquire);
        if revision != *seen
            && let Ok(tempo) = self.tempo.try_lock()
        {
            *cached = tempo.clone();
            *seen = revision;
        }
    }
}

const FEEDBACK: f32 = 0.35;
const MAX_DELAY_SECONDS: usize = 6;
const MAX_BUFFER_SAMPLES: usize = MAX_DELAY_SECONDS * 192_000 * 2;
const ECHO_OUT_MIX: f32 = 0.65;

#[derive(Clone, Copy)]
pub(super) struct EchoRelease {
    pub division: EchoDivision,
    pub repeats: usize,
}

struct EchoOut {
    tap: usize,
    elapsed: usize,
    end: usize,
}

impl EchoOut {
    fn finished(&self) -> bool {
        self.elapsed >= self.end
    }
}

pub(super) struct Echo {
    rate: u32,
    channels: usize,
    buffer: Vec<f32>,
    capacity: usize,
    write: usize,
    valid: usize,
    until_update: u8,
    mix: f32,
    target_mix: f32,
    ping_pong: f32,
    target_ping_pong: f32,
    out: Option<EchoOut>,
    dry_gain: f32,
    out_fade_frames: usize,
    previous_tap: usize,
    tap: usize,
    target_tap: usize,
    transition: f32,
    ramp_step: f32,
    initialized: bool,
}

impl Echo {
    pub fn new(rate: u32, channels: usize) -> Self {
        let capacity = (rate as usize * MAX_DELAY_SECONDS).min(MAX_BUFFER_SAMPLES / channels) + 1;
        Self {
            rate,
            channels,
            buffer: vec![0.0; capacity * channels],
            capacity,
            write: 0,
            valid: 0,
            until_update: 0,
            mix: 0.0,
            target_mix: 0.0,
            ping_pong: 0.0,
            target_ping_pong: 0.0,
            out: None,
            dry_gain: 1.0,
            out_fade_frames: (rate as usize / 20).max(1),
            previous_tap: 0,
            tap: 0,
            target_tap: 0,
            transition: 1.0,
            ramp_step: (rate as f32 * 0.01).max(1.0).recip(),
            initialized: false,
        }
    }

    fn update(
        &mut self,
        tempo: &EffectTempo,
        active: Option<ActiveFx>,
        timing: FxTiming,
        release: Option<EchoRelease>,
    ) {
        let echo_out = release.is_some();
        if !echo_out {
            self.out = None;
        }
        self.target_ping_pong = if !echo_out
            && self.channels == 2
            && active.is_some_and(|effect| effect.kind == EffectKind::PingPong)
        {
            1.0
        } else {
            0.0
        };
        if !echo_out && active.is_none() {
            self.target_mix = 0.0;
            return;
        }
        if let Some(out) = &self.out {
            self.target_mix = if out.finished() { 0.0 } else { ECHO_OUT_MIX };
            return;
        }

        let rate = f64::from(self.rate);
        if let Some(release) = release {
            let bpm = timing.release_bpm(rate, tempo);
            let tap = (60.0 * release.division.beats() * rate / bpm).round() as usize;
            let tap = tap.clamp(1, self.capacity - 1);
            self.out = Some(EchoOut {
                tap,
                elapsed: 0,
                end: tap * release.repeats,
            });
            self.target_tap = tap;
            self.target_mix = ECHO_OUT_MIX;
            return;
        }

        let Some(active) = active else {
            self.target_mix = 0.0;
            return;
        };
        let delay = timing.bpm(rate, tempo).and_then(|bpm| {
            let frames = (60.0 * rate * active.division.beats() / bpm).round();
            (1.0..self.capacity as f64)
                .contains(&frames)
                .then_some(frames as usize)
        });
        if let Some(delay) = delay {
            self.target_tap = delay;
            self.target_mix = active.mix();
        } else {
            self.target_mix = 0.0;
        }
    }

    pub fn begin_frame(
        &mut self,
        tempo: &EffectTempo,
        active: Option<ActiveFx>,
        timing: FxTiming,
        release: Option<EchoRelease>,
    ) {
        if self.until_update == 0 || release.is_some() != self.out.is_some() {
            self.update(tempo, active, timing, release);
            self.until_update = 64;
        }
        self.until_update -= 1;
        if self.initialized {
            self.mix += (self.target_mix - self.mix).clamp(-self.ramp_step, self.ramp_step);
            self.ping_pong +=
                (self.target_ping_pong - self.ping_pong).clamp(-self.ramp_step, self.ramp_step);
        } else {
            self.mix = self.target_mix;
            self.ping_pong = self.target_ping_pong;
        }
        let dry_gain = if let Some(out) = &mut self.out {
            let fade = self.out_fade_frames.min(out.tap);
            let remaining = out.tap.saturating_sub(out.elapsed);
            out.elapsed = (out.elapsed + 1).min(out.end);
            remaining.min(fade) as f32 / fade as f32
        } else {
            1.0 - self.mix
        };
        if self.initialized {
            self.dry_gain += (dry_gain - self.dry_gain).clamp(-self.ramp_step, self.ramp_step);
        } else {
            self.dry_gain = dry_gain;
            self.initialized = true;
        }
        if self.mix == 0.0 {
            // Samples written before bypass are no longer readable. No buffer clear is needed.
            self.valid = 0;
            self.tap = 0;
            self.transition = 1.0;
        } else if self.tap == 0 {
            self.tap = self.target_tap;
        } else if self.transition < 1.0 {
            self.transition = (self.transition + self.ramp_step).min(1.0);
        } else if self.tap != self.target_tap {
            self.previous_tap = self.tap;
            self.tap = self.target_tap;
            self.transition = 0.0;
        }
    }

    pub fn echo_out_finished(&self) -> bool {
        self.out.as_ref().is_some_and(EchoOut::finished)
    }

    pub fn restart_tail(&mut self) {
        self.out = None;
        self.until_update = 0;
    }

    fn read(&self, channel: usize, delay: usize) -> f32 {
        if delay > self.valid {
            return 0.0;
        }
        let frame = (self.write + self.capacity - delay) % self.capacity;
        self.buffer[frame * self.channels + channel]
    }

    fn delayed(&self, channel: usize) -> f32 {
        let current = self.read(channel, self.tap);
        if self.transition < 1.0 {
            let previous = self.read(channel, self.previous_tap);
            previous + (current - previous) * self.transition
        } else {
            current
        }
    }

    pub fn sample(&mut self, channel: usize, dry: f32) -> f32 {
        if self.mix == 0.0 {
            return dry * self.dry_gain;
        }
        let mut delayed = self.delayed(channel);
        let mut input = if self.out.is_some() {
            dry * self.dry_gain
        } else {
            dry
        };
        let index = self.write * self.channels + channel;
        if self.ping_pong != 0.0 {
            let opposite = self.delayed(1 - channel);
            delayed += (opposite - delayed) * self.ping_pong;
            // Feed the stereo fold-down into the left delay line. Crossed
            // feedback moves each repeat to the other speaker, even for
            // centered stereo input. Tap reads precede the current frame.
            if channel == 0 {
                input *= 1.0 - self.ping_pong * 0.5;
            } else {
                self.buffer[index - 1] += input * self.ping_pong * 0.5;
                input *= 1.0 - self.ping_pong;
            }
        }
        self.buffer[index] = input + delayed * FEEDBACK;
        if channel + 1 == self.channels {
            self.write = (self.write + 1) % self.capacity;
            self.valid = (self.valid + 1).min(self.capacity - 1);
        }
        dry * self.dry_gain + delayed * self.mix
    }
}

#[cfg(test)]
mod pad_tests {
    use super::*;

    #[test]
    fn original_division_ordinals_and_json_names_are_stable() {
        for (index, (json, division)) in [
            ("\"quarter\"", EchoDivision::Quarter),
            ("\"half\"", EchoDivision::Half),
            ("\"one\"", EchoDivision::One),
            ("\"two\"", EchoDivision::Two),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(division as usize, index);
            assert_eq!(
                serde_json::from_str::<EchoDivision>(json).unwrap(),
                division
            );
            assert_eq!(serde_json::to_string(&division).unwrap(), json);
        }
    }

    #[test]
    fn packed_pad_fields_hold_both_original_and_extended_divisions() {
        let control = EffectControl::default();
        control.set_pads([
            FxPreset::new(EffectKind::Echo, EchoDivision::Quarter, 75),
            FxPreset::new(EffectKind::Trans, EchoDivision::Eight, 41),
            FxPreset::new(EffectKind::Phaser, EchoDivision::Sixteenth, 100),
        ]);
        let frame = control.frame();
        assert_eq!(frame.delay().unwrap().division, EchoDivision::Quarter);
        assert_eq!(
            frame.effect(EffectKind::Trans).unwrap().division,
            EchoDivision::Eight
        );
        assert_eq!(
            frame.effect(EffectKind::Phaser).unwrap().division,
            EchoDivision::Sixteenth
        );
    }

    #[test]
    fn held_pad_effects_compose_with_the_mixer_and_restore_it_on_release() {
        let control = EffectControl::default();
        control.set_kind(EffectKind::PingPong);
        control.set_enabled(true);
        control.set_mix(0.4);
        let echo = FxPreset::new(EffectKind::Echo, EchoDivision::Half, 75);
        let gate = FxPreset::new(EffectKind::Trans, EchoDivision::Quarter, 100);
        control.set_pads([echo, gate]);
        let frame = control.frame();
        assert_eq!(frame.delay().unwrap().kind, EffectKind::Echo);
        assert_eq!(frame.effect(EffectKind::Trans).unwrap().mix(), 1.0);
        assert_eq!(control.kind(), EffectKind::PingPong);
        assert!((control.mix() - 0.4).abs() < f32::EPSILON);

        control.set_pads([gate]);
        let frame = control.frame();
        assert_eq!(frame.delay().unwrap().kind, EffectKind::PingPong);
        assert!(frame.effect(EffectKind::Trans).is_some());
        control.set_pads([]);
        assert!(control.frame().effect(EffectKind::Trans).is_none());
    }
}
