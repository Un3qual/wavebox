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
    echo::{Echo, EchoDivision, EffectControl, EffectKind, EffectTempo, FxPreset, pack_presets},
    filter::DeckFilter,
    reverb::Reverb,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum ReleaseKind {
    Echo,
    Fade,
}

impl ReleaseKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Echo => "Echo Out",
            Self::Fade => "Fade Out",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Echo => Self::Fade,
            Self::Fade => Self::Echo,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::desktop) struct ReleaseFx {
    pub kind: ReleaseKind,
    pub beats: EchoDivision,
}

#[derive(Default)]
pub(in crate::desktop) struct RackControl {
    presets: AtomicU64,
    release: AtomicU8,
    sweep: AtomicU32,
}

impl RackControl {
    pub fn set_presets(&self, presets: impl IntoIterator<Item = FxPreset>) {
        self.presets.store(pack_presets(presets), Ordering::Relaxed);
    }

    pub(super) fn presets(&self) -> u64 {
        self.presets.load(Ordering::Relaxed)
    }

    pub fn set_release(&self, release: Option<ReleaseFx>) {
        let encoded = release.map_or(0, |effect| 1 + (effect.kind as u8) * 4 + effect.beats as u8);
        self.release.store(encoded, Ordering::Relaxed);
    }

    fn release(&self) -> Option<ReleaseFx> {
        let encoded = self.release.load(Ordering::Relaxed).checked_sub(1)?;
        Some(ReleaseFx {
            kind: [ReleaseKind::Echo, ReleaseKind::Fade][usize::from(encoded / 4)],
            beats: EchoDivision::ALL[usize::from(encoded % 4)],
        })
    }

    pub fn set_sweep(&self, sweep: f32) {
        self.sweep
            .store(sweep.clamp(-1.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

pub(super) struct FxChain {
    echo: Echo,
    beat: BeatEffects,
    reverb: Reverb,
    filter: DeckFilter,
    rate: f64,
    fade: Option<EchoDivision>,
    fade_gain: f32,
    fade_step: f32,
    tempo: EffectTempo,
    revision: usize,
}

impl FxChain {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            echo: Echo::new(rate, channels),
            beat: BeatEffects::new(rate, channels),
            reverb: Reverb::new(rate, channels),
            filter: DeckFilter::new(rate, channels, 0.0),
            rate: f64::from(rate),
            fade: None,
            fade_gain: 1.0,
            fade_step: 0.0,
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
        let fade = release
            .filter(|fx| fx.kind == ReleaseKind::Fade)
            .map(|fx| fx.beats);
        let releasing = echo_out.is_some() || fade.is_some();
        let frame = control.frame();
        let mix = (!releasing)
            .then(|| frame.effect(EffectKind::Reverb))
            .flatten();
        self.reverb
            .begin_frame(mix.map_or(0.0, |effect| effect.mix()));
        self.beat.begin_frame(control, frame, phase, releasing);
        self.echo.begin_frame(
            control,
            (!releasing).then(|| frame.delay()).flatten(),
            phase,
            speed,
            echo_out,
        );
        self.filter
            .set_position(f32::from_bits(rack.sweep.load(Ordering::Relaxed)));
        self.filter.begin_frame();
        if self.fade != fade {
            self.fade = fade;
            if let Some(division) = fade {
                control.refresh_tempo(&mut self.revision, &mut self.tempo);
                let time_us = (phase * 1_000_000.0 / self.rate).round() as i64;
                let bpm = self.tempo.bpm_at(time_us).unwrap_or(120.0);
                let frames = (60.0 * self.rate * division.beats() / (bpm * speed)).max(1.0);
                self.fade_step = frames.recip() as f32;
            }
        }
        self.fade_gain = if fade.is_some() {
            (self.fade_gain - self.fade_step).max(0.0)
        } else {
            (self.fade_gain + (self.rate * 0.01).max(1.0).recip() as f32).min(1.0)
        };
    }

    pub fn echo_out_finished(&self) -> bool {
        self.echo.echo_out_finished()
    }

    pub fn sample(&mut self, channel: usize, sample: f32) -> f32 {
        let sample = self.filter.sample(channel, f64::from(sample)) as f32;
        let sample = self.reverb.sample(channel, sample);
        let sample = self.beat.sample(channel, sample);
        self.echo.sample(channel, sample) * self.fade_gain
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
    fn routed_units_compose_and_a_new_routing_leaves_the_old_target_dry() {
        let effects = EffectControl::default();
        effects.rack.set_presets([
            FxPreset::new(EffectKind::Trans, EchoDivision::Half, 80),
            FxPreset::new(EffectKind::Echo, EchoDivision::One, 40),
        ]);
        let frame = effects.frame();
        assert_eq!(
            frame.effect(EffectKind::Trans).unwrap().division,
            EchoDivision::Half
        );
        assert!((frame.delay().unwrap().mix() - 0.4).abs() < 0.0001);
        effects.rack.set_presets([]);
        assert!(effects.frame().delay().is_none());
        assert!(effects.frame().effect(EffectKind::Trans).is_none());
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
}
