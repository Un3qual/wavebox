use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering},
};

use crate::{TrackPreparation, desktop::beatgrid::bpm_at};

#[derive(Clone, Copy)]
pub(in crate::desktop) enum EchoDivision {
    Quarter,
    Half,
    One,
    Two,
}

impl EchoDivision {
    const ALL: [Self; 4] = [Self::Quarter, Self::Half, Self::One, Self::Two];

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Quarter => "¼",
            Self::Half => "½",
            Self::One => "1",
            Self::Two => "2",
        }
    }

    fn beats(self) -> f64 {
        [0.25, 0.5, 1.0, 2.0][self as usize]
    }
}

#[derive(Clone, Default)]
struct EchoTempo {
    preparation: Option<Arc<TrackPreparation>>,
    fallback_bpm: Option<f64>,
}

impl EchoTempo {
    fn bpm_at(&self, time_us: i64) -> Option<f64> {
        self.preparation
            .as_ref()
            .and_then(|preparation| bpm_at(&preparation.grid, time_us))
            .or(self.fallback_bpm)
    }
}

pub(super) struct EchoControl {
    enabled: AtomicBool,
    division: AtomicU8,
    mix: AtomicU32,
    tempo: Mutex<EchoTempo>,
    tempo_revision: AtomicUsize,
}

impl Default for EchoControl {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            division: AtomicU8::new(EchoDivision::One as u8),
            mix: AtomicU32::new(0.35_f32.to_bits()),
            tempo: Mutex::default(),
            tempo_revision: AtomicUsize::new(0),
        }
    }
}

impl EchoControl {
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

    pub fn set_preparation(&self, preparation: Option<Arc<TrackPreparation>>, bpm: Option<f64>) {
        let mut tempo = self.tempo.lock().unwrap_or_else(|error| error.into_inner());
        *tempo = EchoTempo {
            preparation,
            fallback_bpm: bpm,
        };
        self.tempo_revision.fetch_add(1, Ordering::Release);
    }
}

const FEEDBACK: f32 = 0.35;
const MAX_DELAY_SECONDS: usize = 6;
const MAX_BUFFER_SAMPLES: usize = MAX_DELAY_SECONDS * 192_000 * 2;

pub(super) struct Echo {
    rate: u32,
    channels: usize,
    buffer: Vec<f32>,
    capacity: usize,
    write: usize,
    valid: usize,
    until_update: u8,
    tempo: EchoTempo,
    tempo_revision: usize,
    mix: f32,
    target_mix: f32,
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
            tempo: EchoTempo::default(),
            tempo_revision: 0,
            mix: 0.0,
            target_mix: 0.0,
            previous_tap: 0,
            tap: 0,
            target_tap: 0,
            transition: 1.0,
            ramp_step: (rate as f32 * 0.01).max(1.0).recip(),
            initialized: false,
        }
    }

    fn update(&mut self, control: &EchoControl, phase: f64, speed: f64) {
        let mix = control.mix();
        if !control.enabled() || mix == 0.0 {
            self.target_mix = 0.0;
            return;
        }

        let revision = control.tempo_revision.load(Ordering::Acquire);
        if revision != self.tempo_revision
            && let Ok(tempo) = control.tempo.try_lock()
        {
            self.tempo = tempo.clone();
            self.tempo_revision = revision;
        }
        let rate = f64::from(self.rate);
        let time_us = (phase * 1_000_000.0 / rate).round() as i64;
        let delay = self.tempo.bpm_at(time_us).and_then(|bpm| {
            let frames = (60.0 * rate * control.division().beats() / (bpm * speed)).round();
            (1.0..self.capacity as f64)
                .contains(&frames)
                .then_some(frames as usize)
        });
        if let Some(delay) = delay {
            self.target_tap = delay;
            self.target_mix = mix;
        } else {
            self.target_mix = 0.0;
        }
    }

    pub fn begin_frame(&mut self, control: &EchoControl, phase: f64, speed: f64) {
        if self.until_update == 0 {
            self.update(control, phase, speed);
            self.until_update = 64;
        }
        self.until_update -= 1;
        if self.initialized {
            self.mix += (self.target_mix - self.mix).clamp(-self.ramp_step, self.ramp_step);
        } else {
            self.mix = self.target_mix;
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

    fn read(&self, channel: usize, delay: usize) -> f32 {
        if delay > self.valid {
            return 0.0;
        }
        let frame = (self.write + self.capacity - delay) % self.capacity;
        self.buffer[frame * self.channels + channel]
    }

    pub fn sample(&mut self, channel: usize, dry: f32) -> f32 {
        if self.mix == 0.0 {
            return dry;
        }
        let mut delayed = self.read(channel, self.tap);
        if self.transition < 1.0 {
            let previous = self.read(channel, self.previous_tap);
            delayed = previous + (delayed - previous) * self.transition;
        }
        self.buffer[self.write * self.channels + channel] = dry + delayed * FEEDBACK;
        if channel + 1 == self.channels {
            self.write = (self.write + 1) % self.capacity;
            self.valid = (self.valid + 1).min(self.capacity - 1);
        }
        dry * (1.0 - self.mix) + delayed * self.mix
    }
}
