use std::{
    sync::{Arc, mpsc::SyncSender},
    time::Duration,
};

use rodio::{
    ChannelCount, SampleRate, Source,
    mixer::{Mixer, MixerSource, mixer},
    nz,
};

use super::{
    AudioResult, MixOutput,
    echo::EffectControl,
    fx_units::RackStream,
    headphones::{DeckOutput, HeadphoneMix},
    meter::{Peak, PeakCapture},
    recording::{Capture, Recorder},
};

pub(super) struct OutputMix {
    inputs: Inputs,
    channels: ChannelCount,
    rate: SampleRate,
    channel: usize,
}

enum Inputs {
    Internal(Box<Master>, Option<Headphones>),
    External(Vec<MixerSource>),
}

struct Master {
    source: MixerSource,
    effects: Option<RackStream>,
    meter: PeakCapture,
    recorder: Recorder,
}

impl Master {
    fn sample(&mut self, deck: Option<f32>) -> f32 {
        let master = self.source.next().unwrap_or(0.0);
        let mut sample = deck.map_or(master, |deck| deck + master);
        if let Some(effects) = &mut self.effects {
            sample = effects.sample(sample);
        }
        self.meter.push(sample);
        self.recorder.push(sample);
        sample
    }
}

struct Headphones {
    decks: MixerSource,
    controls: Arc<HeadphoneMix>,
    frame: [f32; 4],
}

impl OutputMix {
    fn new(inputs: Inputs, channels: ChannelCount, rate: SampleRate) -> Self {
        Self {
            inputs,
            channels,
            rate,
            channel: 0,
        }
    }

    pub(super) fn internal(
        channels: ChannelCount,
        rate: SampleRate,
        peak: Arc<Peak>,
        effects: Option<Arc<EffectControl>>,
        headphones: Option<Arc<HeadphoneMix>>,
    ) -> AudioResult<(Mixer, Option<DeckOutput>, Self, SyncSender<Capture>)> {
        if headphones.is_some() && channels.get() < 4 {
            return Err(
                "This device has no usable output configuration with four or more channels".into(),
            );
        }
        let master_channels = if headphones.is_some() {
            nz!(2)
        } else {
            channels
        };
        let (mixer_handle, source) = mixer(master_channels, rate);
        let (recorder, port) = Recorder::new(master_channels.get());
        let width = usize::from(master_channels.get());
        let master = Box::new(Master {
            source,
            effects: effects.map(|effects| RackStream::new(effects, rate.get(), width)),
            meter: PeakCapture::new(peak, rate.get(), width),
            recorder,
        });
        let (deck_output, headphones) = headphones.map_or((None, None), |controls| {
            let (deck_mixer, decks) = mixer(nz!(4), rate);
            (
                Some(DeckOutput {
                    mixer: deck_mixer,
                    rate,
                }),
                Some(Headphones {
                    decks,
                    controls,
                    frame: [0.0; 4],
                }),
            )
        });
        Ok((
            mixer_handle,
            deck_output,
            Self::new(Inputs::Internal(master, headphones), channels, rate),
            port,
        ))
    }

    pub(super) fn external(
        deck_count: usize,
        channels: ChannelCount,
        rate: SampleRate,
    ) -> AudioResult<(MixOutput, Self)> {
        if usize::from(channels.get()) < deck_count * 2 {
            return Err(format!(
                "External mixer routing requires {} output channels",
                deck_count * 2
            )
            .into());
        }
        let (mixers, decks) = (0..deck_count).map(|_| mixer(nz!(2), rate)).unzip();
        Ok((
            MixOutput::External(mixers),
            Self::new(Inputs::External(decks), channels, rate),
        ))
    }
}

impl Iterator for OutputMix {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let sample = match &mut self.inputs {
            Inputs::Internal(master, None) => return Some(master.sample(None)),
            Inputs::Internal(master, Some(headphones)) => {
                if self.channel == 0 {
                    let [left, right, cue_left, cue_right] =
                        std::array::from_fn(|_| headphones.decks.next().unwrap_or(0.0));
                    // Meter and capture only the processed stereo master, before routing the cues.
                    let left = master.sample(Some(left));
                    let right = master.sample(Some(right));
                    let blend = headphones.controls.blend();
                    let level = headphones.controls.level();
                    headphones.frame = [
                        left,
                        right,
                        (cue_left * (1.0 - blend) + left * blend) * level,
                        (cue_right * (1.0 - blend) + right * blend) * level,
                    ];
                }
                headphones.frame.get(self.channel).copied().unwrap_or(0.0)
            }
            // Each external deck advances twice per device frame.
            Inputs::External(decks) => decks
                .get_mut(self.channel / 2)
                .and_then(Iterator::next)
                .unwrap_or(0.0),
        };
        self.channel = (self.channel + 1) % usize::from(self.channels.get());
        Some(sample)
    }
}

impl Source for OutputMix {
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

#[cfg(test)]
pub(super) fn metered_mixer(
    channels: ChannelCount,
    rate: SampleRate,
    peak: Arc<Peak>,
) -> (Mixer, OutputMix, SyncSender<Capture>) {
    let (master, _, source, port) = OutputMix::internal(channels, rate, peak, None, None).unwrap();
    (master, source, port)
}
