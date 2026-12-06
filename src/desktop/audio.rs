mod auto_gain;
mod beat_effects;
mod beat_sync;
mod censor;
mod delay;
mod device;
mod echo;
mod eq;
mod filter;
mod fx_units;
mod headphones;
mod input;
mod key_lock;
#[cfg(target_os = "macos")]
mod link_clock;
mod meter;
mod metronome;
mod mix;
pub(super) mod recording;
mod reverb;
pub(super) mod sampler;
#[cfg(target_os = "macos")]
mod timed_output;

use std::{
    error::Error,
    fs::File,
    num::NonZeroU32,
    path::Path,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use rodio::{ChannelCount, Decoder, SampleRate, Source, cpal::BufferSize, mixer::Mixer, nz};

#[cfg(not(target_os = "macos"))]
use rodio::stream::{DeviceSinkBuilder, MixerDeviceSink};

#[cfg(test)]
use crate::fixture::{SAMPLE_RATE, fixture_samples};
use crate::{CensorEffect, CensorRegion, GridAnchor, TrackPreparation};

use super::{performance::Side, waveform::Waveform};

use beat_sync::{BeatFollower, Follower};
pub(super) use beat_sync::{BeatLink, SyncRate};
use censor::CensorFrames;
pub(super) use device::{
    OutputBuffer, OutputDevices, OutputPreferences, OutputRoute, RecordingInput, buffer_label,
    pair_label,
};
use echo::EffectControl;
pub(super) use echo::{EchoDivision, EffectKind, FxPreset};
pub(super) use eq::EqBand;
use eq::{DeckProcessor, DeckTone};
pub(super) use filter::ColorKind;
use fx_units::{EchoTail, RackStream};
pub(super) use fx_units::{RackControl, ReleaseFx, ReleaseId, ReleaseKind, ReleaseMode};
pub(super) use headphones::HeadphoneMix;
use headphones::{DeckCue, DeckOutput, deck_source};
pub(super) use input::{InputDevice, RecordingStream, scan_inputs};
use key_lock::{KeyLock, StretchInput, StretchRead};
#[cfg(target_os = "macos")]
pub(super) use link_clock::LinkStatus;
use meter::Peak;
use metronome::Metronome;
use mix::OutputMix;
#[cfg(test)]
use mix::metered_mixer;

type AudioResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

// Keep Rodio's resampler on the same span for these fixed-format streams.
pub(super) struct FixedSource<I> {
    samples: I,
    channels: ChannelCount,
    rate: SampleRate,
}

impl<I: Iterator<Item = f32>> FixedSource<I> {
    fn new(samples: I, channels: ChannelCount, rate: SampleRate) -> Self {
        Self {
            samples,
            channels,
            rate,
        }
    }
}

impl<I: Iterator<Item = f32>> Iterator for FixedSource<I> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        self.samples.next()
    }
}

impl<I: Iterator<Item = f32>> Source for FixedSource<I> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub(super) const MAX_KEY_SHIFT: i8 = 6;

#[derive(Clone)]
pub(super) struct PreviewAudio {
    samples: Arc<[f32]>,
    attacks: Arc<[usize]>,
    baked_reverse: Arc<[CensorFrames]>,
    channels: rodio::ChannelCount,
    auto_gain: f32,
    first_audible_frame: usize,
    pub frames: usize,
    pub sample_rate: NonZeroU32,
    pub waveform: Arc<Waveform>,
}

impl PreviewAudio {
    #[cfg(test)]
    pub fn fixture(tone_hz: u16) -> Self {
        let samples = fixture_samples(tone_hz)
            .map(|sample| f32::from(sample) / 32_768.0)
            .collect();
        Self::new(samples, nz!(1), NonZeroU32::new(SAMPLE_RATE).unwrap())
    }

    pub fn from_file(path: &Path) -> AudioResult<Self> {
        let decoder = Decoder::try_from(File::open(path)?)?;
        let channels = decoder.channels();
        let sample_rate = decoder.sample_rate();
        let mut samples: Vec<_> = decoder
            .map(|sample| if sample.is_finite() { sample } else { 0.0 })
            .collect();
        let channels_per_frame = usize::from(channels.get());
        samples.truncate(samples.len() / channels_per_frame * channels_per_frame);
        if samples.is_empty() {
            return Err("No audio frames were decoded".into());
        }
        Ok(Self::new(samples, channels, sample_rate))
    }

    fn new(samples: Vec<f32>, channels: rodio::ChannelCount, sample_rate: NonZeroU32) -> Self {
        let channel_count = usize::from(channels.get());
        let frames = samples.len() / channel_count;
        let waveform = Arc::new(Waveform::new(
            &samples,
            channel_count,
            sample_rate.get() as usize,
        ));
        Self {
            attacks: key_lock::attacks(&samples, channel_count, sample_rate.get()),
            auto_gain: auto_gain::estimate(&samples, channel_count, sample_rate.get()),
            first_audible_frame: samples
                .chunks_exact(channel_count)
                .position(|frame| frame.iter().any(|sample| sample.abs() >= 0.001))
                .unwrap_or_default(),
            samples: samples.into(),
            baked_reverse: Arc::default(),
            channels,
            frames,
            sample_rate,
            waveform,
        }
    }

    pub(super) fn first_audible_frame(&self) -> usize {
        self.first_audible_frame
    }

    #[cfg(test)]
    pub fn shares_pcm(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.samples, &other.samples)
    }

    pub(super) fn waveform_input(&self) -> (Arc<[f32]>, usize, u32) {
        (
            self.samples.clone(),
            usize::from(self.channels.get()),
            self.sample_rate.get(),
        )
    }

    pub fn auto_gain(&self) -> f32 {
        self.auto_gain
    }

    pub fn duration_at(&self, frame: usize) -> Duration {
        Duration::from_secs_f64(frame as f64 / f64::from(self.sample_rate.get()))
    }

    pub fn frame_at_us(&self, position: i64) -> usize {
        let frames =
            (position.max(0) as u128 * u128::from(self.sample_rate.get()) + 500_000) / 1_000_000;
        usize::try_from(frames)
            .unwrap_or(self.frames)
            .min(self.frames)
    }

    fn censor_frames(&self, regions: &[CensorRegion]) -> Arc<[CensorFrames]> {
        regions
            .iter()
            .filter_map(|&region| CensorFrames::from_region(self, region))
            .collect()
    }

    fn source(
        &self,
        start: usize,
        looping: Option<LoopFrames>,
        control: Arc<PlaybackControl>,
    ) -> PlaybackSource {
        let end = looping.map_or(self.frames, |range| range.end);
        PlaybackSource {
            samples: self.samples.clone(),
            channels: self.channels,
            rate: self.sample_rate,
            phase: start.min(end) as f64,
            channel: 0,
            started: false,
            linear: true,
            reverse: false,
            slip_phase: control.slip_position(),
            looping: looping.is_some(),
            frames: self.frames,
            end,
            repeat: looping.map(|range| range.start),
            applied_loop: INITIAL_LOOP,
            applied_slice: 0,
            step: 0.0,
            fader: 1.0,
            gain: if control.command.load(Ordering::Relaxed) == 0 {
                1.0
            } else {
                0.0
            },
            fade: None,
            processor: None,
            censor_regions: Arc::default(),
            metronome: Metronome::default(),
            baked_reverse: self.baked_reverse.clone(),
            censor_muted: false,
            fade_step: (self.sample_rate.get() as f32 * 0.004).max(1.0).recip(),
            chase_frames: (f64::from(self.sample_rate.get()) * 0.006).max(1.0),
            control,
            beat_follower: BeatFollower::default(),
            key_lock: KeyLock::new(self.sample_rate.get(), self.attacks.clone()),
            key_read: None,
            double_source: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LoopFrames {
    pub start: usize,
    pub end: usize,
}

impl LoopFrames {
    pub fn new(start: usize, end: usize, frames: usize) -> Option<Self> {
        (start < end && end <= frames).then_some(Self { start, end })
    }

    pub fn from_us(audio: &PreviewAudio, start: i64, end: i64) -> Result<Self, &'static str> {
        if start < 0 || end <= start || end as u128 > audio.duration_at(audio.frames).as_micros() {
            return Err("Set In before Out, within the track");
        }
        Self::new(
            audio.frame_at_us(start),
            audio.frame_at_us(end),
            audio.frames,
        )
        .ok_or("The loop must contain at least one audio frame")
    }

    fn contains(self, frame: usize) -> bool {
        (self.start..self.end).contains(&frame)
    }
}

fn packed_loop(range: Option<LoopFrames>) -> Option<u64> {
    let Some(range) = range else { return Some(0) };
    let start = u32::try_from(range.start).ok()?;
    let end = u32::try_from(range.end).ok()?;
    Some((u64::from(start) << 32) | u64::from(end))
}

// Pack the motion and its target into one atomic so the audio thread sees a
// coherent command even when the pointer updates again before the next buffer.
const COMMAND_MASK: usize = 7;
const RESUME: usize = 3;
const PARK: usize = 4;
const STOP: usize = 5;
const SEEK: usize = 6;
const SLIP_MODE: u8 = 1;
const REVERSE_MODE: u8 = 2;
const NO_SLIP_POSITION: u64 = u64::MAX;
const INITIAL_LOOP: u64 = u64::MAX;
const NO_LOOP_EXIT: usize = usize::MAX;
const LOOP_EXITED: usize = usize::MAX - 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum WaveMotion {
    Scrub = 1,
    Scratch = 2,
}

// Coalesce edits without blocking the audio callback. The next send drops the
// old value on the control thread after the callback swaps it out.
#[derive(Default)]
struct PlaybackInbox<T> {
    ready: AtomicBool,
    pending: Mutex<T>,
}

impl<T> PlaybackInbox<T> {
    fn send(&self, value: T) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *pending = value;
        self.ready.store(true, Ordering::Release);
    }

    fn receive(&self, current: &mut T) -> bool {
        if self.ready.load(Ordering::Acquire)
            && let Ok(mut pending) = self.pending.try_lock()
        {
            std::mem::swap(current, &mut *pending);
            self.ready.store(false, Ordering::Relaxed);
            return true;
        }
        false
    }
}

struct PlaybackControl {
    ended: AtomicBool,
    fader: AtomicU32,
    phase: AtomicU64,
    slip_phase: AtomicU64,
    motion_modes: AtomicU8,
    seek_epoch: AtomicUsize,
    speed: AtomicU32,
    follow_speed: AtomicU32,
    corrected_speed: AtomicU32,
    key_lock: AtomicBool,
    pitch_ratio: AtomicU32,
    sync_inbox: PlaybackInbox<Option<Follower>>,
    censor_inbox: PlaybackInbox<Arc<[CensorFrames]>>,
    metronome_grid: PlaybackInbox<Arc<[GridAnchor]>>,
    metronome_level: AtomicU8,
    command: AtomicUsize,
    loop_bounds: AtomicU64,
    slice_bounds: AtomicU64,
    loop_revision: AtomicUsize,
    loop_exit: AtomicUsize,
}

impl PlaybackControl {
    fn new(frame: usize, speed: f32) -> Self {
        Self {
            ended: AtomicBool::new(false),
            fader: AtomicU32::new(1.0_f32.to_bits()),
            phase: AtomicU64::new((frame as f64).to_bits()),
            slip_phase: AtomicU64::new(NO_SLIP_POSITION),
            motion_modes: AtomicU8::new(0),
            seek_epoch: AtomicUsize::new(0),
            speed: AtomicU32::new(speed.to_bits()),
            follow_speed: AtomicU32::new(0),
            corrected_speed: AtomicU32::new(0),
            key_lock: AtomicBool::new(false),
            pitch_ratio: AtomicU32::new(0),
            sync_inbox: PlaybackInbox::default(),
            censor_inbox: PlaybackInbox::default(),
            metronome_grid: PlaybackInbox::default(),
            metronome_level: AtomicU8::new(0),
            command: AtomicUsize::new(0),
            loop_bounds: AtomicU64::new(INITIAL_LOOP),
            slice_bounds: AtomicU64::new(0),
            loop_revision: AtomicUsize::new(0),
            loop_exit: AtomicUsize::new(NO_LOOP_EXIT),
        }
    }

    fn frame(&self) -> usize {
        self.position() as usize
    }

    fn position(&self) -> f64 {
        let command = self.command.load(Ordering::Relaxed);
        match command & COMMAND_MASK {
            RESUME | PARK | SEEK => (command >> 3) as f64,
            _ => self.phase(),
        }
    }

    fn phase(&self) -> f64 {
        f64::from_bits(self.phase.load(Ordering::Relaxed))
    }

    fn slip_position(&self) -> Option<f64> {
        let position = self.slip_phase.load(Ordering::Relaxed);
        (position != NO_SLIP_POSITION).then(|| f64::from_bits(position))
    }

    fn publish_slip_position(&self, position: Option<f64>) {
        self.slip_phase.store(
            position.map_or(NO_SLIP_POSITION, f64::to_bits),
            Ordering::Relaxed,
        );
    }

    fn set_motion_modes(&self, slip: bool, reverse: bool) {
        self.motion_modes.store(
            (u8::from(slip) * SLIP_MODE) | (u8::from(reverse) * REVERSE_MODE),
            Ordering::Release,
        );
    }

    fn move_to(&self, motion: WaveMotion, frame: usize) {
        self.command
            .store(frame << 3 | motion as usize, Ordering::Relaxed);
    }

    fn resume_at(&self, frame: usize) {
        self.command.store(frame << 3 | RESUME, Ordering::Release);
    }

    fn park_at(&self, frame: usize) {
        self.command.store(frame << 3 | PARK, Ordering::Relaxed);
    }

    fn set_loop(&self, range: Option<LoopFrames>) -> bool {
        // Read both endpoints together. Wider ranges can use the source's initial
        // usize bounds, which also support long decoded files on 64-bit platforms.
        let Some(bounds) = packed_loop(range) else {
            return false;
        };
        self.loop_bounds.store(bounds, Ordering::Release);
        if range.is_some() {
            self.loop_exit.store(NO_LOOP_EXIT, Ordering::Release);
        } else {
            self.cancel_loop_exit();
        }
        true
    }

    fn set_slice(&self, range: Option<LoopFrames>) -> bool {
        let Some(bounds) = packed_loop(range) else {
            return false;
        };
        if range.is_some() {
            // Slicer requires no active ordinary loop. Clear the initial marker
            // or any completed quantized-loop bounds before installing the slice.
            self.loop_bounds.store(0, Ordering::Release);
        }
        self.slice_bounds.swap(bounds, Ordering::AcqRel) != bounds
    }

    fn move_loop(&self, range: Option<LoopFrames>, frame: usize, command: usize) -> bool {
        // Publish the bounds and destination together. The source keeps its
        // previous motion if it reaches a frame while this write is in progress.
        self.loop_revision.fetch_add(1, Ordering::AcqRel);
        let applied = self.set_loop(range);
        if applied {
            self.command.store(frame << 3 | command, Ordering::Release);
        }
        self.loop_revision.fetch_add(1, Ordering::Release);
        applied
    }

    fn cancel_loop_exit(&self) -> bool {
        self.loop_exit
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |frame| {
                (frame < LOOP_EXITED).then_some(NO_LOOP_EXIT)
            })
            .is_ok()
    }

    fn stop(&self) {
        self.command.store(STOP, Ordering::Relaxed);
    }

    fn set_fader(&self, volume: f32) {
        self.fader.store(volume.to_bits(), Ordering::Relaxed);
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    fn parking(&self) -> bool {
        self.command.load(Ordering::Relaxed) & COMMAND_MASK == PARK
    }

    fn finished(&self, frames: usize) -> bool {
        self.command.load(Ordering::Acquire) == 0
            && if self.motion_modes.load(Ordering::Acquire) & REVERSE_MODE != 0 {
                self.phase() < 0.0 && self.slip_position().is_none()
            } else {
                self.phase() >= frames as f64
            }
    }

    fn set_speed(&self, speed: f32) {
        self.speed.store(speed.to_bits(), Ordering::Relaxed);
    }

    fn set_key_lock(&self, enabled: bool) {
        self.key_lock.store(enabled, Ordering::Relaxed);
    }

    fn set_key_shift(&self, semitones: Option<i8>) {
        let ratio = semitones.map_or(0.0, |shift| 2.0_f32.powf(f32::from(shift) / 12.0));
        self.pitch_ratio.store(ratio.to_bits(), Ordering::Relaxed);
    }

    fn speed(&self) -> f64 {
        f64::from(f32::from_bits(self.speed.load(Ordering::Relaxed)))
    }
}

struct PlaybackSource {
    samples: Arc<[f32]>,
    channels: rodio::ChannelCount,
    rate: NonZeroU32,
    phase: f64,
    channel: usize,
    started: bool,
    linear: bool,
    reverse: bool,
    slip_phase: Option<f64>,
    looping: bool,
    frames: usize,
    end: usize,
    repeat: Option<usize>,
    applied_loop: u64,
    applied_slice: u64,
    step: f64,
    fader: f32,
    gain: f32,
    fade: Option<Fade>,
    processor: Option<DeckProcessor>,
    censor_regions: Arc<[CensorFrames]>,
    metronome: Metronome,
    baked_reverse: Arc<[CensorFrames]>,
    censor_muted: bool,
    fade_step: f32,
    chase_frames: f64,
    control: Arc<PlaybackControl>,
    beat_follower: BeatFollower,
    key_lock: KeyLock,
    key_read: Option<StretchRead>,
    double_source: Option<Weak<PlaybackControl>>,
}

struct Fade {
    phase: f64,
    gain: f32,
    remaining: f32,
    key_read: Option<StretchRead>,
    bounds: (usize, Option<usize>),
}

impl PlaybackSource {
    fn sample(&self, phase: f64, end: usize, repeat: Option<usize>) -> f32 {
        let frame = phase as usize;
        if phase < 0.0 || frame >= end {
            return 0.0;
        }
        let first = self.source_sample_at(frame);
        let fraction = phase.fract() as f32;
        if fraction == 0.0 {
            return first;
        }
        let next = if frame + 1 < end {
            frame + 1
        } else {
            repeat.unwrap_or(frame)
        };
        let second = self.source_sample_at(next);
        first + (second - first) * fraction
    }

    fn source_sample_at(&self, frame: usize) -> f32 {
        let frame = match CensorFrames::at(&self.censor_regions, frame) {
            Some(region) if region.effect == CensorEffect::Mute => return 0.0,
            // Reading backwards already reverses the source. Reflecting it again would restore the original words.
            Some(region) if self.step >= 0.0 => region.reversed_frame(frame),
            // Scratch clips already contain reflected PCM, so a backwards pass
            // needs the opposite lookup to keep that part of the clip reversed.
            _ if self.step < 0.0 => CensorFrames::at(&self.baked_reverse, frame)
                .map_or(frame, |region| region.reversed_frame(frame)),
            _ => frame,
        };
        let channels = usize::from(self.channels.get());
        self.samples[frame * channels + self.channel]
    }

    fn stretched_sample(
        &self,
        phase: f64,
        end: usize,
        repeat: Option<usize>,
        read: Option<StretchRead>,
    ) -> f32 {
        let direct = self.sample(phase, end, repeat);
        let Some(read) = read else {
            return direct;
        };
        let current = self.sample(read.current, end, repeat);
        let stretched = if read.overlap < 1.0 {
            let previous = self.sample(read.previous, end, repeat);
            previous + (current - previous) * read.overlap
        } else {
            current
        };
        direct + (stretched - direct) * read.mix
    }

    fn fade_current(&mut self) {
        let key_read = self.key_read.take();
        self.fade = Some(Fade {
            phase: self.phase,
            gain: self.gain,
            remaining: 1.0,
            key_read,
            bounds: if key_read.is_some() && self.looping {
                (self.end, self.repeat)
            } else {
                (self.frames, None)
            },
        });
        self.key_lock.reset();
    }

    fn jump(&mut self, phase: f64) {
        self.fade_current();
        self.relocate(phase);
    }

    fn relocate(&mut self, phase: f64) {
        self.phase = phase;
        self.metronome.reset();
        self.control.seek_epoch.fetch_add(1, Ordering::Relaxed);
    }

    fn apply_loop_change(&mut self, bounds: u64) {
        if bounds == self.applied_loop {
            return;
        }
        if self.key_read.is_some() && self.fade.is_none() {
            self.fade_current();
        }
        self.applied_loop = bounds;
        if bounds == 0 {
            self.repeat = None;
            self.end = self.frames;
            return;
        }
        let start = (bounds >> 32) as usize;
        self.repeat = Some(start);
        self.end = (bounds as u32) as usize;
        if self.linear && (self.phase < start as f64 || self.phase >= self.end as f64) {
            if self.fade.is_some() {
                self.relocate(start as f64);
            } else {
                self.jump(start as f64);
            }
        }
    }

    fn loop_exit_reached(&self, target: usize) -> bool {
        if target == LOOP_EXITED {
            return true;
        }
        if target == NO_LOOP_EXIT {
            return false;
        }
        // If the callback passed the requested beat before seeing the command,
        // use this pass's Loop Out instead of waiting for another full pass.
        let boundary = if self.phase > target as f64 {
            self.end as f64
        } else {
            target as f64
        };
        self.phase + self.step >= boundary
            && self
                .control
                .loop_exit
                .compare_exchange(target, LOOP_EXITED, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
    }

    fn normal_motion(&mut self) {
        let speed = self.control.speed();
        self.step = if self.reverse { -speed } else { speed };
        let target = if speed == 0.0 { 0.0 } else { 1.0 };
        self.gain += (target - self.gain).clamp(-self.fade_step, self.fade_step);
    }

    fn begin_frame(&mut self, command: usize, resume_slip: Option<f64>) -> bool {
        let target = resume_slip.unwrap_or((command >> 3) as f64);
        self.linear = command == 0;
        match command & COMMAND_MASK {
            STOP => return false,
            0 => self.normal_motion(),
            PARK => {
                self.step = 0.0;
                self.gain = (self.gain - self.fade_step).max(0.0);
                if self.gain == 0.0 && self.fade.is_none() {
                    return false;
                }
            }
            RESUME | SEEK => {
                if self.fade.is_none() {
                    if (self.phase - target).abs() >= 1.0 {
                        self.jump(target);
                    } else {
                        self.phase = target;
                    }
                    self.control
                        .phase
                        .store(target.to_bits(), Ordering::Relaxed);
                    let _ = self.control.command.compare_exchange(
                        command,
                        0,
                        Ordering::Release,
                        Ordering::Relaxed,
                    );
                    self.linear = true;
                    self.normal_motion();
                }
            }
            mode => {
                let target = target.min(self.frames.saturating_sub(1) as f64);
                let distance = target - self.phase;
                // An overview drag or rapid scratch can outrun the playhead.
                // Crossfade into a short pass near the newest requested position.
                let max_distance = if mode == WaveMotion::Scrub as usize {
                    self.chase_frames * 18.0
                } else {
                    self.chase_frames * 24.0
                };
                if distance.abs() > max_distance && self.fade.is_none() {
                    self.jump(target - distance.signum() * self.chase_frames * 3.0);
                }
                let distance = target - self.phase;
                self.step = (distance / self.chase_frames).clamp(-8.0, 8.0);
                if distance.abs() >= 0.25 {
                    self.gain = (self.gain + self.fade_step).min(1.0);
                } else {
                    self.phase = target;
                    self.step = 0.0;
                    self.gain = (self.gain - self.fade_step).max(0.0);
                }
            }
        }
        true
    }
    fn apply_controls(&mut self, command: usize, bounds: u64, exit: usize, slice: u64) -> bool {
        let was_slipping = self.slip_phase.is_some();
        let slicing = slice != 0;
        let (bounds, exit) = if slicing {
            (slice, NO_LOOP_EXIT)
        } else {
            (bounds, exit)
        };
        let modes = self.control.motion_modes.load(Ordering::Acquire);
        let slip = slicing || modes & SLIP_MODE != 0;
        let reverse = modes & REVERSE_MODE != 0;
        if self.reverse != reverse {
            if self.key_read.is_some() && self.fade.is_none() {
                self.fade_current();
            }
            self.reverse = reverse;
        }

        let command_type = command & COMMAND_MASK;
        let grabbing = command_type == WaveMotion::Scratch as usize
            || command_type == WaveMotion::Scrub as usize;
        let loop_armed = exit != LOOP_EXITED
            && if bounds == INITIAL_LOOP {
                self.repeat.is_some()
            } else {
                bounds != 0
            };
        if self.applied_slice != 0
            && !slicing
            && !loop_armed
            && command_type != SEEK
            && let Some(position) = self.slip_phase.take()
        {
            self.jump(position);
        }
        if !slip {
            self.slip_phase = None;
        } else if command_type == SEEK {
            // An intentional seek establishes a new timeline, even inside a loop.
            self.slip_phase = (loop_armed || reverse).then_some((command >> 3) as f64);
        } else if self.slip_phase.is_none() && (loop_armed || reverse || grabbing) {
            // Capture before a loop or grab can relocate the audible playhead.
            self.slip_phase = Some(self.phase.max(0.0));
        }
        let resume_slip = self
            .slip_phase
            .filter(|_| command_type == RESUME && !loop_armed && !reverse);
        if !self.begin_frame(command, resume_slip) {
            return false;
        }
        if slicing && slice != self.applied_slice {
            let start = (slice >> 32) as f64;
            if self.fade.is_some() {
                self.relocate(start);
            } else if self.phase != start {
                self.jump(start);
            }
        }
        self.applied_slice = slice;
        self.apply_loop_change(bounds);
        if self.linear && !reverse {
            self.advance_beat_follower(exit, matches!(command_type, RESUME | SEEK));
        }
        self.looping = self.linear
            && self.repeat.is_some()
            && exit != LOOP_EXITED
            && (reverse || !self.loop_exit_reached(exit));
        let releasing_grab = command_type == RESUME && !self.linear;
        if !reverse
            && !self.looping
            && !grabbing
            && !releasing_grab
            && let Some(position) = self.slip_phase.take()
            && position != self.phase
        {
            self.jump(position);
        }
        if reverse && self.linear && self.phase >= self.frames as f64 {
            self.phase = self.frames.saturating_sub(1) as f64;
        }
        if was_slipping && self.slip_phase.is_none() {
            self.control.publish_slip_position(None);
        }
        true
    }

    fn advance_beat_follower(&mut self, exit: usize, resumed: bool) {
        let looping = self
            .repeat
            .filter(|_| exit != LOOP_EXITED)
            .map(|start| LoopFrames {
                start,
                end: self.end,
            });
        if let Some(position) = self.beat_follower.advance(
            &self.control,
            self.phase,
            self.rate.get(),
            self.frames,
            looping,
            resumed,
        ) {
            if self.fade.is_some() || !self.started {
                self.key_lock.reset();
                self.phase = position;
            } else {
                self.jump(position);
            }
        }
        if let Some(speed) = self.beat_follower.speed() {
            self.step = speed;
        }
    }
}

impl Iterator for PlaybackSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        // Latch the command at the start of each interleaved frame.
        if self.channel == 0 {
            self.fader = f32::from_bits(self.control.fader.load(Ordering::Relaxed));
            // Match the source once, when this deck first enters the mixer.
            if let Some(source) = self
                .double_source
                .take()
                .and_then(|source| source.upgrade())
            {
                let command = source.command.load(Ordering::Acquire) & COMMAND_MASK;
                let phase = source.position();
                if !matches!(command, PARK | STOP)
                    && (self.repeat.unwrap_or(0) as f64..self.end as f64).contains(&phase)
                {
                    self.phase = phase;
                }
            }
            let revision = self.control.loop_revision.load(Ordering::Acquire);
            let command = self.control.command.load(Ordering::Acquire);
            // A replacement publishes its range before resetting the exit.
            let exit = self.control.loop_exit.load(Ordering::Acquire);
            let bounds = self.control.loop_bounds.load(Ordering::Acquire);
            let slice = self.control.slice_bounds.load(Ordering::Acquire);
            let controls_ready = revision.is_multiple_of(2)
                && revision == self.control.loop_revision.load(Ordering::Acquire);
            if controls_ready && !self.apply_controls(command, bounds, exit, slice) {
                return None;
            }
            let echo_tail = if let Some(processor) = &mut self.processor {
                processor.begin_frame();
                let speed = if self.linear {
                    self.step.abs()
                } else {
                    self.control.speed()
                };
                processor.effects_frame(self.phase, speed)
            } else {
                EchoTail::Inactive
            };
            if self.linear {
                if self.reverse {
                    // A slipped reverse remains silent at the beginning until release.
                    if self.phase < 0.0
                        && self.slip_phase.is_none()
                        && (echo_tail == EchoTail::Finished
                            || (controls_ready && echo_tail == EchoTail::Inactive))
                    {
                        return None;
                    }
                } else if self.phase >= self.frames as f64 && echo_tail == EchoTail::Finished {
                    return None;
                }
            }
        }
        self.started = true;
        let (end, repeat) = if self.looping {
            (self.end, self.repeat)
        } else {
            (self.frames, None)
        };
        if self.channel == 0 {
            self.control.censor_inbox.receive(&mut self.censor_regions);
            let effect = CensorFrames::at(&self.censor_regions, self.phase as usize)
                .filter(|_| self.phase >= 0.0)
                .map(|region| region.effect);
            self.censor_muted = effect == Some(CensorEffect::Mute);
            let shift = f64::from(f32::from_bits(
                self.control.pitch_ratio.load(Ordering::Relaxed),
            ));
            // Zero ratio leaves pitch to Key Lock or varispeed. A zero-semitone
            // match uses ratio one to hold the original pitch as tempo changes.
            let pitch_control = self.step != 0.0
                && (shift != 0.0
                    || (!self.reverse && self.control.key_lock.load(Ordering::Relaxed)));
            let pitch = if shift == 0.0 { 1.0 } else { shift };
            self.key_read = self.key_lock.advance(
                self.linear && pitch_control,
                StretchInput {
                    samples: &self.samples,
                    channels: usize::from(self.channels.get()),
                    position: self.phase,
                    speed: self.step,
                    pitch: if self.reverse { -pitch } else { pitch },
                    bounds: repeat.unwrap_or(0)..end,
                },
            );
            if effect == Some(CensorEffect::SlipReverse) {
                self.key_read = None;
            }
        }
        let mut sample = 0.0;
        if !self.censor_muted {
            sample = self.stretched_sample(self.phase, end, repeat, self.key_read) * self.gain;
            if let Some(fade) = &self.fade {
                let from =
                    self.stretched_sample(fade.phase, fade.bounds.0, fade.bounds.1, fade.key_read)
                        * fade.gain;
                sample += (from - sample) * fade.remaining;
            }
        }
        if let Some(processor) = &mut self.processor {
            sample = processor.sample(self.channel, sample, self.censor_muted);
        }
        if self.channel == 0 {
            if self
                .control
                .metronome_grid
                .receive(&mut self.metronome.grid)
            {
                self.metronome.reset();
            }
            let level = self.control.metronome_level.load(Ordering::Acquire);
            self.metronome.advance(
                self.phase,
                self.step,
                self.rate.get(),
                if self.linear { level } else { 0 },
            );
        }
        sample += self.metronome.sample;
        self.channel += 1;
        if self.channel == usize::from(self.channels.get()) {
            self.channel = 0;
            let next = self.phase + self.step;
            self.phase = if let Some(start) = repeat {
                if next < start as f64 || next >= end as f64 {
                    start as f64 + (next - start as f64).rem_euclid((end - start) as f64)
                } else {
                    next
                }
            } else {
                next.clamp(
                    if self.linear && self.reverse {
                        -1.0
                    } else {
                        0.0
                    },
                    end as f64,
                )
            };
            if let Some(position) = &mut self.slip_phase {
                let speed = self
                    .beat_follower
                    .speed()
                    .filter(|_| !self.reverse)
                    .unwrap_or_else(|| self.control.speed());
                *position = (*position + speed).min(self.frames as f64);
                self.control.publish_slip_position(Some(*position));
            }
            self.control
                .phase
                .store(self.phase.to_bits(), Ordering::Relaxed);
            if let Some(fade) = &mut self.fade {
                fade.remaining -= self.fade_step;
                if fade.remaining <= 0.0 {
                    self.fade = None;
                }
            }
        }
        Some(sample * self.fader)
    }
}

impl Drop for PlaybackSource {
    fn drop(&mut self) {
        self.control.ended.store(true, Ordering::Relaxed);
    }
}

pub(super) fn frame_at(fraction: f32, frames: usize) -> usize {
    (fraction.clamp(0.0, 1.0) * frames as f32).round() as usize
}

pub(super) struct ActiveOutput {
    pub name: String,
    pub buffer: BufferSize,
    pub using_default_fallback: bool,
    pub route: OutputRoute,
}

struct OutputStream {
    #[cfg(target_os = "macos")]
    _sink: timed_output::OutputSink,
    #[cfg(not(target_os = "macos"))]
    _sink: MixerDeviceSink,
    mix: MixOutput,
    description: ActiveOutput,
}

enum MixOutput {
    Internal {
        master: Mixer,
        decks: Option<DeckOutput>,
        sampler: Mixer,
        recording: Option<(u32, mpsc::SyncSender<recording::Capture>)>,
    },
    External(Vec<Mixer>),
}

#[derive(Default)]
pub(super) struct AudioOutput {
    #[cfg(test)]
    test_mix: Option<MixOutput>,
    stream: Option<OutputStream>,
    preferences: OutputPreferences,
    headphones: Arc<HeadphoneMix>,
    master_fx: Arc<EffectControl>,
    sampler_fx: Arc<EffectControl>,
    #[cfg(target_os = "macos")]
    link_clock: Arc<link_clock::LinkClock>,
    peak: Arc<Peak>,
    errors: Option<mpsc::Receiver<String>>,
}

impl AudioOutput {
    #[cfg(test)]
    pub(super) fn with_test_mixer(mixer: Mixer) -> Self {
        Self {
            test_mix: Some(MixOutput::Internal {
                sampler: mixer.clone(),
                master: mixer,
                decks: None,
                recording: None,
            }),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn with_test_recording(
        channels: rodio::ChannelCount,
        rate: rodio::SampleRate,
    ) -> (Self, impl Iterator<Item = f32>) {
        let mut output = Self::default();
        let (mix, source) = output.create_mix(channels, rate).unwrap();
        output.test_mix = Some(mix);
        (output, source)
    }

    #[cfg(test)]
    pub(super) fn with_test_external(
        route: OutputRoute,
        channels: rodio::ChannelCount,
        rate: rodio::SampleRate,
    ) -> AudioResult<(Self, impl Iterator<Item = f32>)> {
        let mut output = Self {
            preferences: OutputPreferences {
                route,
                ..OutputPreferences::default()
            },
            ..Self::default()
        };
        let (mix, source) = output.create_mix(channels, rate)?;
        output.test_mix = Some(mix);
        Ok((output, source))
    }

    fn mix_output(&mut self) -> AudioResult<&MixOutput> {
        #[cfg(test)]
        if self.test_mix.is_some() {
            return self
                .test_mix
                .as_ref()
                .ok_or_else(|| "Test audio output unavailable".into());
        }
        if self.stream.is_none() {
            self.open_stream()?;
        }
        self.stream
            .as_ref()
            .map(|stream| &stream.mix)
            .ok_or_else(|| "Audio output unavailable".into())
    }

    fn sampler_mixer(&mut self) -> AudioResult<&Mixer> {
        const NO_MASTER: &str = "The sampler requires a Wavebox master output";
        if self.route().is_external() {
            return Err(NO_MASTER.into());
        }
        match self.mix_output()? {
            MixOutput::Internal { sampler, .. } => Ok(sampler),
            MixOutput::External(_) => Err(NO_MASTER.into()),
        }
    }

    pub fn master_fx(&self) -> &RackControl {
        &self.master_fx.rack
    }

    pub fn sampler_fx(&self) -> &RackControl {
        &self.sampler_fx.rack
    }

    pub fn set_bus_fx_tempo(&self, bpm: f64) {
        for bus in [&self.master_fx, &self.sampler_fx] {
            bus.set_preparation(None, Some(bpm));
        }
    }

    fn transport_output(
        &mut self,
        side: Side,
        cue: Option<&Arc<DeckCue>>,
    ) -> AudioResult<TransportOutput<'_>> {
        match self.mix_output()? {
            MixOutput::Internal { master, decks, .. } => Ok(match decks.as_ref().zip(cue) {
                Some((decks, cue)) => TransportOutput::Headphones(decks, cue.clone()),
                None => TransportOutput::Master(master),
            }),
            MixOutput::External(mixers) => {
                let mixer = mixers
                    .get(side as usize)
                    .ok_or("Select four-deck external mixer routing to use decks C and D")?;
                Ok(TransportOutput::External(mixer))
            }
        }
    }

    pub fn with_preferences(preferences: OutputPreferences) -> Self {
        Self {
            preferences,
            ..Self::default()
        }
    }

    pub fn with_headphone_controls(mut self, controls: Arc<HeadphoneMix>) -> Self {
        self.headphones = controls;
        self
    }

    pub fn prepare(&self, preferences: OutputPreferences) -> AudioResult<Self> {
        let mut output =
            Self::with_preferences(preferences).with_headphone_controls(self.headphones.clone());
        output.master_fx = self.master_fx.clone();
        output.sampler_fx = self.sampler_fx.clone();
        #[cfg(target_os = "macos")]
        {
            output.link_clock = self.link_clock.clone();
        }
        if output.route().is_external()
            && let Some(input) = &output.preferences.recording_input
        {
            input::prepare(input)?;
        }
        output.open_stream()?;
        output.cancel_bus_releases();
        Ok(output)
    }

    pub fn preferences(&self) -> &OutputPreferences {
        &self.preferences
    }

    pub fn active_output(&self) -> Option<&ActiveOutput> {
        self.stream.as_ref().map(|stream| &stream.description)
    }

    pub fn route(&self) -> OutputRoute {
        self.preferences.route
    }

    pub fn headphone_controls_visible(&self) -> bool {
        self.route() == OutputRoute::Headphones
    }

    pub fn recording_unavailable_reason(&self) -> Option<&'static str> {
        (self.route().is_external() && self.preferences.recording_input.is_none())
            .then_some("Choose a mixer return input in Audio Settings to record.")
    }

    #[cfg(target_os = "macos")]
    pub fn link_status(&self) -> Option<LinkStatus> {
        self.link_clock.status()
    }

    #[cfg(target_os = "macos")]
    pub fn enable_link(&mut self, enabled: bool) -> AudioResult<()> {
        if enabled {
            // A running callback is required before a deck can follow Link.
            self.mix_output()?;
        }
        self.link_clock.enable(enabled);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub fn publish_link_tempo(&self, bpm: f64) {
        self.link_clock.set_tempo(bpm);
    }

    fn open_stream(&mut self) -> AudioResult<()> {
        let route = self.preferences.route;
        let (device, using_default_fallback) =
            self.preferences
                .resolve_device()
                .ok_or(if route.is_external() {
                    "Select or reconnect the external mixer output device in Audio Settings"
                } else {
                    "No system audio output available"
                })?;
        if route == OutputRoute::Headphones && using_default_fallback {
            return Err(
                "Reconnect the selected headphone device or disable headphones in Audio Settings"
                    .into(),
            );
        }
        let name = device::device_name(&device);
        let (sender, errors) = mpsc::sync_channel(1);
        let buffer = self.preferences.buffer.setting();
        #[cfg(target_os = "macos")]
        let sink = timed_output::OutputSink::open(
            &device,
            route.minimum_channels().unwrap_or(1),
            buffer,
            &self.link_clock,
            &sender,
        )?;
        #[cfg(not(target_os = "macos"))]
        let mut sink = if let Some(channels) = route.minimum_channels() {
            device::open_multichannel_stream(device, buffer, sender, channels)?
        } else {
            DeviceSinkBuilder::from_device(device)?
                .with_error_callback(move |error| {
                    let _ = sender.try_send(error.to_string());
                })
                .with_buffer_size(buffer)
                .open_sink_or_fallback()?
        };
        #[cfg(not(target_os = "macos"))]
        sink.log_on_drop(false);
        #[cfg(target_os = "macos")]
        let (channels, rate, buffer, output) = (sink.channels, sink.rate, sink.buffer, &sink.mixer);
        #[cfg(not(target_os = "macos"))]
        let (channels, rate, buffer, output) = (
            sink.config().channel_count(),
            sink.config().sample_rate(),
            *sink.config().buffer_size(),
            sink.mixer(),
        );
        let description = ActiveOutput {
            name,
            buffer,
            using_default_fallback,
            route,
        };
        let (mix, source) = self.create_mix(channels, rate)?;
        output.add(source);
        self.stream = Some(OutputStream {
            _sink: sink,
            mix,
            description,
        });
        self.errors = Some(errors);
        Ok(())
    }

    fn create_mix(
        &self,
        channels: rodio::ChannelCount,
        rate: rodio::SampleRate,
    ) -> AudioResult<(MixOutput, FixedSource<OutputMix>)> {
        let route = self.route();
        if let Some(deck_count) = route.external_decks() {
            return OutputMix::external(deck_count, channels, rate);
        }
        let headphones = (route == OutputRoute::Headphones).then(|| self.headphones.clone());
        let (master, decks, source, port) = OutputMix::internal(
            channels,
            rate,
            self.peak.clone(),
            Some(self.master_fx.clone()),
            headphones,
        )?;
        let (sampler, samples) = rodio::mixer::mixer(nz!(2), rate);
        master.add(RackStream::source(samples, self.sampler_fx.clone()));
        let recording = Some((rate.get(), port));
        Ok((
            MixOutput::Internal {
                master,
                decks,
                sampler,
                recording,
            },
            source,
        ))
    }

    pub fn take_master_peak(&self) -> f32 {
        self.peak.take()
    }

    pub fn recording_source(&mut self) -> AudioResult<RecordingSource> {
        if let Some(reason) = self.recording_unavailable_reason() {
            return Err(reason.into());
        }
        if self.route().is_external() {
            let input = self
                .preferences
                .recording_input
                .as_ref()
                .ok_or("Choose a mixer return input")?;
            let input = input::prepare(input)?;
            // Start output before capture. Some CoreAudio devices can hang if
            // the app creates a new output unit while its input is rendering.
            self.mix_output()?;
            return Ok(RecordingSource::External(input));
        }
        match self.mix_output()? {
            MixOutput::Internal {
                recording: Some((rate, port)),
                ..
            } => Ok(RecordingSource::Master {
                rate: *rate,
                port: port.clone(),
            }),
            _ => Err("Audio output unavailable".into()),
        }
    }

    pub fn take_error(&mut self) -> Option<String> {
        let error = self.errors.as_ref()?.try_recv().ok()?;
        self.errors = None;
        self.stream = None;
        self.cancel_bus_releases();
        #[cfg(target_os = "macos")]
        self.link_clock.enable(false);
        self.peak = Arc::default();
        Some(error)
    }

    fn cancel_bus_releases(&self) {
        self.master_fx().cancel_release();
        self.sampler_fx().cancel_release();
    }
}

pub(super) enum RecordingSource {
    Master {
        rate: u32,
        port: mpsc::SyncSender<recording::Capture>,
    },
    External(input::PreparedInput),
}

impl RecordingSource {
    pub fn rate(&self) -> u32 {
        match self {
            Self::Master { rate, .. } => *rate,
            Self::External(input) => input.rate(),
        }
    }

    pub fn start(self, capture: recording::Capture) -> AudioResult<Option<RecordingStream>> {
        match self {
            Self::Master { port, .. } => {
                port.try_send(capture)
                    .map_err(|_| "The audio output is busy or disconnected")?;
                Ok(None)
            }
            Self::External(input) => input.start(capture).map(Some),
        }
    }
}

enum TransportOutput<'a> {
    Master(&'a Mixer),
    Headphones(&'a DeckOutput, Arc<DeckCue>),
    External(&'a Mixer),
}

impl<'a> From<&'a Mixer> for TransportOutput<'a> {
    fn from(mixer: &'a Mixer) -> Self {
        Self::Master(mixer)
    }
}

struct WaveDrag {
    frame: usize,
    resume: bool,
    dirty: bool,
}

pub(super) struct DoublePlayback {
    phase: f64,
    leader: Option<Weak<PlaybackControl>>,
    pub speed: f32,
    key_lock: bool,
    key_shift: Option<i8>,
    reverse: bool,
    loop_frames: Option<LoopFrames>,
}

struct DeckPlayback(Arc<PlaybackControl>);

impl Drop for DeckPlayback {
    fn drop(&mut self) {
        self.0.stop();
    }
}

pub(super) struct Transport {
    playback: Option<DeckPlayback>,
    anchor: usize,
    loop_frames: Option<LoopFrames>,
    last_loop: Option<LoopFrames>,
    volume: f32,
    speed: f32,
    beat_link: Option<BeatLink>,
    key_lock: bool,
    key_shift: Option<i8>,
    slip: bool,
    reverse: bool,
    paused_slip: Option<f64>,
    wave: Option<WaveDrag>,
    tone: Option<Arc<DeckTone>>,
    cue: Option<Arc<DeckCue>>,
    uses_master_fader: bool,
    side: Side,
    censor_regions: Arc<[CensorFrames]>,
    metronome_grid: Arc<[GridAnchor]>,
    metronome_level: u8,
    peak: Arc<Peak>,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            playback: None,
            anchor: 0,
            loop_frames: None,
            last_loop: None,
            volume: 1.0,
            speed: 1.0,
            beat_link: None,
            key_lock: false,
            key_shift: None,
            slip: false,
            reverse: false,
            paused_slip: None,
            wave: None,
            tone: None,
            cue: None,
            uses_master_fader: true,
            side: Side::A,
            censor_regions: Arc::default(),
            metronome_grid: Arc::default(),
            metronome_level: 0,
            peak: Arc::default(),
        }
    }
}

impl Transport {
    pub fn rack_control(&self) -> Option<&RackControl> {
        self.tone.as_ref().map(|tone| &tone.effects.rack)
    }

    pub fn for_performance(side: Side) -> Self {
        Self {
            side,
            tone: Some(Arc::new(DeckTone::default())),
            cue: Some(Arc::default()),
            ..Self::default()
        }
    }

    pub(super) fn for_library_audition() -> Self {
        let cue = Arc::new(DeckCue::default());
        cue.set_selected(true);
        Self {
            cue: Some(cue),
            volume: 0.0,
            ..Self::default()
        }
    }

    pub fn cue_selected(&self) -> bool {
        self.cue.as_ref().is_some_and(|cue| cue.selected())
    }

    pub fn toggle_cue(&self) {
        if let Some(cue) = &self.cue {
            cue.set_selected(!cue.selected());
        }
    }

    pub fn set_eq(&self, band: EqBand, db: f32) {
        if let Some(tone) = &self.tone {
            tone.set(band, db);
        }
    }

    pub fn set_auto_gain(&self, gain: f32) {
        if let Some(tone) = &self.tone {
            tone.set_auto_gain(gain);
        }
    }

    pub fn eq(&self, band: EqBand) -> f32 {
        self.tone.as_ref().map_or(0.0, |tone| tone.get(band))
    }

    pub fn set_filter(&self, position: f32) {
        if let Some(tone) = &self.tone {
            tone.set_filter(position);
        }
    }

    pub fn filter(&self) -> f32 {
        self.tone.as_ref().map_or(0.0, |tone| tone.filter())
    }

    pub fn set_color_kind(&self, kind: ColorKind) {
        if let Some(tone) = &self.tone {
            tone.set_color_kind(kind);
        }
    }

    pub fn color_kind(&self) -> ColorKind {
        self.tone
            .as_ref()
            .map_or(ColorKind::default(), |tone| tone.color_kind())
    }

    pub fn effect_kind(&self) -> EffectKind {
        self.tone
            .as_ref()
            .map_or(EffectKind::default(), |tone| tone.effects.kind())
    }

    pub fn set_effect_kind(&self, kind: EffectKind) {
        if let Some(tone) = &self.tone {
            tone.effects.set_kind(kind);
        }
    }

    pub fn toggle_echo_out(&self) {
        if !self.is_playing() {
            return;
        }
        if let Some(rack) = self.rack_control() {
            if let Some(release) = rack
                .release()
                .filter(|release| release.mode == ReleaseMode::Toggle)
            {
                rack.end_release(release.id);
            } else {
                rack.start_release(ReleaseFx::ECHO_OUT, ReleaseMode::Toggle);
            }
        }
    }

    fn cancel_release_fx(&self) {
        if let Some(rack) = self.rack_control() {
            rack.cancel_release();
        }
    }

    pub fn echo_out_active(&self) -> bool {
        self.rack_control()
            .and_then(RackControl::release)
            .is_some_and(|release| release.mode == ReleaseMode::Toggle)
    }

    pub fn set_censor_regions(&mut self, audio: &PreviewAudio, regions: &[CensorRegion]) {
        self.censor_regions = audio.censor_frames(regions);
        if let Some(DeckPlayback(control)) = &self.playback {
            control.censor_inbox.send(self.censor_regions.clone());
        }
    }

    pub fn metronome_level(&self) -> u8 {
        self.metronome_level
    }

    pub fn set_metronome(&mut self, level: u8, grid: &[GridAnchor]) {
        self.metronome_level = level;
        self.metronome_grid = if level == 0 {
            Arc::default()
        } else {
            Arc::from(grid)
        };
        if let Some(DeckPlayback(control)) = &self.playback {
            control.metronome_grid.send(self.metronome_grid.clone());
            control.metronome_level.store(level, Ordering::Release);
        }
    }

    pub fn set_echo_preparation(
        &self,
        preparation: Option<Arc<TrackPreparation>>,
        fallback_bpm: Option<f64>,
    ) {
        if let Some(tone) = &self.tone {
            tone.effects.set_preparation(preparation, fallback_bpm);
        }
    }

    pub fn set_effect_enabled(&self, enabled: bool) {
        if let Some(tone) = &self.tone {
            tone.effects.set_enabled(enabled);
        }
    }

    pub fn set_pad_fx(&self, presets: impl IntoIterator<Item = FxPreset>) {
        if let Some(tone) = &self.tone {
            tone.effects.set_pads(presets);
        }
    }

    pub fn effect_enabled(&self) -> bool {
        self.tone
            .as_ref()
            .is_some_and(|tone| tone.effects.enabled())
    }

    pub fn set_echo_division(&self, division: EchoDivision) {
        if let Some(tone) = &self.tone {
            tone.effects.set_division(division);
        }
    }

    pub fn echo_division(&self) -> EchoDivision {
        self.tone
            .as_ref()
            .map_or(EchoDivision::One, |tone| tone.effects.division())
    }

    pub fn set_effect_mix(&self, mix: f32) {
        if let Some(tone) = &self.tone {
            tone.effects.set_mix(mix);
        }
    }

    pub fn effect_mix(&self) -> f32 {
        self.tone.as_ref().map_or(0.0, |tone| tone.effects.mix())
    }

    pub fn take_peak(&self) -> f32 {
        self.peak.take()
    }

    pub fn reset_peak(&mut self) {
        if self.tone.is_some() {
            self.peak = Arc::default();
        }
    }

    pub fn is_playing(&self) -> bool {
        if let Some(wave) = &self.wave {
            return wave.resume;
        }
        self.playback
            .as_ref()
            .is_some_and(|DeckPlayback(control)| !control.ended() && !control.parking())
    }

    pub fn frame(&self) -> usize {
        if let Some(wave) = &self.wave {
            return wave.frame;
        }
        self.playback
            .as_ref()
            .map_or(self.anchor, |DeckPlayback(control)| control.frame())
    }

    pub fn can_double(&self) -> bool {
        self.wave.is_none()
    }

    pub fn double_snapshot(&self, frames: usize) -> DoublePlayback {
        let phase = self
            .playback
            .as_ref()
            .map_or(self.anchor as f64, |DeckPlayback(control)| {
                control.position()
            });
        let leader = self
            .playback
            .as_ref()
            .filter(|_| self.is_playing() && (0.0..frames as f64).contains(&phase))
            .map(|DeckPlayback(control)| control);
        let corrected_speed = leader
            .filter(|_| self.is_synced())
            .map(|control| f32::from_bits(control.corrected_speed.load(Ordering::Relaxed)))
            .filter(|speed| *speed > 0.0);
        DoublePlayback {
            phase,
            leader: leader.map(Arc::downgrade),
            speed: corrected_speed.unwrap_or(self.speed),
            key_lock: self.key_lock,
            key_shift: self.key_shift,
            reverse: self.reverse,
            loop_frames: self.loop_frames(),
        }
    }

    pub fn load_double(
        &mut self,
        playback: DoublePlayback,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        self.stop_at(playback.phase as usize);
        self.remember_loop(playback.loop_frames);
        self.set_reverse(playback.reverse);
        self.set_key_lock(playback.key_lock);
        self.set_key_shift(playback.key_shift);
        self.set_beat_sync(None, playback.speed);
        if let Some(leader) = playback.leader {
            let destination = output.transport_output(self.side, self.cue.as_ref())?;
            let control = Arc::new(PlaybackControl::new(self.anchor, self.speed));
            control
                .phase
                .store(playback.phase.to_bits(), Ordering::Relaxed);
            self.start_source_with_control(destination, audio, control, Some(leader));
        }
        Ok(())
    }

    pub fn can_slice(&self) -> bool {
        self.is_playing()
            && !self.reverse
            && !self.is_synced()
            && self.wave.is_none()
            && self.loop_frames().is_none()
    }

    pub fn start_slice(&mut self, range: LoopFrames) -> bool {
        self.can_slice()
            && self
                .playback
                .as_ref()
                .is_some_and(|DeckPlayback(control)| control.set_slice(Some(range)))
    }

    pub fn stop_slice(&mut self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|DeckPlayback(control)| control.set_slice(None))
    }

    pub fn is_slicing(&self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|DeckPlayback(control)| control.slice_bounds.load(Ordering::Acquire) != 0)
    }

    pub fn slicer_frame(&self) -> usize {
        self.playback
            .as_ref()
            .and_then(|DeckPlayback(control)| control.slip_position())
            .map_or_else(|| self.frame(), |position| position as usize)
    }

    pub fn begin_wave(
        &mut self,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
        motion: WaveMotion,
        frame: usize,
    ) -> AudioResult<()> {
        let mixer = if self.is_playing() {
            None
        } else {
            Some(output.transport_output(self.side, self.cue.as_ref())?)
        };
        self.begin_wave_on(audio, motion, frame, mixer);
        Ok(())
    }

    fn begin_wave_on(
        &mut self,
        audio: &PreviewAudio,
        motion: WaveMotion,
        frame: usize,
        paused_output: Option<TransportOutput<'_>>,
    ) {
        self.stop_slice();
        self.cancel_loop_exit();
        self.loop_frames = self.loop_frames();
        let resume = paused_output.is_none();
        if let Some(output) = paused_output {
            self.stop_at(self.frame());
            let control = Arc::new(PlaybackControl::new(self.anchor, self.speed));
            control.move_to(motion, frame);
            self.start_source_with_control(output, audio, control, None);
        }
        self.wave = Some(WaveDrag {
            frame,
            resume,
            dirty: false,
        });
        self.move_wave(motion, frame);
    }

    pub fn move_wave(&mut self, motion: WaveMotion, frame: usize) {
        if let (Some(wave), Some(DeckPlayback(control))) = (&mut self.wave, &self.playback) {
            wave.dirty |= wave.frame != frame;
            wave.frame = frame;
            if self.loop_frames.is_some_and(|range| !range.contains(frame)) {
                self.loop_frames = None;
                control.set_loop(None);
            }
            control.move_to(motion, frame);
        }
    }

    pub fn finish_wave(&mut self) {
        if let (Some(wave), Some(DeckPlayback(control))) = (self.wave.take(), &self.playback) {
            if wave.resume {
                control.resume_at(wave.frame);
            } else {
                self.anchor = wave.frame;
                control.park_at(wave.frame);
            }
        }
    }

    pub fn toggle(&mut self, audio: &PreviewAudio, output: &mut AudioOutput) -> AudioResult<()> {
        if self.is_playing() {
            self.park();
            return Ok(());
        }
        if self.frame() == audio.frames
            || (self.reverse && self.frame() == 0 && self.paused_slip.is_none())
        {
            let frame = if self.reverse {
                self.loop_frames()
                    .map_or(audio.frames, |range| range.end)
                    .saturating_sub(1)
            } else {
                0
            };
            self.stop_at(frame);
        }
        self.play(audio, output)
    }

    pub fn seek_frame(
        &mut self,
        frame: usize,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        self.stop_slice();
        let frame = frame.min(audio.frames);
        let range = self.loop_frames().filter(|range| range.contains(frame));
        if self.is_playing() && frame < audio.frames {
            return self.play_from(Some(frame), range, SEEK, audio, output);
        }
        self.stop_at(frame);
        self.loop_frames = range;
        Ok(())
    }

    pub fn beat_jump(
        &mut self,
        frame: usize,
        range: Option<LoopFrames>,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        self.relocate_preserving_play_state(frame, range, SEEK, audio, output)
    }

    pub fn engage_loop_from_start(
        &mut self,
        range: LoopFrames,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        self.relocate_preserving_play_state(range.start, Some(range), RESUME, audio, output)
    }

    fn relocate_preserving_play_state(
        &mut self,
        frame: usize,
        range: Option<LoopFrames>,
        command: usize,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        if self.is_playing() {
            self.play_from(Some(frame), range, command, audio, output)
        } else {
            self.stop_at(frame);
            self.remember_loop(range);
            Ok(())
        }
    }

    pub fn launch(
        &mut self,
        frame: usize,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        if frame >= audio.frames {
            return Err("Cue is outside the track".into());
        }
        self.cancel_release_fx();
        self.play_from(Some(frame), None, SEEK, audio, output)
    }

    pub fn audition(
        &mut self,
        range: LoopFrames,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        self.cancel_release_fx();
        self.play_from(Some(range.start), Some(range), RESUME, audio, output)
    }

    pub fn engage_loop(
        &mut self,
        range: LoopFrames,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        let start = (!range.contains(self.frame())).then_some(range.start);
        self.play_from(start, Some(range), RESUME, audio, output)
    }

    pub fn can_reloop(&self) -> bool {
        self.last_loop.is_some() && self.loop_frames().is_none()
    }

    pub fn reloop(&mut self, audio: &PreviewAudio, output: &mut AudioOutput) -> AudioResult<()> {
        if let Some(range) = self.last_loop.filter(|_| self.can_reloop()) {
            self.engage_loop_from_start(range, audio, output)?;
        }
        Ok(())
    }

    fn remember_loop(&mut self, range: Option<LoopFrames>) {
        self.loop_frames = range;
        if range.is_some() {
            self.last_loop = range;
        }
    }

    pub fn exit_loop(&mut self) {
        if self.loop_frames.take().is_some()
            && let Some(DeckPlayback(control)) = &self.playback
        {
            control.set_loop(None);
        }
        self.release_paused_slip();
    }

    pub fn queue_loop_exit(&self, frame: usize) -> bool {
        if !self.reverse
            && self.is_playing()
            && let Some(range) = self.loop_frames()
            && (range.start..=range.end).contains(&frame)
            && let Some(DeckPlayback(control)) = &self.playback
        {
            return control
                .loop_exit
                .compare_exchange(NO_LOOP_EXIT, frame, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok();
        }
        false
    }

    pub fn loop_exit_pending(&self) -> bool {
        self.playback.as_ref().is_some_and(|DeckPlayback(control)| {
            control.loop_exit.load(Ordering::Acquire) < LOOP_EXITED
        })
    }

    pub fn cancel_loop_exit(&self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|DeckPlayback(control)| control.cancel_loop_exit())
    }

    fn play_from(
        &mut self,
        frame: Option<usize>,
        range: Option<LoopFrames>,
        command: usize,
        audio: &PreviewAudio,
        output: &mut AudioOutput,
    ) -> AudioResult<()> {
        self.stop_slice();
        if self.is_playing()
            && let Some(DeckPlayback(control)) = &self.playback
            && match frame {
                Some(frame) => control.move_loop(range, frame, command),
                None => control.set_loop(range),
            }
        {
            self.wave = None;
            self.remember_loop(range);
            return Ok(());
        }
        let destination = output.transport_output(self.side, self.cue.as_ref())?;
        self.stop_at(frame.unwrap_or_else(|| self.frame()));
        self.remember_loop(range);
        self.start_source(destination, audio);
        Ok(())
    }

    pub fn loop_frames(&self) -> Option<LoopFrames> {
        self.loop_frames.filter(|_| {
            !self.playback.as_ref().is_some_and(|DeckPlayback(control)| {
                control.loop_exit.load(Ordering::Acquire) == LOOP_EXITED
            })
        })
    }

    pub fn park_at_cue(&mut self, frame: usize) {
        self.stop_at(frame);
        self.loop_frames = None;
    }

    pub fn park(&mut self) {
        let slip = self
            .playback
            .as_ref()
            .and_then(|DeckPlayback(control)| control.slip_position())
            .or(self.paused_slip);
        self.stop_at(self.frame());
        self.paused_slip = slip;
        self.release_paused_slip();
    }

    pub fn reset(&mut self) {
        self.stop_at(0);
        self.set_pad_fx([]);
        self.set_metronome(0, &[]);
        self.censor_regions = Arc::default();
        self.loop_frames = None;
        self.last_loop = None;
        self.slip = false;
        self.reverse = false;
        self.key_shift = None;
        self.reset_peak();
    }

    fn stop_at(&mut self, frame: usize) {
        self.wave = None;
        self.paused_slip = None;
        if let Some(playback) = self.playback.take()
            && playback.0.loop_exit.swap(NO_LOOP_EXIT, Ordering::AcqRel) == LOOP_EXITED
        {
            self.loop_frames = None;
        }
        self.cancel_release_fx();
        self.anchor = frame;
    }

    pub fn tick(&mut self, frames: usize) -> bool {
        if let Some(wave) = &mut self.wave {
            return std::mem::take(&mut wave.dirty);
        }
        let Some(DeckPlayback(control)) = &self.playback else {
            return false;
        };
        if control.parking() {
            if control.ended() {
                self.stop_at(self.anchor);
            }
            return false;
        }
        let draining_echo = self
            .rack_control()
            .and_then(RackControl::release)
            .is_some_and(|release| release.effect.kind == ReleaseKind::Echo);
        if control.ended() || (control.finished(frames) && !draining_echo) {
            let end = if self.reverse { 0 } else { frames };
            self.stop_at(self.loop_frames().map_or(end, |range| range.start));
        }
        true
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Some(cue) = &self.cue {
            cue.set_gain(self.volume);
        }
        if self.uses_master_fader
            && let Some(DeckPlayback(control)) = &self.playback
        {
            control.set_fader(self.volume);
        }
    }

    pub fn beat_link(
        &self,
        audio: &PreviewAudio,
        master_grid: Arc<TrackPreparation>,
        follower_grid: Arc<TrackPreparation>,
    ) -> Option<BeatLink> {
        let DeckPlayback(control) = self.playback.as_ref()?;
        (self.is_playing() && !self.reverse && !self.is_slicing()).then(|| {
            BeatLink::new(
                control,
                master_grid,
                follower_grid,
                audio.sample_rate.get(),
                audio.frames,
            )
        })
    }

    pub fn set_beat_sync(&mut self, link: Option<BeatLink>, speed: f32) {
        if link.is_some() {
            self.stop_slice();
        }
        self.set_speed(speed);
        if let Some(DeckPlayback(control)) = &self.playback {
            control.corrected_speed.store(0, Ordering::Relaxed);
            control.sync_inbox.send(link.clone().map(Follower::new));
        }
        self.beat_link = link;
    }

    pub fn follows_source(&self, master: &Self) -> bool {
        self.beat_link
            .as_ref()
            .zip(master.playback.as_ref())
            .is_some_and(|(link, DeckPlayback(control))| link.points_to(control))
    }

    pub fn is_synced(&self) -> bool {
        self.beat_link.is_some()
    }

    pub fn synced_speed(&self) -> Option<f32> {
        self.beat_link.as_ref()?;
        let DeckPlayback(control) = self.playback.as_ref()?;
        let speed = f32::from_bits(control.follow_speed.load(Ordering::Relaxed));
        (speed != 0.0).then_some(speed.abs())
    }

    pub fn sync_limited(&self) -> Option<bool> {
        self.beat_link.as_ref()?;
        let DeckPlayback(control) = self.playback.as_ref()?;
        let speed = f32::from_bits(control.follow_speed.load(Ordering::Relaxed));
        (speed != 0.0).then_some(speed.is_sign_negative())
    }

    pub fn key_locked(&self) -> bool {
        self.key_lock
    }

    pub fn set_key_lock(&mut self, enabled: bool) {
        self.key_lock = enabled && !self.reverse;
        if let Some(DeckPlayback(control)) = &self.playback {
            control.set_key_lock(self.key_lock);
        }
    }

    pub fn key_shift(&self) -> Option<i8> {
        self.key_shift
    }

    pub fn set_key_shift(&mut self, semitones: Option<i8>) {
        self.key_shift = semitones.map(|shift| shift.clamp(-MAX_KEY_SHIFT, MAX_KEY_SHIFT));
        if let Some(DeckPlayback(control)) = &self.playback {
            control.set_key_shift(self.key_shift);
        }
    }

    pub fn slip_enabled(&self) -> bool {
        self.slip
    }

    pub fn set_slip(&mut self, enabled: bool) {
        self.slip = enabled;
        if !enabled {
            self.paused_slip = None;
        }
        self.update_motion_modes();
    }

    pub fn reversing(&self) -> bool {
        self.reverse
    }

    pub fn set_reverse(&mut self, enabled: bool) {
        self.reverse = enabled;
        if enabled {
            self.stop_slice();
            self.set_key_lock(false);
            self.cancel_loop_exit();
        }
        self.update_motion_modes();
        self.release_paused_slip();
    }

    fn update_motion_modes(&self) {
        if let Some(DeckPlayback(control)) = &self.playback {
            control.set_motion_modes(self.slip, self.reverse);
        }
    }

    fn release_paused_slip(&mut self) {
        if !self.reverse
            && self.loop_frames.is_none()
            && let Some(position) = self.paused_slip.take()
        {
            self.anchor = position as usize;
        }
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed;
        if let Some(DeckPlayback(control)) = &self.playback {
            control.set_speed(speed);
        }
    }

    fn play(&mut self, audio: &PreviewAudio, output: &mut AudioOutput) -> AudioResult<()> {
        let destination = output.transport_output(self.side, self.cue.as_ref())?;
        self.start_source(destination, audio);
        Ok(())
    }

    fn start_source<'a>(&mut self, output: impl Into<TransportOutput<'a>>, audio: &PreviewAudio) {
        let control = Arc::new(PlaybackControl::new(self.anchor, self.speed));
        self.start_source_with_control(output.into(), audio, control, None);
    }

    fn start_source_with_control(
        &mut self,
        output: TransportOutput<'_>,
        audio: &PreviewAudio,
        control: Arc<PlaybackControl>,
        double_source: Option<Weak<PlaybackControl>>,
    ) {
        control.set_key_lock(self.key_lock);
        control.set_key_shift(self.key_shift);
        if control.command.load(Ordering::Relaxed) == 0 {
            control.set_motion_modes(self.slip, self.reverse);
            control.publish_slip_position(self.paused_slip.take());
        }
        if let Some(link) = &self.beat_link {
            control.sync_inbox.send(Some(Follower::new(link.clone())));
        }
        let mut playback = audio.source(self.anchor, self.loop_frames, control.clone());
        if double_source.is_some() {
            playback.phase = control.position();
            playback.double_source = double_source;
        }
        playback.censor_regions = self.censor_regions.clone();
        playback.metronome.grid = self.metronome_grid.clone();
        control
            .metronome_level
            .store(self.metronome_level, Ordering::Release);
        playback.processor = self.tone.as_ref().map(|tone| {
            DeckProcessor::new(
                tone.clone(),
                self.peak.clone(),
                audio.sample_rate.get(),
                usize::from(audio.channels.get()),
            )
        });
        let playback = FixedSource::new(playback, audio.channels, audio.sample_rate);
        self.uses_master_fader = matches!(&output, TransportOutput::Master(_));
        match output {
            TransportOutput::Headphones(output, cue) => {
                cue.set_gain(self.volume);
                output.mixer.add(deck_source(playback, output.rate, cue));
            }
            TransportOutput::Master(mixer) | TransportOutput::External(mixer) => {
                if self.uses_master_fader {
                    control.set_fader(self.volume);
                }
                mixer.add(playback);
            }
        }
        self.playback = Some(DeckPlayback(control));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_inbox_coalesces_updates_and_leaves_old_values_with_the_sender() {
        let inbox = PlaybackInbox::default();
        let old = Arc::new(1);
        let mut current = Some(old.clone());
        inbox.send(Some(Arc::new(2)));
        inbox.send(None);

        let locked = inbox.pending.lock().unwrap();
        assert!(!inbox.receive(&mut current));
        drop(locked);
        assert!(inbox.receive(&mut current));
        assert!(current.is_none());
        assert_eq!(Arc::strong_count(&old), 2);

        inbox.send(Some(Arc::new(3)));
        assert_eq!(Arc::strong_count(&old), 1);
        assert!(inbox.receive(&mut current));
        assert_eq!(current.as_deref(), Some(&3));
        assert!(!inbox.receive(&mut current));
    }

    #[test]
    fn zero_tempo_silences_the_source_without_advancing_until_tempo_returns() {
        let audio = PreviewAudio::new(vec![0.5; 8_000], nz!(1), nz!(8_000));
        let control = Arc::new(PlaybackControl::new(0, 1.0));
        let mut playback = audio.source(0, None, control.clone());
        assert_eq!(playback.by_ref().take(256).count(), 256);
        let before = control.frame();
        control.set_speed(0.0);
        assert!(
            playback
                .by_ref()
                .skip(64)
                .take(64)
                .all(|sample| sample == 0.0)
        );
        assert_eq!(control.frame(), before);
        control.set_speed(1.0);
        assert!(playback.by_ref().take(64).any(|sample| sample > 0.4));
        assert!(control.frame() > before);
    }

    #[test]
    fn metronome_uses_the_live_grid_and_is_present_in_the_master_recording() {
        let rate = nz!(8_000);
        let (mixer, mut mix, port) = metered_mixer(nz!(2), rate, Arc::default());
        let (capture, progress, blocks) = recording::capture();
        assert!(port.try_send(capture).is_ok());
        let mut deck = Transport::for_performance(Side::A);
        let audio = PreviewAudio::new(vec![0.0; 4_000], nz!(2), rate);
        deck.start_source(&mixer, &audio);
        let mut heard = mix.by_ref().take(200).collect::<Vec<_>>();
        deck.set_metronome(
            2,
            &[GridAnchor {
                start_us: 20_000,
                bpm: 120.0,
                meter: "4/4".into(),
                beat: 1,
            }],
        );
        heard.extend(mix.by_ref().take(400));
        assert!(heard[..320].iter().all(|&sample| sample == 0.0));
        assert!(heard[320..500].iter().any(|sample| sample.abs() > 0.04));
        assert!(
            heard
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| frame[0] == frame[1])
        );
        progress.stop();
        let _ = mix.next();
        assert_eq!(blocks.try_recv().unwrap().samples(), heard);
    }

    fn tone_level(samples: impl Iterator<Item = f32>, rate: u32, hz: f64) -> f64 {
        let (cos, sin, count) =
            samples
                .enumerate()
                .fold((0.0, 0.0, 0), |(cos, sin, count), (i, sample)| {
                    let radians = std::f64::consts::TAU * hz * i as f64 / f64::from(rate);
                    let (s, c) = radians.sin_cos();
                    (
                        cos + f64::from(sample) * c,
                        sin + f64::from(sample) * s,
                        count + 1,
                    )
                });
        2.0 * cos.hypot(sin) / f64::from(count)
    }

    #[test]
    fn active_censor_follows_the_audible_playhead_through_loop_reverse_and_seek() {
        use crate::{CensorEffect, CensorRegion};

        let audio = PreviewAudio::new(
            (1..=8)
                .flat_map(|sample| [sample as f32, -(sample as f32)])
                .collect(),
            nz!(2),
            nz!(1_000),
        );
        let control = Arc::new(PlaybackControl::new(1, 1.0));
        let mut source = audio.source(1, LoopFrames::new(1, 7, audio.frames), control.clone());
        control.censor_inbox.send(audio.censor_frames(&[
            CensorRegion {
                start_us: 2_000,
                end_us: 4_000,
                effect: CensorEffect::Mute,
            },
            CensorRegion {
                start_us: 4_000,
                end_us: 7_000,
                effect: CensorEffect::SlipReverse,
            },
        ]));
        let read = |source: &mut PlaybackSource, expected: &[f32]| {
            for &value in expected {
                assert_eq!([source.next(), source.next()], [Some(value), Some(-value)]);
            }
        };
        read(&mut source, &[2.0, 0.0, 0.0, 7.0, 6.0, 5.0, 2.0]);
        assert_eq!(control.frame(), 2);
        control.set_motion_modes(false, true);
        read(&mut source, &[0.0, 2.0, 7.0, 6.0, 5.0, 0.0, 0.0]);
        assert!(control.move_loop(None, 3, SEEK));
        read(&mut source, &[0.0, 0.0]);
        assert_eq!(control.frame(), 1);
    }

    #[test]
    fn active_censor_mutes_both_channels_in_the_master_recording_after_a_live_edit() {
        let rate = nz!(8_000);
        let (mixer, mut mix, port) = metered_mixer(nz!(2), rate, Arc::default());
        let (capture, progress, blocks) = recording::capture();
        assert!(port.try_send(capture).is_ok());
        let mut deck = Transport::for_performance(Side::A);
        let audio = PreviewAudio::new([0.25, -0.5].repeat(16), nz!(2), rate);
        deck.start_source(&mixer, &audio);
        let mut heard = mix.by_ref().take(4).collect::<Vec<_>>();
        deck.set_censor_regions(
            &audio,
            &[CensorRegion {
                start_us: 250,
                end_us: 750,
                effect: CensorEffect::Mute,
            }],
        );
        heard.extend(mix.by_ref().take(10));
        assert_eq!(
            heard,
            [[0.25, -0.5].repeat(2), vec![0.0; 8], vec![0.25, -0.5]].concat()
        );
        progress.stop();
        assert_eq!(mix.next(), Some(0.25));
        assert_eq!(blocks.try_recv().unwrap().samples(), heard);
        assert_eq!(progress.frames(), 7);
    }

    #[test]
    fn key_lock_keeps_pitch_and_stereo_at_a_synced_tempo() {
        let rate = nz!(48_000);
        let tempo = 120.0 / 124.0;
        let frames = rate.get() * 3;
        let samples = (0..frames)
            .flat_map(|frame| {
                let time = frame as f32 / rate.get() as f32;
                let tone = |hz: f32| (std::f32::consts::TAU * hz * time).sin();
                let value = 0.3 * tone(440.0) + 0.2 * tone(220.0);
                [value, -value * 0.5]
            })
            .collect();
        let audio = PreviewAudio::new(samples, nz!(2), rate);
        let control = Arc::new(PlaybackControl::new(2_000, tempo));
        control.set_key_lock(true);
        let mut source = audio.source(2_000, None, control.clone());
        let output = source.by_ref().skip(4_800).take(96_000).collect::<Vec<_>>();
        let left = || output.iter().step_by(2).copied();
        assert!(tone_level(left(), rate.get(), 440.0) > 0.22);
        assert!(tone_level(left(), rate.get(), 220.0) > 0.16);
        assert!(tone_level(left(), rate.get(), 440.0 * f64::from(tempo)) < 0.08);
        assert!(
            output
                .as_chunks::<2>()
                .0
                .iter()
                .all(|pair| (pair[0] * 0.5 + pair[1]).abs() < 0.000_01)
        );
        assert_eq!(
            control.frame(),
            2_000 + (50_400.0 * f64::from(tempo)) as usize
        );
    }

    #[test]
    fn key_shift_changes_pitch_without_changing_the_playhead_or_stereo_alignment() {
        let rate = nz!(48_000);
        let samples = (0..144_000)
            .flat_map(|frame| {
                let phase = std::f64::consts::TAU * 440.0 * frame as f64 / 48_000.0;
                let value = 0.3 * phase.sin() as f32;
                [value, -0.5 * value]
            })
            .collect();
        let audio = PreviewAudio::new(samples, nz!(2), rate);
        for (speed, semitones) in [(1.0_f32, 4), (1.17, -5), (1.08, 0)] {
            let control = Arc::new(PlaybackControl::new(4_800, speed));
            control.set_key_shift(Some(semitones));
            let output = audio
                .source(4_800, None, control.clone())
                .skip(9_600)
                .take(96_000)
                .collect::<Vec<_>>();
            let left = || output.iter().step_by(2).copied();
            let shifted = 440.0 * 2.0_f64.powf(f64::from(semitones) / 12.0);
            let level = tone_level(left(), rate.get(), shifted);
            assert!(level > 0.2, "{shifted} Hz after shift: {level}");
            assert!(tone_level(left(), rate.get(), 440.0 * f64::from(speed)) < 0.09);
            assert!(
                output
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .all(|pair| (pair[0] * 0.5 + pair[1]).abs() < 0.000_01)
            );
            assert_eq!(
                control.frame(),
                4_800 + (52_800.0 * f64::from(speed)) as usize
            );
        }
    }

    #[test]
    fn key_shift_uses_the_same_loop_clock_in_reverse_and_can_reset_live() {
        let rate = nz!(48_000);
        let samples = (0..96_000)
            .map(|frame| {
                let phase = std::f64::consts::TAU * 440.0 * frame as f64 / 48_000.0;
                0.3 * phase.sin() as f32
            })
            .collect();
        let audio = PreviewAudio::new(samples, nz!(1), rate);
        let looping = LoopFrames::new(4_800, 52_800, audio.frames);
        let control = Arc::new(PlaybackControl::new(52_799, 1.0));
        control.set_motion_modes(false, true);
        let mut source = audio.source(52_799, looping, control.clone());
        let mut previous = source.by_ref().nth(4_799).unwrap();
        control.set_key_shift(Some(4));
        for sample in source.by_ref().take(4_800) {
            assert!(
                (sample - previous).abs() < 0.07,
                "{sample} after {previous}"
            );
            previous = sample;
        }
        let shifted = 440.0 * 2.0_f64.powf(4.0 / 12.0);
        let level = tone_level(source.by_ref().take(48_000), rate.get(), shifted);
        assert!(level > 0.12, "{shifted} Hz in reverse loop: {level}");
        assert_eq!(control.frame(), 43_199);
        control.set_key_shift(None);
        let level = tone_level(source.skip(4_800).take(48_000), rate.get(), 440.0);
        assert!(level > 0.28, "440 Hz after live reset: {level}");
        assert_eq!(control.frame(), 38_399);
    }

    #[test]
    fn key_lock_keeps_sub_bass_and_tones_between_dense_attacks() {
        let rate = nz!(48_000);
        for (hz, tempo, impulsive) in [(30.0, 0.92, false), (110.0, 0.96, true)] {
            let samples = (0..144_000)
                .map(|frame| {
                    let phase = std::f64::consts::TAU * hz * frame as f64 / 48_000.0;
                    let click = if impulsive && frame % 2_304 == 0 {
                        0.6
                    } else {
                        0.0
                    };
                    0.3 * phase.sin() as f32 + click
                })
                .collect();
            let audio = PreviewAudio::new(samples, nz!(1), rate);
            let control = Arc::new(PlaybackControl::new(4_800, tempo));
            control.set_key_lock(true);
            let output = audio
                .source(4_800, None, control)
                .skip(4_800)
                .take(96_000)
                .collect::<Vec<_>>();
            let original = tone_level(output.iter().copied(), rate.get(), hz);
            let shifted = tone_level(output.iter().copied(), rate.get(), hz * f64::from(tempo));
            assert!(
                original > 0.15 && original > shifted * 1.5,
                "{hz} Hz at {tempo}: {original} vs {shifted}"
            );
        }
    }

    #[test]
    fn key_lock_matches_a_sustained_surround_center_channel() {
        let rate = nz!(48_000);
        let samples = (0..96_000)
            .flat_map(|frame| {
                let tone = (std::f32::consts::TAU * 220.0 * frame as f32 / 48_000.0).sin();
                [0.0, 0.0, 0.3 * tone]
            })
            .collect();
        let audio = PreviewAudio::new(samples, nz!(3), rate);
        let control = Arc::new(PlaybackControl::new(0, 1.08));
        control.set_key_lock(true);
        let samples = audio.source(0, None, control).skip(7_200).take(144_000);
        assert!(tone_level(samples.skip(2).step_by(3), rate.get(), 220.0) > 0.22);
    }

    #[test]
    fn key_lock_leaves_sharp_attacks_on_the_transport_clock() {
        let rate = nz!(48_000);
        let spacing = 24_800;
        let samples = (0..spacing * 7)
            .map(|frame| if (frame % spacing) < 18 { 0.8 } else { 0.0 })
            .collect();
        let audio = PreviewAudio::new(samples, nz!(1), rate);
        let tempo = 120.0 / 124.0;
        let control = Arc::new(PlaybackControl::new(0, tempo));
        control.set_key_lock(true);
        let output = audio
            .source(0, None, control)
            .take(144_000)
            .collect::<Vec<_>>();
        let onsets = output
            .windows(2)
            .enumerate()
            .filter_map(|(index, pair)| (pair[0] < 0.35 && pair[1] >= 0.35).then_some(index + 1))
            .collect::<Vec<_>>();
        assert_eq!(onsets.len(), 5, "{onsets:?}");
        for (index, actual) in onsets.into_iter().enumerate() {
            let expected =
                ((index + 1) as f64 * spacing as f64 / f64::from(tempo)).round() as usize;
            assert!(actual.abs_diff(expected) <= 2, "{actual} vs {expected}");
        }
    }

    #[test]
    fn toggling_key_lock_keeps_the_live_source_and_the_other_deck_playing() {
        let rate = nz!(48_000);
        let tone = |hz: f32| {
            PreviewAudio::new(
                (0..96_000)
                    .map(|frame| {
                        0.25 * (std::f32::consts::TAU * hz * frame as f32 / 48_000.0).sin()
                    })
                    .collect(),
                nz!(1),
                rate,
            )
        };
        let (mixer, mut mixed) = rodio::mixer::mixer(nz!(1), rate);
        let mut master = Transport::default();
        let mut follower = Transport::default();
        master.start_source(&mixer, &tone(110.0));
        follower.set_speed(0.94);
        follower.start_source(&mixer, &tone(440.0));
        let control = follower.playback.as_ref().unwrap().0.clone();

        let mut previous = mixed.by_ref().nth(4_799).unwrap();
        for enabled in [true, false] {
            follower.set_key_lock(enabled);
            for sample in mixed.by_ref().take(12_000) {
                assert!(
                    (sample - previous).abs() < 0.06,
                    "{sample} after {previous}"
                );
                previous = sample;
            }
            assert!(Arc::ptr_eq(
                &control,
                &follower.playback.as_ref().unwrap().0
            ));
        }
        assert_eq!(master.frame(), 28_800);
        assert!((follower.frame() as f64 - 28_800.0 * 0.94).abs() < 2.0);
        assert!(master.is_playing() && follower.is_playing());
    }

    #[test]
    fn key_lock_fades_to_the_direct_read_when_a_loop_starts_at_the_playhead() {
        let rate = nz!(48_000);
        let samples = (0..96_000)
            .map(|frame| {
                let phase = std::f32::consts::TAU * 440.0 * frame as f32 / 48_000.0;
                0.3 * phase.sin()
            })
            .collect();
        let audio = PreviewAudio::new(samples, nz!(1), rate);
        let control = Arc::new(PlaybackControl::new(2_000, 0.94));
        control.set_key_lock(true);
        let mut source = audio.source(2_000, None, control.clone());
        let previous = (0..9_600)
            .find_map(|_| {
                let value = source.next().unwrap();
                let direct = source.sample(source.phase, audio.frames, None);
                (source.key_read.is_some_and(|read| read.mix > 0.99)
                    && (value - direct).abs() > 0.25)
                    .then_some(value)
            })
            .expect("direct and stretched phases are different");

        assert!(control.set_loop(LoopFrames::new(control.frame(), 48_000, audio.frames)));
        let first = source.next().unwrap();
        assert!((first - previous).abs() < 0.04, "{first} after {previous}");
    }

    #[test]
    fn beat_sync_holds_phase_through_tempo_change_loop_and_jump() {
        check_live_beat_sync(None);
    }

    #[test]
    fn key_lock_preserves_pitch_through_beat_sync_loop_and_exit() {
        check_live_beat_sync(Some(0));
    }

    #[test]
    fn key_shift_transposes_through_beat_sync_loop_and_exit() {
        check_live_beat_sync(Some(2));
    }

    fn check_live_beat_sync(key_shift: Option<i8>) {
        use crate::{GridAnchor, TrackPreparation};

        let rate = nz!(8_000);
        let click_track = |bpm, left| {
            let period = f64::from(rate.get()) * 60.0 / bpm;
            let samples = (0..200_000)
                .flat_map(|frame| {
                    let click = if f64::from(frame) % period < 16.0 {
                        0.5
                    } else {
                        0.0
                    };
                    if left {
                        [click, 0.0]
                    } else if key_shift.is_some() {
                        let phase =
                            std::f32::consts::TAU * 440.0 * frame as f32 / rate.get() as f32;
                        [0.0, click + 0.13 * phase.sin()]
                    } else {
                        [0.0, click]
                    }
                })
                .collect();
            let preparation = Arc::new(TrackPreparation {
                grid: vec![GridAnchor {
                    start_us: 0,
                    bpm,
                    meter: "4/4".into(),
                    beat: 1,
                }],
                ..TrackPreparation::default()
            });
            (PreviewAudio::new(samples, nz!(2), rate), preparation)
        };
        let (a, a_grid) = click_track(120.0, true);
        let (b, b_grid) = click_track(124.0, false);
        let (mixer, mut mixed) = rodio::mixer::mixer(nz!(2), rate);
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut master = Transport::default();
        let mut follower = Transport::default();
        master.toggle(&a, &mut output).unwrap();
        follower
            .launch(b.frame_at_us(17_650_000), &b, &mut output)
            .unwrap();
        mixed.by_ref().take(1_184).for_each(drop);

        let link = master.beat_link(&a, a_grid, b_grid).unwrap();
        follower.set_beat_sync(Some(link), 120.0 / 124.0);
        follower.set_key_lock(key_shift == Some(0));
        follower.set_key_shift(key_shift.filter(|&shift| shift != 0));

        let assert_aligned = |frames: usize, mixed: &mut dyn Iterator<Item = f32>| {
            let samples = mixed.take(frames * 2).collect::<Vec<_>>();
            let beats = |channel: usize| {
                samples
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .enumerate()
                    .filter(|&(index, frame)| {
                        index > 64
                            && index + 18 < frames
                            && frame[channel] > 0.23
                            && samples[(index - 1) * 2 + channel] <= 0.23
                    })
                    .map(|(index, _)| index)
                    .collect::<Vec<_>>()
            };
            let left = beats(0);
            let right = beats(1);
            assert!(!left.is_empty());
            assert_eq!(left.len(), right.len(), "{left:?} vs {right:?}");
            assert!(
                left.iter().zip(&right).all(|(a, b)| a.abs_diff(*b) <= 10),
                "{left:?} vs {right:?}"
            );
            if let Some(semitones) = key_shift {
                // A loop or jump restarts the tone at a new phase. Measure
                // sustained pitch within each pair of drum hits.
                let expected = 440.0 * 2.0_f64.powf(f64::from(semitones) / 12.0);
                let mono = samples
                    .iter()
                    .skip(1)
                    .step_by(2)
                    .copied()
                    .collect::<Vec<_>>();
                for beats in right.windows(2) {
                    let note = &mono[beats[0] + 256..beats[1] - 256];
                    let crossings = note
                        .windows(2)
                        .enumerate()
                        .filter(|(_, pair)| pair[0] <= 0.0 && pair[1] > 0.0)
                        .map(|(i, pair)| i as f64 - f64::from(pair[0] / (pair[1] - pair[0])))
                        .collect::<Vec<_>>();
                    let span = crossings.last().unwrap() - crossings[0];
                    let measured = (crossings.len() - 1) as f64 * f64::from(rate.get()) / span;
                    assert!(
                        (measured - expected).abs() < 1.5,
                        "{measured} vs {expected} Hz"
                    );
                }
            }
        };
        assert_aligned(9_600, &mut mixed);

        master.set_speed(1.04);
        assert_aligned(9_600, &mut mixed);
        let ratio = follower.synced_speed().unwrap();
        assert!((ratio * 124.0 - 124.8).abs() < 0.001);

        let beat_frame = |beat| b.frame_at_us((beat as f64 * 60_000_000.0 / 124.0).round() as i64);
        let current = (follower.frame() as f64 * 124.0 / (8_000.0 * 60.0)).floor() as i32;
        let range =
            LoopFrames::new(beat_frame(current), beat_frame(current + 4), b.frames).unwrap();
        follower.engage_loop(range, &b, &mut output).unwrap();
        assert_aligned(20_000, &mut mixed);

        let shifted = LoopFrames::new(
            beat_frame(current - 32),
            beat_frame(current + 4 - 32),
            b.frames,
        )
        .unwrap();
        let target = shifted.start + follower.frame() - range.start;
        follower
            .beat_jump(target, Some(shifted), &b, &mut output)
            .unwrap();
        assert_aligned(12_400, &mut mixed);
        assert!(follower.queue_loop_exit(shifted.end));
        assert_aligned(20_000, &mut mixed);
        assert_eq!(follower.loop_frames(), None);
        follower.set_beat_sync(None, ratio);
        master.set_speed(0.98);
        let before = follower.frame();
        mixed.by_ref().take(8_000).for_each(drop);
        assert!((follower.frame() - before).abs_diff((4_000.0 * ratio) as usize) <= 3);
        assert!(master.is_playing() && follower.is_playing());
    }

    #[test]
    fn a_paused_follower_starts_in_phase_at_a_different_sample_rate_and_relocks_after_a_master_seek()
     {
        use crate::GridAnchor;

        let lead_rate = nz!(48_000);
        let follow_rate = nz!(44_100);
        let a = PreviewAudio::new(vec![0.2; 48_000], nz!(1), lead_rate);
        let mut follower_samples = vec![0.0; 44_100];
        follower_samples[0] = 0.6;
        let b = PreviewAudio::new(follower_samples, nz!(1), follow_rate);
        let preparation = Arc::new(TrackPreparation {
            grid: vec![GridAnchor {
                start_us: 0,
                bpm: 120.0,
                meter: "4/4".into(),
                beat: 1,
            }],
            ..TrackPreparation::default()
        });
        let (mixer, mut mixed) = rodio::mixer::mixer(nz!(1), lead_rate);
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut master = Transport::default();
        let mut follower = Transport::default();
        master
            .launch(a.frame_at_us(375_000), &a, &mut output)
            .unwrap();

        let link = master
            .beat_link(&a, preparation.clone(), preparation)
            .unwrap();
        follower.set_beat_sync(Some(link), 1.0);
        assert!(!follower.is_playing());
        follower.toggle(&b, &mut output).unwrap();

        let assert_aligned = |master: &Transport, follower: &Transport| {
            let lead = a.duration_at(master.frame()).as_secs_f64();
            let follow = b.duration_at(follower.frame()).as_secs_f64();
            let error = (lead - follow + 0.25).rem_euclid(0.5) - 0.25;
            assert!(error.abs() < 0.001, "lead {lead}, follower {follow}");
        };
        let first = mixed.next().unwrap();
        assert!(
            (first - 0.2).abs() < 0.001,
            "unexpected follower click: {first}"
        );
        mixed.by_ref().take(959).for_each(drop);
        assert_aligned(&master, &follower);

        master
            .seek_frame(a.frame_at_us(175_000), &a, &mut output)
            .unwrap();
        mixed.by_ref().take(960).for_each(drop);
        assert_aligned(&master, &follower);
    }

    #[test]
    fn manual_beatmatch_corrects_phase_and_crossfades_two_playing_tracks() {
        let rate = nz!(48_000);
        let click_track = |bpm, left| {
            let period = f64::from(rate.get()) * 60.0 / bpm;
            let samples = (0..144_000)
                .flat_map(|frame| {
                    let click = if f64::from(frame) % period < 90.0 {
                        0.5
                    } else {
                        0.0
                    };
                    if left { [click, 0.0] } else { [0.0, click] }
                })
                .collect();
            PreviewAudio::new(samples, nz!(2), rate)
        };
        let a = click_track(120.0, true);
        let b = click_track(124.0, false);
        let (mixer, mut output) = rodio::mixer::mixer(nz!(2), rate);
        let mut left = Transport::default();
        let mut right = Transport {
            anchor: 465,
            ..Transport::default()
        };
        let matched = 120.0 / 124.0;
        left.set_volume(0.5);
        right.set_volume(0.5);
        right.set_speed(matched * 0.98);
        left.start_source(&mixer, &a);
        right.start_source(&mixer, &b);
        assert_eq!(output.by_ref().take(48_000).count(), 48_000);
        assert_eq!(left.frame(), 24_000);
        assert!(right.frame().abs_diff(23_226) <= 1);

        let before_release = right.frame();
        right.set_speed(matched);
        assert_eq!(right.frame(), before_release);
        let mixed: Vec<_> = output.by_ref().take(96_400).collect();
        let onsets = |channel: usize| {
            mixed
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
                .filter(|(index, frame)| {
                    frame[channel] > 0.15
                        && (*index == 0 || mixed[(index - 1) * 2 + channel] <= 0.15)
                })
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        };
        let left_onsets = onsets(0);
        let right_onsets = onsets(1);
        assert_eq!(left_onsets.len(), 3);
        assert_eq!(right_onsets.len(), 3);
        assert!(
            left_onsets
                .into_iter()
                .zip(right_onsets)
                .all(|(a, b)| a.abs_diff(b) <= 2)
        );

        let played = (left.frame(), right.frame());
        left.set_volume(0.0);
        right.set_volume(1.0);
        let after: Vec<_> = output.by_ref().take(49_000).collect();
        assert!(
            after
                .as_chunks::<2>()
                .0
                .iter()
                .skip(500)
                .all(|frame| frame[0] == 0.0)
        );
        assert!(after.as_chunks::<2>().0.iter().any(|frame| frame[1] > 0.4));
        assert!(left.frame() > played.0 && right.frame() > played.1);
        assert!(left.is_playing() && right.is_playing());
    }

    #[test]
    fn changing_playback_speed_keeps_the_current_stereo_frame_and_phase() {
        let audio = PreviewAudio::new(
            (0..32)
                .flat_map(|frame| [frame as f32, -(frame as f32)])
                .collect(),
            nz!(2),
            nz!(48_000),
        );
        let control = Arc::new(PlaybackControl::new(4, 1.0));
        let mut source = audio.source(4, None, control.clone());
        assert_eq!(
            source.by_ref().take(4).collect::<Vec<_>>(),
            [4.0, -4.0, 5.0, -5.0]
        );
        control.set_speed(0.5);
        assert_eq!(
            source.by_ref().take(6).collect::<Vec<_>>(),
            [6.0, -6.0, 6.5, -6.5, 7.0, -7.0]
        );
        control.set_speed(1.0);
        assert_eq!(
            source.by_ref().take(4).collect::<Vec<_>>(),
            [7.5, -7.5, 8.5, -8.5]
        );
        assert_eq!(control.frame(), 9);
    }

    #[test]
    fn reverse_keeps_stereo_frames_together_and_wraps_at_loop_in() {
        let audio = PreviewAudio::new(
            (0..8)
                .flat_map(|frame| [frame as f32, -(frame as f32)])
                .collect(),
            nz!(2),
            nz!(1_000),
        );
        let control = Arc::new(PlaybackControl::new(4, 1.0));
        control.set_motion_modes(false, true);
        let range = LoopFrames::new(2, 5, audio.frames);
        let mut source = audio.source(4, range, control.clone());
        assert_eq!(
            source.by_ref().take(8).collect::<Vec<_>>(),
            [4.0, -4.0, 3.0, -3.0, 2.0, -2.0, 4.0, -4.0]
        );
        control.set_loop(None);
        assert_eq!(
            source.take(20).collect::<Vec<_>>(),
            [3.0, -3.0, 2.0, -2.0, 1.0, -1.0, 0.0, 0.0]
        );
        assert_eq!(control.frame(), 0);
    }

    #[test]
    fn slicer_returns_to_the_uninterrupted_playhead_without_enabling_slip() {
        let audio = PreviewAudio::new(
            (0..256).map(|frame| frame as f32).collect(),
            nz!(1),
            nz!(1_000),
        );
        let control = Arc::new(PlaybackControl::new(20, 1.0));
        let mut source = audio.source(20, None, control.clone());
        assert!(control.set_slice(LoopFrames::new(100, 105, audio.frames)));
        assert_eq!(source.by_ref().take(8).count(), 8);
        control.set_speed(1.5);
        assert_eq!(source.by_ref().take(8).count(), 8);
        assert_eq!(control.slip_position(), Some(40.0));
        assert!((100..105).contains(&control.frame()));
        assert!(control.set_slice(None));
        assert_eq!(source.by_ref().nth(4), Some(46.0));
        assert_eq!(control.slip_position(), None);
        assert_eq!(control.motion_modes.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn slicer_does_not_restore_a_completed_quantized_loop() {
        let audio = PreviewAudio::new(
            (0..256).map(|frame| frame as f32).collect(),
            nz!(1),
            nz!(1_000),
        );
        let old = LoopFrames::new(10, 30, audio.frames);
        let control = Arc::new(PlaybackControl::new(20, 1.0));
        assert!(control.set_loop(old));
        let mut source = audio.source(20, old, control.clone());
        source.by_ref().take(2).for_each(drop);
        control.loop_exit.store(LOOP_EXITED, Ordering::Release);
        source.by_ref().take(12).for_each(drop);
        assert_eq!(control.frame(), 34);

        assert!(control.set_slice(LoopFrames::new(100, 105, audio.frames)));
        source.by_ref().take(8).for_each(drop);
        assert_eq!(control.slip_position(), Some(42.0));
        assert!(control.set_slice(None));
        assert_eq!(source.by_ref().nth(4), Some(46.0));
        assert_eq!(control.slip_position(), None);
    }

    #[test]
    fn slicer_release_before_the_next_audio_frame_keeps_the_current_playhead() {
        let audio = PreviewAudio::new(
            (0..256).map(|frame| frame as f32).collect(),
            nz!(1),
            nz!(1_000),
        );
        let control = Arc::new(PlaybackControl::new(20, 1.0));
        let mut source = audio.source(20, None, control.clone());
        assert!(control.set_slice(LoopFrames::new(100, 105, audio.frames)));
        assert!(control.set_slice(None));
        assert_eq!(source.next(), Some(20.0));
        assert_eq!(control.slip_position(), None);
    }

    #[test]
    fn slicer_does_not_replace_the_previous_reloop_or_change_play_state() {
        let audio = PreviewAudio::new(vec![0.25; 256], nz!(1), nz!(1_000));
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(1), nz!(1_000));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut deck = Transport::default();
        let previous = LoopFrames::new(10, 30, audio.frames).unwrap();
        deck.engage_loop_from_start(previous, &audio, &mut output)
            .unwrap();
        deck.exit_loop();
        assert!(!deck.start_slice(LoopFrames::new(70, 90, audio.frames).unwrap()));
        deck.toggle(&audio, &mut output).unwrap();
        assert!(deck.start_slice(LoopFrames::new(70, 90, audio.frames).unwrap()));
        mix.by_ref().take(24).for_each(drop);
        assert!(deck.stop_slice());
        assert!(deck.is_playing());
        assert_eq!(deck.loop_frames(), None);
        assert!(deck.can_reloop());
        assert_eq!(deck.last_loop, Some(previous));
    }

    #[test]
    fn slip_uses_the_current_tempo_under_a_loop_and_rejoins_on_exit() {
        let audio = PreviewAudio::new(
            (0..256).map(|frame| frame as f32).collect(),
            nz!(1),
            nz!(1_000),
        );
        let control = Arc::new(PlaybackControl::new(20, 1.0));
        let mut source = audio.source(20, None, control.clone());
        control.set_motion_modes(true, false);
        assert!(control.move_loop(LoopFrames::new(100, 105, audio.frames), 100, RESUME));
        assert_eq!(source.by_ref().take(8).count(), 8);
        control.set_speed(1.5);
        assert_eq!(source.by_ref().take(8).count(), 8);
        assert_eq!(control.slip_position(), Some(40.0));
        assert!((100..105).contains(&control.frame()));
        control.set_loop(None);
        assert_eq!(source.by_ref().nth(4), Some(46.0));
        assert_eq!(control.slip_position(), None);
    }

    #[test]
    fn slip_returns_from_wave_grabs_and_reverse_on_the_audio_clock() {
        let audio = PreviewAudio::new(
            (0..256).map(|frame| frame as f32).collect(),
            nz!(1),
            nz!(1_000),
        );
        let control = Arc::new(PlaybackControl::new(90, 1.0));
        let mut source = audio.source(90, None, control.clone());
        control.set_motion_modes(true, false);
        control.move_to(WaveMotion::Scratch, 20);
        assert_eq!(source.by_ref().take(12).count(), 12);
        assert_eq!(control.slip_position(), Some(102.0));
        control.resume_at(20);
        assert_eq!(source.by_ref().nth(4), Some(106.0));
        control.set_motion_modes(true, true);
        assert_eq!(
            source.by_ref().take(3).collect::<Vec<_>>(),
            [107.0, 106.0, 105.0]
        );
        assert_eq!(control.slip_position(), Some(110.0));
        control.set_motion_modes(true, false);
        assert_eq!(source.nth(4), Some(114.0));
    }

    #[test]
    fn pausing_freezes_the_slip_clock_and_track_reset_clears_the_modes() {
        let audio = PreviewAudio::new(vec![0.25; 256], nz!(1), nz!(1_000));
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(1), nz!(1_000));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut deck = Transport::default();
        deck.set_slip(true);
        deck.seek_frame(20, &audio, &mut output).unwrap();
        deck.toggle(&audio, &mut output).unwrap();
        deck.engage_loop_from_start(
            LoopFrames::new(80, 85, audio.frames).unwrap(),
            &audio,
            &mut output,
        )
        .unwrap();
        mix.by_ref().take(24).for_each(drop);
        let resume = deck.playback.as_ref().unwrap().0.slip_position().unwrap();
        assert!(resume > 20.0 && resume < 80.0);
        deck.park();
        assert!(!deck.is_playing());
        assert_eq!(deck.paused_slip, Some(resume));
        mix.by_ref().take(32).for_each(drop);
        deck.exit_loop();
        assert_eq!(deck.frame(), resume as usize);
        assert!(!deck.is_playing());
        deck.set_key_lock(true);
        deck.set_reverse(true);
        assert!(!deck.key_locked());
        assert!(deck.slip_enabled() && deck.reversing());
        deck.reset();
        assert!(!deck.slip_enabled() && !deck.reversing());
        assert_eq!(deck.frame(), 0);
    }

    #[test]
    fn scratch_reverses_whole_stereo_frames_and_settles_at_both_track_edges() {
        let audio = PreviewAudio::new(
            (0..4_000)
                .flat_map(|frame| [frame as f32 / 4_000.0, -frame as f32 / 4_000.0])
                .collect(),
            nz!(2),
            nz!(48_000),
        );
        let control = Arc::new(PlaybackControl::new(2_500, 1.0));
        let mut source = audio.source(2_500, None, control.clone());
        control.move_to(WaveMotion::Scratch, 800);
        let reversed: Vec<_> = source.by_ref().take(1_400).collect();
        assert!(
            reversed
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| frame[0] == -frame[1])
        );
        assert!(reversed[600] > reversed[1_000]);
        assert!(control.frame() < 1_100);
        control.move_to(WaveMotion::Scratch, 0);
        assert_eq!(source.by_ref().nth(9_999), Some(0.0));
        assert_eq!(control.frame(), 0);

        control.move_to(WaveMotion::Scratch, audio.frames);
        assert!(source.by_ref().nth(999).unwrap().abs() > 0.1);
        assert_eq!(source.by_ref().nth(19_999), Some(0.0));
        assert_eq!(control.frame(), audio.frames - 1);

        control.resume_at(1_000);
        assert_eq!(source.by_ref().take(800).count(), 800);
        assert_eq!(control.frame(), 1_400);
    }

    #[test]
    fn cue_launch_and_saved_loop_hold_then_release_the_incoming_deck() {
        let rate = nz!(48_000);
        let a = PreviewAudio::new(vec![0.2; 8_000], nz!(1), rate);
        let b = PreviewAudio::new(
            (0..8_000).map(|frame| frame as f32 / 8_000.0).collect(),
            nz!(1),
            rate,
        );
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), rate);
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut a_deck = Transport::default();
        let mut b_deck = Transport::default();
        b_deck.set_volume(0.5);
        a_deck.toggle(&a, &mut output).unwrap();
        b_deck.launch(900, &b, &mut output).unwrap();
        assert_eq!(b_deck.frame(), 900);
        assert_eq!(samples.by_ref().take(120).count(), 120);

        let range = LoopFrames::new(1_000, 1_400, b.frames).unwrap();
        let incoming = b_deck.playback.as_ref().unwrap().0.clone();
        b_deck.engage_loop(range, &b, &mut output).unwrap();
        assert!(Arc::ptr_eq(&incoming, &b_deck.playback.as_ref().unwrap().0));
        assert_eq!(b_deck.frame(), 1_020);
        let looped: Vec<_> = samples.by_ref().take(430).collect();
        for (offset, sample) in looped.into_iter().enumerate() {
            let b_frame = 1_000 + (20 + offset) % 400;
            assert!((sample - (0.2 + b_frame as f32 / 16_000.0)).abs() < 0.0001);
        }
        assert_eq!(a_deck.frame(), 550);
        assert_eq!(b_deck.frame(), 1_050);

        b_deck.exit_loop();
        let released = b_deck.frame();
        a_deck.set_volume(0.0);
        b_deck.set_volume(1.0);
        let sample = samples.by_ref().nth(499).unwrap();
        assert!((sample - (released + 499) as f32 / 8_000.0).abs() < 0.0001);
        assert_eq!(a_deck.frame(), 1_050);
        assert_eq!(b_deck.frame(), released + 500);
        assert_eq!(b_deck.loop_frames(), None);
        assert!(a_deck.is_playing() && b_deck.is_playing());

        b_deck.engage_loop(range, &b, &mut output).unwrap();
        assert_eq!(b_deck.frame(), range.start);
        assert_eq!(samples.by_ref().take(430).count(), 430);
        assert_eq!(b_deck.frame(), range.start + 30);
        assert!(Arc::ptr_eq(&incoming, &b_deck.playback.as_ref().unwrap().0));
    }

    #[test]
    fn jumping_a_live_loop_and_releasing_it_keeps_both_decks_running() {
        let rate = nz!(8_000);
        let beat = 4_000;
        let frames = 48 * beat;
        let a = PreviewAudio::new(vec![0.2; frames], nz!(1), rate);
        let b = PreviewAudio::new(
            (0..frames)
                .map(|frame| frame as f32 / frames as f32)
                .collect(),
            nz!(1),
            rate,
        );
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), rate);
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut a_deck = Transport::default();
        let mut b_deck = Transport::default();
        a_deck.toggle(&a, &mut output).unwrap();

        let initial = LoopFrames::new(36 * beat, 40 * beat, frames).unwrap();
        b_deck.audition(initial, &b, &mut output).unwrap();
        assert_eq!(samples.by_ref().take(beat + 500).count(), beat + 500);
        let source = b_deck.playback.as_ref().unwrap().0.clone();

        let shifted = LoopFrames::new(4 * beat, 8 * beat, frames).unwrap();
        b_deck
            .beat_jump(5 * beat + 500, Some(shifted), &b, &mut output)
            .unwrap();
        assert!(Arc::ptr_eq(&source, &b_deck.playback.as_ref().unwrap().0));
        assert_eq!(b_deck.loop_frames(), Some(shifted));
        assert!(b_deck.queue_loop_exit(6 * beat));
        assert!(b_deck.cancel_loop_exit());
        assert_eq!(samples.by_ref().take(beat).count(), beat);
        assert_eq!(b_deck.loop_frames(), Some(shifted));

        assert!(b_deck.queue_loop_exit(7 * beat));
        assert!(b_deck.loop_exit_pending());
        let until_exit = 7 * beat - b_deck.frame();
        assert_eq!(samples.by_ref().take(until_exit).count(), until_exit);
        assert_eq!(b_deck.frame(), 7 * beat);
        assert_eq!(b_deck.loop_frames(), None);
        let released = samples.by_ref().nth(2 * beat - until_exit).unwrap();
        assert!((released - (0.2 + (8 * beat + 500) as f32 / frames as f32)).abs() < 0.0001);
        assert_eq!(a_deck.frame(), 4 * beat + 501);
        assert_eq!(b_deck.frame(), 8 * beat + 501);
        assert_eq!(b_deck.loop_frames(), None);
        b_deck.tick(frames);
        assert!(a_deck.is_playing() && b_deck.is_playing());

        b_deck.park();
        b_deck.beat_jump(4 * beat, None, &b, &mut output).unwrap();
        assert_eq!(b_deck.frame(), 4 * beat);
        assert!(!b_deck.is_playing());
    }

    #[test]
    fn retriggering_a_hot_cue_leaves_the_active_loop_without_replacing_the_source() {
        let rate = nz!(48_000);
        let audio = PreviewAudio::new(vec![0.2; 5_000], nz!(1), rate);
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), rate);
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut deck = Transport::default();
        let range = LoopFrames::new(1_000, 1_400, audio.frames).unwrap();
        deck.audition(range, &audio, &mut output).unwrap();
        assert_eq!(samples.by_ref().take(235).count(), 235);
        let control = deck.playback.as_ref().unwrap().0.clone();

        deck.launch(3_000, &audio, &mut output).unwrap();
        assert_eq!(deck.frame(), 3_000);
        assert_eq!(deck.loop_frames(), None);
        assert!(Arc::ptr_eq(&control, &deck.playback.as_ref().unwrap().0));
        assert_eq!(samples.by_ref().take(600).count(), 600);
        assert_eq!(deck.frame(), 3_600);
    }

    #[test]
    fn stationary_wave_grab_resumes_from_the_held_frame() {
        for motion in [WaveMotion::Scrub, WaveMotion::Scratch] {
            let rate = nz!(48_000);
            let (mixer, mut output) = rodio::mixer::mixer(nz!(1), rate);
            let audio = PreviewAudio::new(vec![0.2; 10_000], nz!(1), rate);
            let mut deck = Transport::default();
            deck.start_source(&mixer, &audio);
            assert_eq!(output.by_ref().take(500).count(), 500);
            let anchor = deck.frame();

            deck.begin_wave_on(&audio, motion, anchor, None);
            assert_eq!(output.by_ref().nth(1_000), Some(0.0));
            assert_eq!(deck.frame(), anchor);
            deck.finish_wave();
            assert_eq!(deck.frame(), anchor);
            assert_eq!(output.by_ref().take(100).count(), 100);
            assert_eq!(deck.frame(), anchor + 100);
        }
    }

    #[test]
    fn a_large_scratch_reads_near_the_new_target_within_one_audio_buffer() {
        let audio = PreviewAudio::new(
            (0..240_000)
                .map(|frame| if frame > 210_000 { 0.8 } else { 0.2 })
                .collect(),
            nz!(1),
            nz!(48_000),
        );
        let control = Arc::new(PlaybackControl::new(4_000, 1.0));
        let mut source = audio.source(4_000, None, control.clone());
        control.move_to(WaveMotion::Scratch, 230_000);
        assert!(source.by_ref().nth(255).unwrap() > 0.75);
        assert!(control.frame() > 229_000);
    }

    #[test]
    fn deck_resampling_keeps_its_phase_after_the_first_callback() {
        let rate = nz!(11_025);
        let audio = PreviewAudio::new(
            (0..4_000)
                .flat_map(|frame| {
                    let sample = frame as f32 / 4_000.0;
                    [sample, -sample]
                })
                .collect(),
            nz!(2),
            nz!(8_000),
        );
        let reference = rodio::conversions::SampleRateConverter::new(
            audio.source(0, None, Arc::new(PlaybackControl::new(0, 1.0))),
            audio.sample_rate,
            rate,
            audio.channels,
        );
        let (mixer, samples) = rodio::mixer::mixer(nz!(2), rate);
        let mut deck = Transport::default();
        deck.start_source(&mixer, &audio);
        assert!(samples.take(1_500).eq(reference.take(1_500)));
    }

    #[test]
    fn drag_reuses_a_playing_source_and_preserves_the_other_deck() {
        let rate = nz!(48_000);
        let (mixer, mut output) = rodio::mixer::mixer(nz!(1), rate);
        let audio = PreviewAudio::new(vec![0.25; 64_000], nz!(1), rate);
        let mut a = Transport::default();
        let mut b = Transport::default();
        a.start_source(&mixer, &audio);
        b.start_source(&mixer, &audio);
        assert_eq!(output.by_ref().take(200).count(), 200);
        let control = a.playback.as_ref().unwrap().0.clone();

        a.begin_wave_on(&audio, WaveMotion::Scrub, 8_000, None);
        a.move_wave(WaveMotion::Scrub, 16_000);
        assert_eq!(a.frame(), 16_000);
        let audition: Vec<_> = output.by_ref().take(1_200).collect();
        assert!(audition.iter().all(|&sample| sample >= 0.25));
        assert!(audition.iter().any(|&sample| sample > 0.4));
        assert_eq!(b.frame(), 1_400);
        a.finish_wave();
        assert!(Arc::ptr_eq(&a.playback.as_ref().unwrap().0, &control));
        assert_eq!(output.by_ref().take(400).count(), 400);
        assert_eq!(a.frame(), 16_400);
        assert_eq!(b.frame(), 1_800);
    }

    #[test]
    fn paused_drag_parks_and_leaving_a_loop_disengages_it() {
        let rate = nz!(48_000);
        let (mixer, mut output, _) = metered_mixer(nz!(1), rate, Arc::default());
        let audio = PreviewAudio::new(vec![0.2; 6_000], nz!(1), rate);
        let range = LoopFrames::new(1_000, 2_000, audio.frames).unwrap();
        let mut deck = Transport {
            anchor: 1_100,
            loop_frames: Some(range),
            ..Transport::default()
        };
        deck.begin_wave_on(&audio, WaveMotion::Scrub, 1_400, Some((&mixer).into()));
        assert!(!deck.is_playing());
        assert_eq!(output.by_ref().take(300).count(), 300);
        deck.finish_wave();
        assert_eq!(deck.frame(), 1_400);
        assert_eq!(deck.loop_frames(), Some(range));
        assert_eq!(output.by_ref().nth(239), Some(0.0));
        deck.tick(audio.frames);
        assert!(deck.playback.is_none());

        deck.start_source(&mixer, &audio);
        deck.begin_wave_on(&audio, WaveMotion::Scratch, 2_100, None);
        deck.finish_wave();
        // A second pointer gesture can supersede the first release
        // before the mixer has pulled any audio.
        deck.begin_wave_on(&audio, WaveMotion::Scratch, 1_900, None);
        deck.finish_wave();
        assert_eq!(deck.loop_frames(), None);
        assert_eq!(output.by_ref().take(300).count(), 300);
        assert_eq!(deck.frame(), 2_200);
    }

    #[test]
    fn mixer_receives_the_first_stereo_frame_in_order() {
        let (mixer, output) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        let audio = PreviewAudio::new(vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6], nz!(2), nz!(48_000));
        let mut transport = Transport::default();
        transport.start_source(&mixer, &audio);
        assert_eq!(
            output.take(6).collect::<Vec<_>>(),
            [0.1, 0.2, 0.3, 0.4, 0.5, 0.6]
        );
    }

    #[test]
    fn channel_filter_sweeps_in_the_mix_and_resets_without_disturbing_eq() {
        let rate = nz!(48_000);
        let tone = |frame: i32, hz: f64| {
            (std::f64::consts::TAU * f64::from(frame) * hz / 48_000.0).sin() as f32
        };
        let a = PreviewAudio::new(
            (0..96_000)
                .map(|frame| 0.2 * tone(frame, 80.0) + 0.15 * tone(frame, 4_000.0))
                .collect(),
            nz!(1),
            rate,
        );
        let b = PreviewAudio::new(
            (0..96_000).map(|frame| 0.1 * tone(frame, 700.0)).collect(),
            nz!(1),
            rate,
        );
        let peak = Arc::new(meter::Peak::default());
        let (mixer, mut mix, _) = metered_mixer(nz!(1), rate, peak.clone());
        let mut a_deck = Transport::for_performance(Side::A);
        let mut b_deck = Transport::for_performance(Side::B);
        a_deck.set_eq(EqBand::Low, -6.0);
        a_deck.start_source(&mixer, &a);
        b_deck.start_source(&mixer, &b);

        let levels = |samples: &[f32]| {
            [80.0, 700.0, 4_000.0].map(|hz| tone_level(samples.iter().copied(), rate.get(), hz))
        };
        let before = levels(&mix.by_ref().take(4_800).collect::<Vec<_>>());
        peak.take();
        for position in [-0.2, -0.4, -0.6, -0.8, -1.0] {
            a_deck.set_filter(position);
            mix.by_ref().take(480).for_each(drop);
        }
        a_deck.take_peak();
        peak.take();
        let filtered = mix.by_ref().take(4_800).collect::<Vec<_>>();
        let during = levels(&filtered);
        assert!(during[2] < before[2] * 0.02);
        assert!((during[1] - before[1]).abs() < 0.001);
        assert!(a_deck.take_peak() < 0.10);
        assert!(peak.take() > 0.1);

        let mut previous = *filtered.last().unwrap();
        a_deck.set_filter(0.0);
        for sample in mix.by_ref().take(1_200) {
            assert!(
                (sample - previous).abs() < 0.09,
                "{sample} after {previous}"
            );
            previous = sample;
        }
        let after = levels(&mix.by_ref().take(4_800).collect::<Vec<_>>());
        assert!(
            after
                .into_iter()
                .zip(before)
                .all(|(after, before)| (after - before).abs() < 0.001)
        );
        assert_eq!(a_deck.eq(EqBand::Low), -6.0);
        assert_eq!(b_deck.filter(), 0.0);
        assert_eq!((a_deck.frame(), b_deck.frame()), (18_000, 18_000));
        assert!(a_deck.is_playing() && b_deck.is_playing());
    }

    #[test]
    fn echo_repeats_stereo_at_the_deck_tempo_and_clears_on_replacement() {
        let rate = nz!(8_000);
        let mut samples = vec![0.0; 16_000];
        samples[0] = 0.8;
        samples[1] = -0.4;
        let audio = PreviewAudio::new(samples, nz!(2), rate);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(2), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.set_echo_preparation(None, Some(120.0));
        deck.set_echo_division(EchoDivision::Half);
        deck.set_effect_mix(0.25);
        deck.set_effect_enabled(true);
        deck.set_speed(1.25);
        deck.start_source(&mixer, &audio);

        // One half beat at an effective 150 BPM is exactly 1,600 frames.
        let output: Vec<_> = mix.by_ref().take(6_402).collect();
        let stereo = |frame: usize| &output[frame * 2..frame * 2 + 2];
        assert_eq!(stereo(0), [0.6, -0.3]);
        assert_eq!(stereo(1_599), [0.0, 0.0]);
        assert_eq!(stereo(1_600), [0.2, -0.1]);
        assert_eq!(stereo(1_601), [0.0, 0.0]);
        assert!((stereo(3_200)[0] - 0.07).abs() < 1e-6);

        deck.reset();
        let silent = PreviewAudio::new(vec![0.0; 16_000], nz!(2), rate);
        deck.start_source(&mixer, &silent);
        assert!(mix.by_ref().take(6_402).all(|sample| sample == 0.0));
    }

    #[test]
    fn ping_pong_routes_centered_stereo_repeats_across_speakers_at_the_deck_tempo() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(2), rate);
        let mut input = vec![0.0; 12_000];
        input[..2].fill(0.8);
        let audio = PreviewAudio::new(input, nz!(2), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.set_echo_preparation(None, Some(120.0));
        deck.set_echo_division(EchoDivision::Half);
        deck.set_effect_kind(EffectKind::PingPong);
        deck.set_effect_mix(0.5);
        deck.set_effect_enabled(true);
        deck.set_speed(1.25);
        deck.start_source(&mixer, &audio);

        let output: Vec<_> = mix.by_ref().take(9_602).collect();
        let stereo = |frame: usize| &output[frame * 2..frame * 2 + 2];
        assert_eq!(stereo(0), [0.4, 0.4]);
        assert_eq!(stereo(1_599), [0.0, 0.0]);
        assert_eq!(stereo(1_600), [0.0, 0.4]);
        assert_eq!(stereo(1_601), [0.0, 0.0]);
        assert!((stereo(3_200)[0] - 0.14).abs() < 1e-6);
        assert_eq!(stereo(3_200)[1], 0.0);
        assert_eq!(stereo(4_800)[0], 0.0);
        assert!((stereo(4_800)[1] - 0.049).abs() < 1e-6);
    }

    #[test]
    fn ping_pong_keeps_a_centered_repeat_on_a_mono_deck() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(1), rate);
        let mut input = vec![0.0; 6_000];
        input[0] = 0.8;
        let audio = PreviewAudio::new(input, nz!(1), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.set_echo_preparation(None, Some(120.0));
        deck.set_echo_division(EchoDivision::Half);
        deck.set_effect_kind(EffectKind::PingPong);
        deck.set_effect_mix(0.5);
        deck.set_effect_enabled(true);
        deck.start_source(&mixer, &audio);

        let output: Vec<_> = mix.by_ref().take(2_001).collect();
        assert_eq!(output[0], 0.4);
        assert_eq!(output[1_999], 0.0);
        assert_eq!(output[2_000], 0.4);
    }

    #[test]
    fn trans_follows_the_grid_at_playback_speed_and_ramps_back_to_bypass() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(2), rate);
        let audio = PreviewAudio::new([0.8, -0.4].repeat(8_000), nz!(2), rate);
        let mut deck = Transport::for_performance(Side::A);
        let anchor = crate::GridAnchor {
            start_us: 125_000,
            bpm: 120.0,
            meter: "4/4".into(),
            beat: 1,
        };
        deck.set_echo_preparation(
            Some(Arc::new(TrackPreparation {
                grid: vec![anchor],
                ..TrackPreparation::default()
            })),
            Some(124.0),
        );
        deck.set_echo_division(EchoDivision::One);
        deck.set_effect_kind(EffectKind::Trans);
        deck.set_effect_mix(1.0);
        deck.set_effect_enabled(true);
        deck.set_speed(1.25);
        deck.start_source(&mixer, &audio);

        let output: Vec<_> = mix.by_ref().take(5_400).collect();
        let stereo = |frame: usize| &output[frame * 2..frame * 2 + 2];
        assert_eq!(stereo(0), [0.0, 0.0]);
        assert_eq!(stereo(900), [0.8, -0.4]);
        assert_eq!(stereo(2_350), [0.8, -0.4]);
        assert_eq!(stereo(2_500), [0.0, 0.0]);
        assert!((stereo(2_400)[0] - stereo(2_401)[0]).abs() <= 0.021);
        deck.set_effect_enabled(false);
        assert!(mix.by_ref().skip(240).take(40).eq([0.8, -0.4].repeat(20)));
    }

    #[test]
    fn flanger_interpolates_a_short_delay_without_crossing_channels_and_bypasses() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(2), rate);
        let mut input = vec![0.0; 16_000];
        input[0] = 0.8;
        input[1_600] = 0.6;
        let audio = PreviewAudio::new(input, nz!(2), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.set_echo_preparation(None, Some(120.0));
        deck.set_effect_kind(EffectKind::Flanger);
        deck.set_effect_mix(1.0);
        deck.set_effect_enabled(true);
        deck.start_source(&mixer, &audio);

        let output: Vec<_> = mix.by_ref().take(1_000).collect();
        assert_eq!(output[0], 0.4);
        assert!(output[2..32].iter().step_by(2).any(|sample| *sample > 0.25));
        assert!(
            output
                .iter()
                .skip(1)
                .step_by(2)
                .all(|sample| *sample == 0.0)
        );
        assert!(output[99..].iter().all(|sample| *sample == 0.0));
        deck.set_effect_enabled(false);
        let bypass: Vec<_> = mix.by_ref().take(640).collect();
        assert_eq!(bypass[600], 0.6);
        assert!(bypass[601..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn crush_holds_stereo_frames_reduces_resolution_and_bypasses_at_center() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(2), rate);
        let input = (0..800)
            .flat_map(|frame| {
                let left = match frame {
                    0 => 0.3,
                    32 => 0.6,
                    _ => 0.47,
                };
                [left, -left * 0.5]
            })
            .collect();
        let audio = PreviewAudio::new(input, nz!(2), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.set_color_kind(ColorKind::Crush);
        deck.set_filter(-1.0);
        deck.start_source(&mixer, &audio);

        let held: Vec<_> = mix.by_ref().take(66).collect();
        assert!(
            held[..64]
                .as_chunks::<2>()
                .0
                .iter()
                .all(|pair| *pair == [0.3, -0.15])
        );
        assert_eq!(&held[64..], &[0.6, -0.3]);

        deck.set_filter(1.0);
        assert_eq!(
            mix.by_ref().skip(480).take(2).collect::<Vec<_>>(),
            [0.5, -0.25]
        );
        deck.set_filter(0.0);
        assert_eq!(
            mix.by_ref().skip(480).take(2).collect::<Vec<_>>(),
            [0.47, -0.235]
        );
    }

    #[test]
    fn echo_uses_the_current_grid_segment_and_discards_bypassed_audio() {
        let rate = nz!(8_000);
        let mut samples = vec![0.0; 24_000];
        samples[0] = 1.0;
        samples[8_500] = 1.0;
        samples[12_000] = 1.0;
        let audio = PreviewAudio::new(samples, nz!(1), rate);
        let grid = [(0, 120.0), (1_000_000, 160.0)]
            .into_iter()
            .map(|(start_us, bpm)| crate::GridAnchor {
                start_us,
                bpm,
                meter: "4/4".into(),
                beat: 1,
            })
            .collect();
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(1), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.set_echo_preparation(
            Some(Arc::new(TrackPreparation {
                grid,
                ..TrackPreparation::default()
            })),
            Some(120.0),
        );
        deck.set_effect_enabled(true);
        deck.set_effect_mix(0.5);
        deck.start_source(&mixer, &audio);

        let output: Vec<_> = mix.by_ref().take(11_600).collect();
        assert_eq!(output[4_000], 0.5);
        assert_eq!(output[11_500], 0.5);
        assert_eq!(output[11_499], 0.0);
        assert_eq!(output[11_501], 0.0);

        deck.set_effect_enabled(false);
        assert_eq!(mix.by_ref().nth(400), Some(1.0));
        deck.set_effect_enabled(true);
        assert!(mix.by_ref().take(5_000).all(|sample| sample == 0.0));
    }

    #[test]
    fn echo_bypasses_decks_without_tempo_or_enable() {
        let rate = nz!(8_000);
        let (mixer, mix) = rodio::mixer::mixer(nz!(1), rate);
        let audio = PreviewAudio::new(vec![0.8; 4_000], nz!(1), rate);
        let mut known_tempo = Transport::for_performance(Side::A);
        known_tempo.set_echo_preparation(None, Some(120.0));
        known_tempo.set_effect_mix(1.0);
        known_tempo.start_source(&mixer, &audio);
        let mut unknown_tempo = Transport::for_performance(Side::A);
        unknown_tempo.set_effect_enabled(true);
        unknown_tempo.set_effect_mix(1.0);
        unknown_tempo.start_source(&mixer, &audio);
        assert!(mix.take(4_000).all(|sample| sample == 1.6));
    }

    #[test]
    fn reverb_produces_a_decaying_stereo_tail_and_bypasses_cleanly() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(2), rate);
        let mut input = vec![0.0; 24_000];
        input[0] = 0.8;
        input[1] = -0.4;
        input[16_000] = 0.8;
        let audio = PreviewAudio::new(input, nz!(2), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.set_effect_kind(EffectKind::Reverb);
        deck.set_effect_enabled(true);
        deck.set_effect_mix(1.0);
        deck.start_source(&mixer, &audio);

        let output = mix.by_ref().take(12_000).collect::<Vec<_>>();
        assert_eq!(&output[..2], &[0.0, 0.0]);
        assert!(output[400..4_000].iter().any(|sample| sample.abs() > 0.025));
        assert!(
            output[400..4_000]
                .iter()
                .skip(1)
                .step_by(2)
                .any(|sample| *sample < -0.01)
        );
        assert!(output[10_000..].iter().all(|sample| sample.abs() < 0.003));

        deck.set_effect_enabled(false);
        assert_eq!(mix.by_ref().nth(4_000), Some(0.8));
        deck.set_effect_enabled(true);
        assert!(mix.by_ref().take(4_000).all(|sample| sample == 0.0));
    }

    #[test]
    fn echo_out_keeps_a_loop_running_and_restores_dry_on_cancel_and_pause() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(1), rate);
        let audio = PreviewAudio::new(vec![0.4; 8_000], nz!(1), rate);
        let mut deck = Transport::for_performance(Side::A);
        let range = LoopFrames { start: 0, end: 720 };
        deck.loop_frames = Some(range);
        deck.set_echo_preparation(None, Some(120.0));
        deck.start_source(&mixer, &audio);
        assert_eq!(mix.by_ref().nth(199), Some(0.4));

        deck.toggle_echo_out();
        let released = mix.by_ref().take(4_002).collect::<Vec<_>>();
        assert_eq!(released[50], 0.4);
        assert!(released[1_995] < 0.01);
        assert!((released[2_000] - 0.26).abs() < 1e-5);
        assert!((released[4_000] - 0.091).abs() < 1e-5);
        assert_eq!(deck.loop_frames(), Some(range));
        assert_eq!(deck.frame(), 602);
        assert!(deck.is_playing());

        deck.toggle_echo_out();
        assert_eq!(mix.by_ref().nth(600), Some(0.4));
        deck.toggle_echo_out();
        mix.by_ref().take(2_400).for_each(drop);
        deck.park();
        assert!(!deck.echo_out_active());
        deck.start_source(&mixer, &audio);
        assert_eq!(mix.by_ref().nth(119), Some(0.4));
    }

    #[test]
    fn firing_a_hot_cue_releases_echo_out_without_restarting_the_deck() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(1), rate);
        let mut output = AudioOutput::with_test_mixer(mixer.clone());
        let audio = PreviewAudio::new(vec![0.4; 8_000], nz!(1), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.start_source(&mixer, &audio);
        deck.toggle_echo_out();
        assert!(mix.by_ref().nth(2_200).unwrap() < 0.3);
        let control = deck.playback.as_ref().unwrap().0.clone();

        deck.launch(500, &audio, &mut output).unwrap();
        assert!(!deck.echo_out_active());
        assert!(Arc::ptr_eq(&control, &deck.playback.as_ref().unwrap().0));
        assert_eq!(mix.by_ref().nth(599), Some(0.4));
        assert_eq!(deck.frame(), 1_100);
    }

    #[test]
    fn echo_out_tail_remains_audible_across_the_end_of_the_track() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(1), rate);
        let audio = PreviewAudio::new(vec![0.4; 1_200], nz!(1), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.start_source(&mixer, &audio);
        mix.by_ref().take(200).for_each(drop);
        deck.toggle_echo_out();
        mix.by_ref().take(1_100).for_each(drop);
        deck.tick(audio.frames);
        assert!(deck.echo_out_active());
        assert!((mix.by_ref().nth(900).unwrap() - 0.26).abs() < 1e-5);
        assert!(mix.by_ref().take(16_000).all(|sample| sample.is_finite()));
        deck.tick(audio.frames);
        assert!(!deck.is_playing());
        assert!(!deck.echo_out_active());
    }

    #[test]
    fn rack_echo_out_drains_after_the_deck_reaches_eof() {
        let rate = nz!(8_000);
        let (mixer, mut mix) = rodio::mixer::mixer(nz!(1), rate);
        let audio = PreviewAudio::new(vec![0.4; 1_200], nz!(1), rate);
        let mut deck = Transport::for_performance(Side::A);
        deck.start_source(&mixer, &audio);
        mix.by_ref().take(200).for_each(drop);
        deck.rack_control()
            .unwrap()
            .start_release(ReleaseFx::ECHO_OUT, ReleaseMode::Timed);
        mix.by_ref().take(1_100).for_each(drop);
        assert_eq!(deck.frame(), audio.frames);
        deck.tick(audio.frames);
        assert!(deck.is_playing());
        assert!((mix.by_ref().nth(900).unwrap() - 0.26).abs() < 1e-5);
        mix.by_ref().take(16_000).for_each(drop);
        deck.tick(audio.frames);
        assert!(!deck.is_playing());
    }

    #[test]
    fn bass_swap_keeps_playing_and_meters_the_signal_at_both_taps() {
        let rate = nz!(48_000);
        let tone = |bass| {
            PreviewAudio::new(
                (0..96_000)
                    .map(|frame| {
                        let time = f64::from(frame) / f64::from(rate.get());
                        let sine = |frequency: f64| {
                            (time * frequency * std::f64::consts::TAU).sin() as f32
                        };
                        sine(bass) * 0.52 + sine(2_000.0) * 0.15
                    })
                    .collect(),
                nz!(1),
                rate,
            )
        };
        let a = tone(60.0);
        let b = tone(100.0);
        let peak = Arc::new(meter::Peak::default());
        let (mixer, mut mix, _) = metered_mixer(nz!(1), rate, peak.clone());
        let mut a_deck = Transport::for_performance(Side::A);
        let mut b_deck = Transport::for_performance(Side::B);
        b_deck.set_volume(0.0);
        a_deck.start_source(&mixer, &a);
        b_deck.start_source(&mixer, &b);

        assert_eq!(mix.by_ref().take(4_800).count(), 4_800);
        assert!(a_deck.take_peak() > 0.6);
        assert!(
            b_deck.take_peak() > 0.6,
            "meter reads the muted deck before its fader"
        );
        assert!(peak.take() < 0.7);
        let frames = (a_deck.frame(), b_deck.frame());

        a_deck.set_eq(EqBand::Low, -24.0);
        b_deck.set_volume(1.0);
        assert_eq!(mix.by_ref().take(4_800).count(), 4_800);
        peak.take();
        a_deck.take_peak();
        let after: Vec<_> = mix.by_ref().take(4_800).collect();
        assert!(a_deck.take_peak() < 0.23);
        assert!(b_deck.take_peak() > 0.6);
        assert!(peak.take() < 0.9);
        let bass_energy = |frequency: f64| {
            let project = |phase: f64| {
                after
                    .iter()
                    .enumerate()
                    .map(|(i, &x)| {
                        f64::from(x)
                            * (i as f64 * frequency * std::f64::consts::TAU / 48_000.0 + phase)
                                .sin()
                    })
                    .sum::<f64>()
            };
            project(0.0).hypot(project(std::f64::consts::FRAC_PI_2))
        };
        assert!(bass_energy(100.0) > 6.0 * bass_energy(60.0));
        assert_eq!(
            (a_deck.frame(), b_deck.frame()),
            (frames.0 + 9_600, frames.1 + 9_600)
        );
    }

    #[test]
    fn resetting_a_deck_retires_peaks_from_the_old_playback_source() {
        let mut deck = Transport::for_performance(Side::A);
        deck.set_eq(EqBand::Low, -8.0);
        deck.set_filter(0.3);
        let mut retired = meter::PeakCapture::new(deck.peak.clone(), 48_000, 2);
        retired.push(0.7);

        deck.reset();
        drop(retired);
        assert_eq!(deck.take_peak(), 0.0);
        assert_eq!(deck.eq(EqBand::Low), -8.0);
        assert_eq!(deck.filter(), 0.3);
    }

    #[test]
    fn nonfinite_float_wav_samples_are_silenced_before_reaching_the_deck() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("float.wav");
        crate::test_audio::write_wav(&path, 1, 48_000, [0.5, f32::NAN, f32::INFINITY, -0.5])
            .unwrap();
        assert_eq!(
            &*PreviewAudio::from_file(&path).unwrap().samples,
            &[0.5, 0.0, 0.0, -0.5]
        );
    }

    #[test]
    fn auto_gain_reserves_peak_headroom_for_quiet_audio_with_a_loud_transient() {
        let rate = nz!(48_000);
        let mut samples = vec![0.04; 48_000];
        samples[4_000] = -0.5;
        let audio = PreviewAudio::new(samples, nz!(1), rate);
        let peak_after_gain = 0.5 * audio.auto_gain();
        assert!((peak_after_gain - 0.708).abs() < 0.001, "{peak_after_gain}");
    }

    #[test]
    fn auto_gain_ignores_silent_lead_in_and_leaves_silence_neutral() {
        let rate = nz!(48_000);
        let mut samples = vec![0.0; 48_000];
        let silent = PreviewAudio::new(samples.clone(), nz!(1), rate);
        assert_eq!(silent.auto_gain(), 1.0);

        samples.extend([0.1; 4_800]);
        let with_lead_in = PreviewAudio::new(samples, nz!(1), rate);
        assert!((with_lead_in.auto_gain() - 1.259).abs() < 0.001);
    }

    #[test]
    fn the_master_tap_survives_idle_and_reports_the_real_stereo_sum_before_clipping() {
        let rate = nz!(48_000);
        let peak = Arc::new(Peak::default());
        let (output, mut samples) = rodio::mixer::mixer(nz!(2), rate);
        let (mixer, measured, _) = metered_mixer(nz!(2), rate, peak.clone());
        output.add(measured);
        assert_eq!(samples.by_ref().take(384).sum::<f32>(), 0.0);

        let audio = PreviewAudio::new(
            (0..2_000).flat_map(|_| [0.35, -0.65]).collect(),
            nz!(2),
            rate,
        );
        let mut a = Transport::for_performance(Side::A);
        let mut b = Transport::for_performance(Side::B);
        a.start_source(&mixer, &audio);
        b.start_source(&mixer, &audio);

        let mixed: Vec<_> = samples.by_ref().take(768).collect();
        assert!(
            mixed
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| *frame == [0.7, -1.3])
        );
        assert_eq!(a.take_peak(), 0.65);
        assert_eq!(b.take_peak(), 0.65);
        assert_eq!(peak.take(), 1.3);
        assert_eq!(peak.take(), 0.0);
    }

    #[test]
    fn two_transports_mix_and_change_levels_without_resetting_their_positions() {
        let (mixer, mut output) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        let a = PreviewAudio::new(vec![0.2; 24_000], nz!(2), nz!(48_000));
        let b = PreviewAudio::new(vec![0.6; 24_000], nz!(2), nz!(48_000));
        let mut left = Transport::default();
        let mut right = Transport::default();
        left.set_volume(1.0);
        right.set_volume(0.0);
        left.start_source(&mixer, &a);
        right.start_source(&mixer, &b);

        let mut sample_after_update = || output.by_ref().nth(1_999).unwrap();
        assert!((sample_after_update() - 0.2).abs() < 0.0001);
        let first_left = left.frame();
        let first_right = right.frame();
        left.set_volume(0.5);
        right.set_volume(0.5);
        assert!((sample_after_update() - 0.4).abs() < 0.0001);
        left.set_volume(0.0);
        right.set_volume(1.0);
        assert!((sample_after_update() - 0.6).abs() < 0.0001);
        assert!(left.frame() > first_left);
        assert!(right.frame() > first_right);
        left.reset();
        assert!((sample_after_update() - 0.6).abs() < 0.0001);
        assert!(right.is_playing());
    }

    #[test]
    fn a_callback_during_a_loop_move_keeps_the_old_motion_until_the_jump_is_ready() {
        let audio = PreviewAudio::new(vec![0.1; 100], nz!(1), nz!(48_000));
        let control = Arc::new(PlaybackControl::new(13, 1.0));
        let mut source = audio.source(13, LoopFrames::new(10, 20, audio.frames), control.clone());
        assert!(source.next().is_some());
        assert_eq!(control.frame(), 14);

        control.loop_revision.fetch_add(1, Ordering::AcqRel);
        assert!(control.set_loop(LoopFrames::new(30, 40, audio.frames)));
        assert!(source.next().is_some());
        assert_eq!(control.frame(), 15);
        control.resume_at(35);
        control.loop_revision.fetch_add(1, Ordering::Release);

        assert!(source.next().is_some());
        assert_eq!(control.frame(), 36);
    }

    #[test]
    fn queued_exit_crosses_the_loop_out_at_fractional_speed_without_wrapping() {
        let samples = (0..8).flat_map(|i| [i as f32, -i as f32]).collect();
        let audio = PreviewAudio::new(samples, nz!(2), nz!(48_000));
        for target in [4, 2] {
            let control = Arc::new(PlaybackControl::new(3, 0.75));
            let mut source = audio.source(3, LoopFrames::new(1, 4, audio.frames), control.clone());

            control.loop_exit.store(target, Ordering::Release);
            assert_eq!(
                source.by_ref().take(8).collect::<Vec<_>>(),
                [3.0, -3.0, 3.75, -3.75, 4.5, -4.5, 5.25, -5.25]
            );
            assert_eq!(control.loop_exit.load(Ordering::Acquire), LOOP_EXITED);
        }
    }

    #[test]
    fn loop_source_repeats_whole_stereo_frames_at_the_exact_boundary() {
        let audio = PreviewAudio::new(
            vec![0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7],
            nz!(2),
            nz!(48_000),
        );
        let loop_frames = LoopFrames::new(1, 3, audio.frames).unwrap();
        let captured = audio
            .source(2, Some(loop_frames), Arc::new(PlaybackControl::new(2, 1.0)))
            .take(10)
            .collect::<Vec<_>>();
        assert_eq!(captured, [0.4, 0.5, 0.2, 0.3, 0.4, 0.5, 0.2, 0.3, 0.4, 0.5]);
        let (mixer, output) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        let mut transport = Transport {
            anchor: 2,
            loop_frames: Some(loop_frames),
            ..Transport::default()
        };
        transport.start_source(&mixer, &audio);
        assert_eq!(output.take(captured.len()).collect::<Vec<_>>(), captured);
        assert!(LoopFrames::new(3, 3, audio.frames).is_none());
        assert!(LoopFrames::new(3, 5, audio.frames).is_none());
    }

    #[test]
    fn imported_stereo_wav_uses_its_own_frame_count_and_rate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wav");
        crate::test_audio::write_wav(
            &path,
            2,
            48_000,
            std::iter::repeat_n([0i16, i16::MAX], 4_800).flatten(),
        )
        .unwrap();
        let audio = PreviewAudio::from_file(&path).unwrap();
        assert_eq!(audio.frames, 4_800);
        assert_eq!(audio.sample_rate.get(), 48_000);
        assert_eq!(audio.frame_at_us(25_000), 1_200);
        assert_eq!(audio.frame_at_us(-1), 0);
        assert_eq!(audio.frame_at_us(200_000), 4_800);
        assert_eq!(audio.duration_at(audio.frames), Duration::from_millis(100));
        assert_eq!(audio.channels.get(), 2);
    }

    #[test]
    fn seek_maps_the_visible_track_to_frames_and_clamps() {
        assert_eq!(frame_at(-0.1, 800), 0);
        assert_eq!(frame_at(0.25, 800), 200);
        assert_eq!(frame_at(1.25, 800), 800);
        assert_eq!(frame_at(0.4, 0), 0);
    }

    #[test]
    fn performance_headphones_follow_deck_cue_but_ignore_the_deck_fader() {
        let rate = nz!(8_000);
        let controls = Arc::new(HeadphoneMix::default());
        controls.set_level(1.0);
        let (_, decks, mut routed, _) =
            OutputMix::internal(nz!(4), rate, Arc::default(), None, Some(controls)).unwrap();
        let audio = PreviewAudio::new([0.5, -0.25].repeat(256), nz!(2), rate);
        let mut transport = Transport::for_performance(Side::A);
        transport.set_volume(0.5);
        transport.toggle_cue();
        let cue = transport.cue.clone().unwrap();
        transport.start_source(TransportOutput::Headphones(&decks.unwrap(), cue), &audio);
        let mut next_frame = || std::array::from_fn::<_, 4, _>(|_| routed.next().unwrap());
        assert_eq!(next_frame(), [0.25, -0.125, 0.5, -0.25]);
        transport.set_volume(0.0);
        assert_eq!(next_frame(), [0.0, 0.0, 0.5, -0.25]);
        transport.toggle_cue();
        assert_eq!(next_frame(), [0.0; 4]);
        transport.set_volume(0.5);
        assert_eq!(next_frame(), [0.25, -0.125, 0.0, 0.0]);
    }

    #[test]
    fn library_audition_plays_only_in_the_cue_pair_while_master_audio_continues() {
        let rate = nz!(8_000);
        let controls = Arc::new(HeadphoneMix::default());
        controls.set_level(1.0);
        let (master, decks, mut routed, _) =
            OutputMix::internal(nz!(4), rate, Arc::default(), None, Some(controls)).unwrap();
        let mut output = AudioOutput {
            test_mix: Some(MixOutput::Internal {
                sampler: master.clone(),
                master,
                decks,
                recording: None,
            }),
            ..Default::default()
        };
        let mut deck = Transport::for_performance(Side::A);
        let mut audition = Transport::for_library_audition();
        let music = PreviewAudio::new([0.25, -0.125].repeat(256), nz!(2), rate);
        let preview = PreviewAudio::new([0.125, 0.375].repeat(256), nz!(2), rate);
        deck.launch(0, &music, &mut output).unwrap();
        audition.launch(0, &preview, &mut output).unwrap();
        let mut next_frame = || std::array::from_fn::<_, 4, _>(|_| routed.next().unwrap());
        assert_eq!(next_frame(), [0.25, -0.125, 0.125, 0.375]);
        audition.park();
        assert_eq!(next_frame(), [0.25, -0.125, 0.0, 0.0]);
    }

    #[test]
    fn two_deck_external_route_rejects_extra_decks_and_unassigned_master_sources() {
        let rate = nz!(11_025);
        let (mut output, mut routed) =
            AudioOutput::with_test_external(OutputRoute::ExternalTwo, nz!(8), rate).unwrap();
        let audio = PreviewAudio::new(vec![0.25; 256], nz!(1), nz!(8_000));

        let mut deck_c = Transport::for_performance(Side::C);
        let mut deck_d = Transport::for_performance(Side::D);
        for extra in [&mut deck_c, &mut deck_d] {
            assert!(extra.launch(30, &audio, &mut output).is_err());
            assert_eq!(extra.frame(), 0);
            assert!(!extra.is_playing());
        }
        assert!(output.sampler_mixer().is_err());
        assert!(output.recording_source().is_err());

        let mut preview = Transport::default();
        let mut deck_b = Transport::for_performance(Side::B);
        let b_audio = PreviewAudio::new([-0.125, 0.375].repeat(256), nz!(2), rate);
        preview.toggle(&audio, &mut output).unwrap();
        let mut next_frame = || std::array::from_fn::<_, 8, _>(|_| routed.next().unwrap());
        assert_eq!(next_frame(), [0.25, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        deck_b.toggle(&b_audio, &mut output).unwrap();
        for _ in 0..128 {
            assert_eq!(
                next_frame(),
                [0.25, 0.25, -0.125, 0.375, 0.0, 0.0, 0.0, 0.0]
            );
        }
    }

    #[test]
    fn external_routes_require_enough_output_channels() {
        let rate = nz!(8_000);
        assert!(AudioOutput::with_test_external(OutputRoute::ExternalTwo, nz!(3), rate).is_err());
        assert!(AudioOutput::with_test_external(OutputRoute::ExternalFour, nz!(7), rate).is_err());
    }

    #[test]
    fn an_unavailable_external_return_never_captures_the_internal_master() {
        let (mut output, _) = AudioOutput::with_test_recording(nz!(2), nz!(8_000));
        output.preferences.route = OutputRoute::ExternalTwo;
        output.preferences.recording_input = Some(RecordingInput {
            device: device::AudioDevice {
                id: rodio::cpal::DeviceId(
                    rodio::cpal::default_host().id(),
                    "wavebox-test-missing-return".into(),
                )
                .to_string(),
                name: "Mixer return".into(),
            },
            pair: 0,
        });

        let error = output.recording_source().err().unwrap();
        assert_eq!(
            error.to_string(),
            "Recording input Mixer return is unavailable"
        );
    }

    #[test]
    fn output_failure_retains_preferences_and_the_transport_position() {
        let (sender, receiver) = mpsc::channel();
        let preferences = OutputPreferences {
            buffer: OutputBuffer::Frames512,
            route: OutputRoute::ExternalFour,
            ..OutputPreferences::default()
        };
        let mut output = AudioOutput {
            errors: Some(receiver),
            ..AudioOutput::with_preferences(preferences.clone())
        };
        let master_release = output
            .master_fx()
            .start_release(ReleaseFx::ECHO_OUT, ReleaseMode::Timed);
        let sampler_release = output
            .sampler_fx()
            .start_release(ReleaseFx::ECHO_OUT, ReleaseMode::Timed);
        let mut transport = Transport {
            anchor: 441,
            ..Transport::default()
        };
        sender.send("device disconnected".to_owned()).unwrap();
        assert_eq!(output.take_error().as_deref(), Some("device disconnected"));
        assert_eq!(output.preferences(), &preferences);
        assert!(output.active_output().is_none());
        assert!(!output.master_fx().release_is_active(master_release));
        assert!(!output.sampler_fx().release_is_active(sampler_release));
        transport.park();
        assert_eq!(transport.frame(), 441);
        assert!(!transport.is_playing());
        assert!(output.take_error().is_none());
    }
}
