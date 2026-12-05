use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::SyncSender,
    },
    time::Duration,
};

use super::{
    echo::EffectControl,
    fx_units::RackStream,
    recording::{Capture, Recorder},
};

use rodio::{
    ChannelCount, SampleRate, Source,
    mixer::{Mixer, MixerSource, mixer},
};

#[derive(Default)]
pub(super) struct Peak(AtomicU32);

impl Peak {
    fn publish(&self, value: f32) {
        self.0.fetch_max(value.to_bits(), Ordering::Relaxed);
    }

    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::Relaxed))
    }
}

pub(super) struct PeakCapture {
    peak: Arc<Peak>,
    current: f32,
    samples: usize,
    interval: usize,
}

impl PeakCapture {
    pub fn new(peak: Arc<Peak>, rate: u32, channels: usize) -> Self {
        let interval = (rate / 250).max(1) as usize * channels;
        Self {
            peak,
            current: 0.0,
            samples: interval,
            interval,
        }
    }

    pub fn push(&mut self, sample: f32) {
        let magnitude = sample.abs();
        if !magnitude.is_nan() {
            self.current = self.current.max(magnitude.min(f32::MAX));
        }
        self.samples -= 1;
        if self.samples == 0 {
            self.publish();
            self.samples = self.interval;
        }
    }

    fn publish(&mut self) {
        if self.current > 0.0 {
            self.peak.publish(std::mem::take(&mut self.current));
        }
    }
}

impl Drop for PeakCapture {
    fn drop(&mut self) {
        self.publish();
    }
}

pub(super) struct MeteredMix {
    source: MixerSource,
    capture: PeakCapture,
    recorder: Option<Recorder>,
    effects: Option<RackStream>,
}

impl MeteredMix {
    pub fn with_fx(mut self, effects: Arc<EffectControl>) -> Self {
        self.effects = Some(RackStream::new(
            effects,
            self.sample_rate().get(),
            usize::from(self.channels().get()),
        ));
        self
    }

    pub fn recording_port(&mut self) -> SyncSender<Capture> {
        let (recorder, port) = Recorder::new(self.source.channels().get());
        self.recorder = Some(recorder);
        port
    }
}

pub(super) fn metered_mixer(
    channels: ChannelCount,
    rate: SampleRate,
    peak: Arc<Peak>,
) -> (Mixer, MeteredMix) {
    let (mixer, source) = mixer(channels, rate);
    let capture = PeakCapture::new(peak, rate.get(), usize::from(channels.get()));
    (
        mixer,
        MeteredMix {
            source,
            capture,
            recorder: None,
            effects: None,
        },
    )
}

impl Iterator for MeteredMix {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        // Stay connected to the output even when there are no active decks.
        let mut sample = self.source.next().unwrap_or(0.0);
        if let Some(effects) = &mut self.effects {
            sample = effects.sample(sample);
        }
        self.capture.push(sample);
        if let Some(recorder) = &mut self.recorder {
            recorder.push(sample);
        }
        Some(sample)
    }
}

impl Source for MeteredMix {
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
