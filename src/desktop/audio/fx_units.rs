use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use rodio::{ChannelCount, SampleRate, Source};
use serde::{Deserialize, Serialize};

use super::{
    beat_effects::BeatEffects,
    echo::{
        Echo, EchoDivision, EffectControl, EffectKind, EffectTempo, FxFrame, FxPreset, FxTiming,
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
    pub fn duration_seconds(self, bpm: f64) -> f64 {
        let seconds = 60.0 * self.beats.beats() / bpm;
        match self.kind {
            ReleaseKind::VinylBrake => seconds.min(MAX_BRAKE_SECONDS),
            _ => seconds,
        }
    }
}

const RACK_STAGES: usize = 5;
const STAGE_DEPTHS: u64 = 100;
const STAGE_DIVISIONS: u64 = EchoDivision::ALL.len() as u64;
// Zero represents bypass. Using a radix of valid stage settings leaves room for all five stages in one atomic.
const STAGE_RADIX: u64 = 1 + STAGE_DEPTHS * STAGE_DIVISIONS * EffectKind::ALL.len() as u64;
const _: () = assert!(STAGE_RADIX.checked_pow(RACK_STAGES as u32).is_some());

#[derive(Default)]
pub(in crate::desktop) struct RackControl {
    presets: AtomicU64,
    release: AtomicU8,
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

    pub fn set_release(&self, release: Option<ReleaseFx>) {
        let encoded = release.map_or(0, |effect| {
            let division = effect.beats as u8;
            // Keep the original two division bits and kind bits in place.
            1 + ((division & 3) | ((effect.kind as u8) << 2) | ((division & 4) << 2))
        });
        self.release.store(encoded, Ordering::Relaxed);
    }

    fn release(&self) -> Option<ReleaseFx> {
        let encoded = self.release.load(Ordering::Relaxed).checked_sub(1)?;
        Some(ReleaseFx {
            kind: ReleaseKind::ALL[usize::from((encoded >> 2) & 3)],
            beats: EchoDivision::ALL[usize::from((encoded & 3) | ((encoded >> 2) & 4))],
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
        echo_out: Option<EchoDivision>,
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
    release: Option<ReleaseFx>,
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
            fade_gain: 1.0,
            fade_step: 0.0,
            brake: VinylBrake::new(rate, channels),
            tapped_beat: 0.0,
            tempo: EffectTempo::default(),
            revision: 0,
        }
    }

    pub fn begin_frame(
        &mut self,
        control: &EffectControl,
        phase: f64,
        speed: f64,
        legacy_echo_out: bool,
    ) {
        let rack = &control.rack;
        let release = rack.release();
        let echo_out = match release {
            Some(release) if release.kind == ReleaseKind::Echo => Some(release.beats),
            _ => legacy_echo_out.then_some(EchoDivision::Half),
        };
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
        let releasing = release.is_some() || legacy_echo_out;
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
            let preset = if releasing { None } else { preset };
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
        let manual = if releasing {
            FxFrame::single(None)
        } else {
            control.frame()
        };
        let manual_timing = if release.is_some() { timing } else { automatic };
        self.manual
            .begin_frame(control, manual, manual_timing, echo_out);
        self.filter
            .set_position(f32::from_bits(rack.sweep.load(Ordering::Relaxed)));
        self.filter.begin_frame();
        if self.release != release {
            self.release = release;
            if let Some(fx) = release.filter(|fx| fx.kind != ReleaseKind::Echo) {
                if matches!(timing, FxTiming::Deck { .. }) {
                    control.refresh_tempo(&mut self.revision, &mut self.tempo);
                }
                let bpm = timing.release_bpm(self.rate, &self.tempo);
                let frames = (fx.duration_seconds(bpm) * self.rate).max(1.0);
                match fx.kind {
                    ReleaseKind::Fade => self.fade_step = frames.recip() as f32,
                    ReleaseKind::VinylBrake => self.brake.start(frames.round() as usize),
                    ReleaseKind::Echo => (),
                }
            }
        }
        self.fade_gain = if release.is_some_and(|fx| fx.kind == ReleaseKind::Fade) {
            (self.fade_gain - self.fade_step).max(0.0)
        } else {
            (self.fade_gain + (self.rate * 0.01).max(1.0).recip() as f32).min(1.0)
        };
        self.brake
            .begin_frame(release.is_some_and(|fx| fx.kind == ReleaseKind::VinylBrake));
    }

    pub fn echo_out_finished(&self) -> bool {
        self.manual.echo.echo_out_finished()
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
            self.chain
                .begin_frame(&self.effects, self.frame, 1.0, false);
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
        let super::super::MixOutput::Stereo(mixer) = output.mix_output().unwrap() else {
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
        output.sampler_fx().set_release(Some(fade));
        master.by_ref().take(2_200).for_each(drop);
        for item in &mut sample {
            *item = master.next().unwrap();
        }
        assert_eq!(sample, [0.5; 2]);
        output.master_fx().set_release(Some(fade));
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
            processor.begin_frame(&effects, f64::from(frame), 1.0, false);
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
        processor.begin_frame(&effects, 0.0, 1.0, false);
        assert_eq!(processor.sample(0, 0.5), 0.125);
        assert_eq!(processor.sample(1, -0.5), -0.125);
        effects.rack.set_presets([]);
        for frame in 1..200 {
            processor.begin_frame(&effects, f64::from(frame), 1.0, false);
            assert!(processor.sample(0, 0.5).is_finite());
            assert!(processor.sample(1, -0.5).is_finite());
        }
        assert_eq!(processor.sample(0, 0.5), 0.5);
        assert_eq!(processor.sample(1, -0.5), -0.5);
    }

    #[test]
    fn release_fade_returns_to_unity_when_released() {
        let effects = EffectControl::default();
        let mut processor = FxChain::new(8_000, 2);
        effects.rack.set_release(Some(ReleaseFx {
            kind: ReleaseKind::Fade,
            beats: EchoDivision::Quarter,
        }));
        let mut render = |frames| {
            (0..frames)
                .map(|i| {
                    processor.begin_frame(&effects, f64::from(i), 1.0, false);
                    [processor.sample(0, 0.3), processor.sample(1, -0.2)]
                })
                .last()
                .unwrap()
        };
        assert_eq!(render(1_100), [0.0, 0.0]);
        effects.rack.set_release(None);
        assert_eq!(render(120), [0.3, -0.2]);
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
            processor.begin_frame(&effects, f64::from(frame), 1.0, false);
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
                processor.begin_frame(&effects, 2.0 * f64::from(frame), 2.0, false);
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
            processor.begin_frame(&effects, source, 1.0, false);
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
            processor.begin_frame(&effects, f64::from(frame), 1.0, false);
            let input = frame as f32 / 2_000.0;
            [processor.sample(0, input), processor.sample(1, -input)]
        };
        let tap = 100;
        assert_eq!(render(tap - 1), [0.0495, -0.0495]);
        effects.rack.set_release(Some(release));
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

        effects.rack.set_release(None);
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
