use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use rodio::{ChannelCount, SampleRate, Source};
use serde::{Deserialize, Serialize};

use super::{
    beat_effects::BeatEffects,
    echo::{
        Echo, EchoDivision, EchoRelease, EffectControl, EffectKind, EffectTempo, FxFrame, FxPreset,
        FxTiming,
    },
    filter::DeckFilter,
    reverb::Reverb,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum ReleaseKind {
    Echo,
    Fade,
    VinylBrake,
}

impl ReleaseKind {
    const ALL: [Self; 3] = [Self::Echo, Self::Fade, Self::VinylBrake];

    pub fn label(self) -> &'static str {
        match self {
            Self::Echo => "Echo Out",
            Self::Fade => "Fade Out",
            Self::VinylBrake => "Vinyl Brake",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::desktop) struct ReleaseFx {
    pub kind: ReleaseKind,
    pub beats: EchoDivision,
}

impl ReleaseFx {
    pub const ECHO_OUT: Self = Self {
        kind: ReleaseKind::Echo,
        beats: EchoDivision::Half,
    };

    pub fn duration_seconds(self, bpm: f64) -> f64 {
        let seconds = 60.0 * self.beats.beats() / bpm;
        match self.kind {
            ReleaseKind::VinylBrake => seconds.min(MAX_BRAKE_SECONDS),
            _ => seconds,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::desktop) enum ReleaseMode {
    Toggle,
    Hold,
    Timed,
}

impl ReleaseMode {
    const ALL: [Self; 3] = [Self::Toggle, Self::Hold, Self::Timed];
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::desktop) struct ReleaseId(u64);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct ActiveRelease {
    pub id: ReleaseId,
    pub effect: ReleaseFx,
    pub mode: ReleaseMode,
}

#[derive(PartialEq)]
pub(super) enum EchoTail {
    Inactive,
    Playing,
    Finished,
}

const RELEASE_PAYLOAD: u64 = 0xff;
const RELEASE_EFFECT_BITS: u32 = 5;
const RELEASE_EFFECT_MASK: u64 = (1 << RELEASE_EFFECT_BITS) - 1;
const _: () =
    assert!(ReleaseKind::ALL.len() * EchoDivision::ALL.len() <= RELEASE_EFFECT_MASK as usize);
const _: () =
    assert!((ReleaseMode::ALL.len() - 1) << RELEASE_EFFECT_BITS <= RELEASE_PAYLOAD as usize);

const RACK_STAGES: usize = 5;
const STAGE_DEPTHS: u64 = 100;
const STAGE_DIVISIONS: u64 = EchoDivision::ALL.len() as u64;
// Zero represents bypass. Using a radix of valid stage settings leaves room for all five stages in one atomic.
const STAGE_RADIX: u64 = 1 + STAGE_DEPTHS * STAGE_DIVISIONS * EffectKind::ALL.len() as u64;
const _: () = assert!(STAGE_RADIX.checked_pow(RACK_STAGES as u32).is_some());

#[derive(Default)]
pub(in crate::desktop) struct RackControl {
    presets: AtomicU64,
    release: AtomicU64,
    sweep: AtomicU32,
    tapped_bpm: AtomicU64,
}

impl RackControl {
    pub fn set_presets(&self, presets: impl IntoIterator<Item = Option<FxPreset>>) {
        let mut packed = 0;
        let mut scale = 1;
        for preset in presets.into_iter().take(RACK_STAGES) {
            if let Some(preset) = preset {
                let depth = u64::from(preset.depth.min(100));
                let division = u64::from(preset.division as u8);
                let kind = u64::from(preset.kind as u8);
                if depth > 0 {
                    packed += (depth + STAGE_DEPTHS * (division + kind * STAGE_DIVISIONS)) * scale;
                }
            }
            scale *= STAGE_RADIX;
        }
        self.presets.store(packed, Ordering::Relaxed);
    }

    pub fn start_release(&self, effect: ReleaseFx, mode: ReleaseMode) -> ReleaseId {
        let preset = 1 + effect.kind as u64 * STAGE_DIVISIONS + effect.beats as u64;
        let encoded = preset | ((mode as u64) << RELEASE_EFFECT_BITS);
        let mut previous = self.release.load(Ordering::Relaxed);
        loop {
            // Advance the generation even when the same effect is triggered again.
            let next = (previous & !RELEASE_PAYLOAD).wrapping_add(RELEASE_PAYLOAD + 1) | encoded;
            match self.release.compare_exchange_weak(
                previous,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return ReleaseId(next),
                Err(current) => previous = current,
            }
        }
    }

    pub fn end_release(&self, id: ReleaseId) -> bool {
        self.release
            .compare_exchange(
                id.0,
                id.0 & !RELEASE_PAYLOAD,
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_ok()
    }

    pub fn cancel_release(&self) {
        self.release.fetch_and(!RELEASE_PAYLOAD, Ordering::Relaxed);
    }

    pub fn release_is_active(&self, id: ReleaseId) -> bool {
        self.release.load(Ordering::Relaxed) == id.0
    }

    pub(super) fn release(&self) -> Option<ActiveRelease> {
        let current = self.release.load(Ordering::Relaxed);
        let preset = (current & RELEASE_EFFECT_MASK).checked_sub(1)?;
        let mode = (current & RELEASE_PAYLOAD) >> RELEASE_EFFECT_BITS;
        Some(ActiveRelease {
            id: ReleaseId(current),
            effect: ReleaseFx {
                kind: ReleaseKind::ALL[(preset / STAGE_DIVISIONS) as usize],
                beats: EchoDivision::ALL[(preset % STAGE_DIVISIONS) as usize],
            },
            mode: ReleaseMode::ALL[mode as usize],
        })
    }

    pub fn set_tapped_bpm(&self, bpm: Option<f64>) {
        let bpm = bpm
            .filter(|bpm| (20.0..=400.0).contains(bpm))
            .unwrap_or(0.0);
        self.tapped_bpm.store(bpm.to_bits(), Ordering::Relaxed);
    }

    fn tapped_bpm(&self) -> Option<f64> {
        let bpm = f64::from_bits(self.tapped_bpm.load(Ordering::Relaxed));
        (bpm > 0.0).then_some(bpm)
    }

    pub fn set_sweep(&self, sweep: f32) {
        self.sweep
            .store(sweep.clamp(-1.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

struct FxProcessor {
    echo: Echo,
    beat: BeatEffects,
    reverb: Reverb,
}

impl FxProcessor {
    fn new(rate: u32, channels: usize) -> Self {
        Self {
            echo: Echo::new(rate, channels),
            beat: BeatEffects::new(rate, channels),
            reverb: Reverb::new(rate, channels),
        }
    }

    fn begin_frame(
        &mut self,
        control: &EffectControl,
        frame: FxFrame,
        timing: FxTiming,
        echo_out: Option<EchoRelease>,
    ) {
        self.reverb
            .begin_frame(frame.effect(EffectKind::Reverb).map_or(0.0, |fx| fx.mix()));
        self.beat
            .begin_frame(control, frame, timing, echo_out.is_some());
        self.echo
            .begin_frame(control, frame.delay(), timing, echo_out);
    }

    fn sample(&mut self, channel: usize, sample: f32) -> f32 {
        let sample = self.reverb.sample(channel, sample);
        let sample = self.beat.sample(channel, sample);
        self.echo.sample(channel, sample)
    }
}

struct RackStage {
    effects: FxProcessor,
    active_frames: usize,
}

pub(super) struct FxChain {
    manual: FxProcessor,
    stages: [RackStage; RACK_STAGES],
    packed_presets: u64,
    presets: [Option<FxPreset>; RACK_STAGES],
    initialized: bool,
    filter: DeckFilter,
    rate: f64,
    ramp_frames: usize,
    release: Option<ActiveRelease>,
    release_frames: usize,
    fade_gain: f32,
    fade_step: f32,
    brake: VinylBrake,
    tapped_beat: f64,
    tempo: EffectTempo,
    revision: usize,
}

impl FxChain {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            manual: FxProcessor::new(rate, channels),
            stages: std::array::from_fn(|_| RackStage {
                effects: FxProcessor::new(rate, channels),
                active_frames: 0,
            }),
            initialized: false,
            packed_presets: 0,
            presets: [None; RACK_STAGES],
            filter: DeckFilter::new(rate, channels, 0.0),
            rate: f64::from(rate),
            // Finish existing DSP mix ramps and allow the echo's 64-frame control update.
            ramp_frames: rate as usize / 50 + 64,
            release: None,
            release_frames: 0,
            fade_gain: 1.0,
            fade_step: 0.0,
            brake: VinylBrake::new(rate, channels),
            tapped_beat: 0.0,
            tempo: EffectTempo::default(),
            revision: 0,
        }
    }

    pub fn begin_frame(&mut self, control: &EffectControl, phase: f64, speed: f64) -> EchoTail {
        let rack = &control.rack;
        let release = rack.release();
        let echo_out = release
            .filter(|release| release.effect.kind == ReleaseKind::Echo)
            .map(|release| EchoRelease {
                division: release.effect.beats,
                repeats: if release.mode == ReleaseMode::Timed {
                    4
                } else {
                    8
                },
            });
        let automatic = FxTiming::Deck {
            source_frame: phase,
            speed,
        };
        let timing = if let Some(bpm) = rack.tapped_bpm() {
            let beat = self.tapped_beat;
            self.tapped_beat += bpm / (60.0 * self.rate);
            FxTiming::Tap { bpm, beat }
        } else {
            self.tapped_beat = 0.0;
            automatic
        };
        let packed = rack.presets.load(Ordering::Relaxed);
        if self.packed_presets != packed {
            self.packed_presets = packed;
            let mut packed = packed;
            self.presets = std::array::from_fn(|_| {
                let digit = packed % STAGE_RADIX;
                packed /= STAGE_RADIX;
                digit.checked_sub(1).map(|code| {
                    let group = code / STAGE_DEPTHS;
                    FxPreset::new(
                        EffectKind::ALL[(group / STAGE_DIVISIONS) as usize],
                        EchoDivision::ALL[(group % STAGE_DIVISIONS) as usize],
                        (code % STAGE_DEPTHS + 1) as u8,
                    )
                })
            });
        }
        for (stage, preset) in self.stages.iter_mut().zip(self.presets) {
            let preset = if release.is_some() { None } else { preset };
            if preset.is_some() {
                stage.active_frames = self.ramp_frames;
            } else {
                stage.active_frames = stage.active_frames.saturating_sub(1);
            }
            // Preload the dry mix on the first frame so a later enable ramps in.
            if stage.active_frames > 0 || !self.initialized {
                stage
                    .effects
                    .begin_frame(control, FxFrame::single(preset), timing, None);
            }
        }
        self.initialized = true;
        let manual = if release.is_some() {
            FxFrame::single(None)
        } else {
            control.frame()
        };
        // The mixer and Pad FX echoes follow deck tempo. FX Unit echoes can use tap tempo.
        let manual_timing = if release.is_some_and(|release| release.mode == ReleaseMode::Timed) {
            timing
        } else {
            automatic
        };
        if self.release != release && echo_out.is_some() {
            self.manual.echo.restart_tail();
        }
        self.manual
            .begin_frame(control, manual, manual_timing, echo_out);
        self.filter
            .set_position(f32::from_bits(rack.sweep.load(Ordering::Relaxed)));
        self.filter.begin_frame();
        if self.release != release {
            self.release = release;
            if let Some(fx) = release
                .map(|release| release.effect)
                .filter(|fx| fx.kind != ReleaseKind::Echo)
            {
                if matches!(timing, FxTiming::Deck { .. }) {
                    control.refresh_tempo(&mut self.revision, &mut self.tempo);
                }
                let bpm = timing.release_bpm(self.rate, &self.tempo);
                let frames = (fx.duration_seconds(bpm) * self.rate).max(1.0);
                self.release_frames = (frames * 1.5).round() as usize;
                match fx.kind {
                    ReleaseKind::Fade => self.fade_step = frames.recip() as f32,
                    ReleaseKind::VinylBrake => self.brake.start(frames.round() as usize),
                    ReleaseKind::Echo => (),
                }
            }
        }
        self.fade_gain = if release.is_some_and(|release| release.effect.kind == ReleaseKind::Fade)
        {
            (self.fade_gain - self.fade_step).max(0.0)
        } else {
            (self.fade_gain + (self.rate * 0.01).max(1.0).recip() as f32).min(1.0)
        };
        self.brake.begin_frame(
            release.is_some_and(|release| release.effect.kind == ReleaseKind::VinylBrake),
        );

        let echo_tail = if echo_out.is_none() {
            EchoTail::Inactive
        } else if self.manual.echo.echo_out_finished() {
            EchoTail::Finished
        } else {
            EchoTail::Playing
        };
        if let Some(release) = release.filter(|release| release.mode == ReleaseMode::Timed) {
            let finished = match release.effect.kind {
                ReleaseKind::Echo => echo_tail == EchoTail::Finished,
                ReleaseKind::Fade | ReleaseKind::VinylBrake => {
                    self.release_frames = self.release_frames.saturating_sub(1);
                    self.release_frames == 0
                }
            };
            if finished && !rack.end_release(release.id) && echo_tail == EchoTail::Finished {
                // A newer release can still need the deck at its end boundary.
                return EchoTail::Playing;
            }
        }
        echo_tail
    }

    pub fn sample(&mut self, channel: usize, sample: f32) -> f32 {
        let mut sample = self.filter.sample(channel, f64::from(sample)) as f32;
        for stage in &mut self.stages {
            if stage.active_frames > 0 {
                sample = stage.effects.sample(channel, sample);
            }
        }
        let sample = self.manual.sample(channel, sample) * self.fade_gain;
        self.brake.sample(channel, sample)
    }
}

const MAX_BRAKE_SECONDS: f64 = 4.0;

struct VinylBrake {
    buffer: Vec<f32>,
    channels: usize,
    capacity: usize,
    write: usize,
    elapsed: usize,
    duration: usize,
    mix: f32,
    ramp_step: f32,
    gain: f32,
    delay: usize,
    fraction: f32,
}

impl VinylBrake {
    fn new(rate: u32, channels: usize) -> Self {
        let capacity = (f64::from(rate) * MAX_BRAKE_SECONDS / 2.0).ceil() as usize + 2;
        Self {
            buffer: vec![0.0; capacity * channels],
            channels,
            capacity,
            write: 0,
            elapsed: 0,
            duration: 1,
            mix: 0.0,
            ramp_step: (rate as f32 * 0.01).max(1.0).recip(),
            gain: 0.0,
            delay: 0,
            fraction: 0.0,
        }
    }

    fn start(&mut self, frames: usize) {
        self.duration = frames;
        self.elapsed = 0;
        self.mix = 1.0;
    }

    fn begin_frame(&mut self, held: bool) {
        if !held {
            self.mix = (self.mix - self.ramp_step).max(0.0);
        }
        if self.mix > 0.0 && self.elapsed < self.duration {
            let elapsed = self.elapsed as f64;
            let progress = elapsed / self.duration as f64;
            // The growing delay reduces the read speed linearly from 1 to 0.
            let delay = (elapsed - 1.0).max(0.0) * progress * 0.5;
            self.delay = delay as usize;
            self.fraction = delay.fract() as f32;
            self.gain = ((1.0 - progress) * 5.0).min(1.0) as f32;
        } else {
            self.gain = 0.0;
        }
    }

    fn sample(&mut self, channel: usize, dry: f32) -> f32 {
        if self.mix == 0.0 {
            return dry;
        }
        let vinyl = if self.gain > 0.0 {
            self.buffer[self.write * self.channels + channel] = dry;
            let frame = (self.write + self.capacity - self.delay) % self.capacity;
            let previous = (frame + self.capacity - 1) % self.capacity;
            let front = self.buffer[frame * self.channels + channel];
            let back = self.buffer[previous * self.channels + channel];
            (front + (back - front) * self.fraction) * self.gain
        } else {
            0.0
        };
        if channel + 1 == self.channels && self.elapsed < self.duration {
            self.elapsed += 1;
            self.write = (self.write + 1) % self.capacity;
        }
        dry * (1.0 - self.mix) + vinyl * self.mix
    }
}

pub(super) struct RackStream {
    effects: Arc<EffectControl>,
    chain: FxChain,
    channels: usize,
    channel: usize,
    frame: f64,
}

impl RackStream {
    pub fn new(effects: Arc<EffectControl>, rate: u32, channels: usize) -> Self {
        Self {
            effects,
            chain: FxChain::new(rate, channels),
            channels,
            channel: 0,
            frame: 0.0,
        }
    }

    pub fn sample(&mut self, sample: f32) -> f32 {
        if self.channel == 0 {
            self.chain.begin_frame(&self.effects, self.frame, 1.0);
            self.frame += 1.0;
        }
        let sample = self.chain.sample(self.channel, sample);
        self.channel = (self.channel + 1) % self.channels;
        sample
    }
}

pub(super) struct RackSource<S> {
    source: S,
    stream: RackStream,
}

impl<S: Source> RackSource<S> {
    pub fn new(source: S, effects: Arc<EffectControl>) -> Self {
        let stream = RackStream::new(
            effects,
            source.sample_rate().get(),
            usize::from(source.channels().get()),
        );
        Self { source, stream }
    }
}

impl<S: Source> Iterator for RackSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        // Keep the bus alive so any echo or reverb tail reaches the master.
        Some(self.stream.sample(self.source.next().unwrap_or(0.0)))
    }
}

impl<S: Source> Source for RackSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        self.source.channels()
    }
    fn sample_rate(&self) -> SampleRate {
        self.source.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::audio::{AudioOutput, recording, sampler::play_source};
    use rodio::{buffer::SamplesBuffer, nz};

    #[test]
    fn stale_release_completion_cannot_clear_a_retriggered_effect() {
        let rack = RackControl::default();
        let pad = rack.start_release(ReleaseFx::ECHO_OUT, ReleaseMode::Hold);
        let first = rack.start_release(ReleaseFx::ECHO_OUT, ReleaseMode::Timed);
        let latest = rack.start_release(ReleaseFx::ECHO_OUT, ReleaseMode::Timed);

        rack.end_release(pad);
        rack.end_release(first);
        assert!(rack.release_is_active(latest));

        rack.end_release(latest);
        assert!(rack.release().is_none());
    }

    #[test]
    fn sampler_fx_only_changes_sampler_audio_and_master_fx_reaches_recordings() {
        let rate = nz!(8_000);
        let (mut output, mut master) = AudioOutput::with_test_recording(nz!(2), rate);
        let (capture, progress, blocks) = recording::capture();
        output.recording_source().unwrap().start(capture).unwrap();
        let mut sample = [0.0; 2];
        let voice = play_source(
            SamplesBuffer::new(nz!(2), rate, vec![0.25; 8_000]),
            &mut output,
            1.0,
        )
        .unwrap();
        let super::super::MixOutput::Internal {
            master: mixer,
            decks: None,
        } = output.mix_output().unwrap()
        else {
            panic!("Expected a stereo output")
        };
        mixer.add(SamplesBuffer::new(nz!(2), rate, vec![0.5; 8_000]));
        for item in &mut sample {
            *item = master.next().unwrap();
        }
        assert_eq!(sample, [0.75; 2]);
        let fade = ReleaseFx {
            kind: ReleaseKind::Fade,
            beats: EchoDivision::Quarter,
        };
        output.sampler_fx().start_release(fade, ReleaseMode::Timed);
        master.by_ref().take(2_200).for_each(drop);
        for item in &mut sample {
            *item = master.next().unwrap();
        }
        assert_eq!(sample, [0.5; 2]);
        output.master_fx().start_release(fade, ReleaseMode::Timed);
        master.by_ref().take(2_200).for_each(drop);
        for item in &mut sample {
            *item = master.next().unwrap();
        }
        assert_eq!(sample, [0.0; 2]);
        progress.stop();
        master.next();
        drop(voice);
        let recorded: Vec<_> = blocks
            .iter()
            .flat_map(|block| block.samples().to_vec())
            .collect();
        assert_eq!(&recorded[..2], &[0.75; 2]);
        assert_eq!(&recorded[2_202..2_204], &[0.5; 2]);
        assert_eq!(&recorded[4_404..4_406], &[0.0; 2]);
    }

    #[test]
    fn first_live_rack_enable_ramps_from_the_running_dry_signal() {
        let effects = EffectControl::default();
        effects.set_preparation(None, Some(120.0));
        let mut processor = FxChain::new(8_000, 2);
        let render = |processor: &mut FxChain, frame| {
            processor.begin_frame(&effects, f64::from(frame), 1.0);
            [processor.sample(0, 0.5), processor.sample(1, -0.5)]
        };
        assert_eq!(render(&mut processor, 0), [0.5, -0.5]);
        effects.rack.set_presets([Some(FxPreset::new(
            EffectKind::Echo,
            EchoDivision::One,
            100,
        ))]);
        for frame in 1..180 {
            let now = render(&mut processor, frame);
            if frame == 1 {
                assert!(now[0] > 0.49 && now[1] < -0.49);
            }
            if frame == 179 {
                assert_eq!(now, [0.0; 2]);
            }
        }
    }

    #[test]
    fn repeated_delays_in_the_rack_each_process_the_previous_stage() {
        let effects = EffectControl::default();
        effects.set_preparation(None, Some(120.0));
        let delay = FxPreset::new(EffectKind::Echo, EchoDivision::Quarter, 50);
        effects.rack.set_presets([Some(delay), Some(delay)]);
        let mut processor = FxChain::new(8_000, 2);
        processor.begin_frame(&effects, 0.0, 1.0);
        assert_eq!(processor.sample(0, 0.5), 0.125);
        assert_eq!(processor.sample(1, -0.5), -0.125);
        effects.rack.set_presets([]);
        for frame in 1..200 {
            processor.begin_frame(&effects, f64::from(frame), 1.0);
            assert!(processor.sample(0, 0.5).is_finite());
            assert!(processor.sample(1, -0.5).is_finite());
        }
        assert_eq!(processor.sample(0, 0.5), 0.5);
        assert_eq!(processor.sample(1, -0.5), -0.5);
    }

    #[test]
    fn timed_release_fade_returns_to_unity_on_the_audio_clock() {
        let effects = EffectControl::default();
        let mut processor = FxChain::new(8_000, 2);
        let release = effects.rack.start_release(
            ReleaseFx {
                kind: ReleaseKind::Fade,
                beats: EchoDivision::Quarter,
            },
            ReleaseMode::Timed,
        );
        let mut render = |frames| {
            (0..frames)
                .map(|i| {
                    processor.begin_frame(&effects, f64::from(i), 1.0);
                    [processor.sample(0, 0.3), processor.sample(1, -0.2)]
                })
                .last()
                .unwrap()
        };
        assert_eq!(render(1_100), [0.0, 0.0]);
        assert!(effects.rack.release_is_active(release));
        assert_eq!(render(520), [0.3, -0.2]);
        assert!(!effects.rack.release_is_active(release));
    }

    #[test]
    fn a_sixteenth_beat_echo_works_in_all_five_rack_stages() {
        let division = serde_json::from_str("\"sixteenth\"").unwrap();
        let effects = EffectControl::default();
        effects.set_preparation(None, Some(120.0));
        let mut processor = FxChain::new(8_000, 2);
        effects
            .rack
            .set_presets([Some(FxPreset::new(EffectKind::Echo, division, 50)); 5]);
        let mut render = |frame, input| {
            processor.begin_frame(&effects, f64::from(frame), 1.0);
            [processor.sample(0, input), processor.sample(1, 0.0)]
        };
        assert_eq!(render(0, 1.0), [0.03125, 0.0]);
        for frame in 1..250 {
            assert_eq!(render(frame, 0.0), [0.0; 2]);
        }
        assert_eq!(render(250, 0.0), [0.15625, 0.0]);
    }

    #[test]
    fn tapped_echo_ignores_deck_speed_until_automatic_tempo_is_restored() {
        let effects = EffectControl::default();
        effects.set_preparation(None, Some(120.0));
        effects.rack.set_presets([Some(FxPreset::new(
            EffectKind::Echo,
            EchoDivision::Quarter,
            100,
        ))]);
        for (bpm, expected_repeat) in [(Some(60.0), 2_000), (None, 500)] {
            effects.rack.set_tapped_bpm(bpm);
            let mut processor = FxChain::new(8_000, 2);
            for frame in 0..=expected_repeat {
                processor.begin_frame(&effects, 2.0 * f64::from(frame), 2.0);
                let left = processor.sample(0, if frame == 0 { 0.5 } else { 0.0 });
                assert_eq!(processor.sample(1, 0.0), 0.0);
                assert_eq!(left, if frame == expected_repeat { 0.5 } else { 0.0 });
            }
        }
    }

    #[test]
    fn tapped_trans_clock_runs_through_a_source_seek() {
        let effects = EffectControl::default();
        effects.set_preparation(None, Some(120.0));
        effects.rack.set_tapped_bpm(Some(60.0));
        effects.rack.set_presets([Some(FxPreset::new(
            EffectKind::Trans,
            EchoDivision::Quarter,
            100,
        ))]);
        let mut processor = FxChain::new(8_000, 1);
        for frame in 0..=2_050 {
            let source = if frame < 500 {
                f64::from(frame)
            } else {
                80_000.0
            };
            processor.begin_frame(&effects, source, 1.0);
            let sample = processor.sample(0, 0.5);
            match frame {
                990 | 2_050 => assert_eq!(sample, 0.5),
                1_050 => assert_eq!(sample, 0.0),
                _ => (),
            }
        }
    }

    #[test]
    fn held_vinyl_brake_slows_both_channels_then_returns_to_live_audio() {
        let release = serde_json::from_str(r#"{"kind":"vinyl_brake","beats":"quarter"}"#).unwrap();
        let effects = EffectControl::default();
        effects.set_preparation(None, Some(120.0));
        let mut processor = FxChain::new(8_000, 2);
        let mut render = |frame| {
            processor.begin_frame(&effects, f64::from(frame), 1.0);
            let input = frame as f32 / 2_000.0;
            [processor.sample(0, input), processor.sample(1, -input)]
        };
        let tap = 100;
        assert_eq!(render(tap - 1), [0.0495, -0.0495]);
        let held = effects.rack.start_release(release, ReleaseMode::Hold);
        assert_eq!(render(tap), [0.05, -0.05]);

        for frame in tap + 1..tap + 1_200 {
            let [left, right] = render(frame);
            assert_eq!(left, -right);
            if frame == tap + 500 {
                assert!((left - 0.237_625).abs() < 0.001, "{left}");
            } else if frame >= tap + 1_000 {
                assert_eq!(left, 0.0);
            }
        }

        effects.rack.end_release(held);
        let live = (tap + 1_200) as f32 / 2_000.0;
        let [left, right] = render(tap + 1_200);
        assert!(left > 0.0 && left < live * 0.02);
        assert_eq!(left, -right);
        for frame in tap + 1_201..tap + 1_300 {
            render(frame);
        }
        assert_eq!(render(tap + 1_300), [0.7, -0.7]);
    }
}
