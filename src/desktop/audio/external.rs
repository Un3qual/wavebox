use std::time::Duration;

use rodio::{
    ChannelCount, SampleRate, Source,
    mixer::{Mixer, MixerSource, mixer},
    nz,
};

use super::AudioResult;

pub(super) struct ExternalMix {
    decks: Vec<MixerSource>,
    channels: ChannelCount,
    rate: SampleRate,
    channel: usize,
}

pub(super) fn mix(
    deck_count: usize,
    channels: ChannelCount,
    rate: SampleRate,
) -> AudioResult<(Vec<Mixer>, ExternalMix)> {
    if usize::from(channels.get()) < deck_count * 2 {
        return Err(format!(
            "External mixer routing requires {} output channels",
            deck_count * 2
        )
        .into());
    }
    let (mixers, decks) = (0..deck_count).map(|_| mixer(nz!(2), rate)).unzip();
    Ok((
        mixers,
        ExternalMix {
            decks,
            channels,
            rate,
            channel: 0,
        },
    ))
}

impl Iterator for ExternalMix {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        // Advance each stereo mixer twice per device frame, padding surplus channels.
        let sample = self
            .decks
            .get_mut(self.channel / 2)
            .and_then(Iterator::next)
            .unwrap_or(0.0);
        self.channel = (self.channel + 1) % usize::from(self.channels.get());
        Some(sample)
    }
}

impl Source for ExternalMix {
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
