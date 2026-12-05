use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::SyncSender,
    },
    time::Duration,
};

use rodio::{
    ChannelCount, SampleRate, Source,
    conversions::{ChannelCountConverter, SampleRateConverter},
    mixer::{Mixer, MixerSource, mixer},
    nz,
};

#[cfg(not(target_os = "macos"))]
use rodio::{
    cpal::{BufferSize, Device, traits::DeviceTrait},
    stream::{DeviceSinkBuilder, MixerDeviceSink, supported_output_configs},
};

use super::{
    AudioResult,
    meter::{Peak, PeakCapture},
    recording::{Capture, Recorder},
};

const STEREO: ChannelCount = nz!(2);
const FOUR_CHANNELS: ChannelCount = nz!(4);
const NO_HEADPHONE_FORMAT: &str =
    "This device has no usable output configuration with four or more channels";

#[cfg(not(target_os = "macos"))]
pub(super) fn open_stream(
    device: Device,
    requested_buffer: BufferSize,
    errors: SyncSender<String>,
) -> AudioResult<MixerDeviceSink> {
    let preferred = device.default_output_config().ok();
    let alternatives = supported_output_configs(&device).ok().into_iter().flatten();
    for config in preferred
        .into_iter()
        .chain(alternatives)
        .filter(|config| config.channels() >= FOUR_CHANNELS.get())
    {
        for buffer in [
            Some(requested_buffer),
            (requested_buffer != BufferSize::Default).then_some(BufferSize::Default),
        ]
        .into_iter()
        .flatten()
        {
            let errors = errors.clone();
            let result = DeviceSinkBuilder::default()
                .with_device(device.clone())
                .with_supported_config(&config)
                .with_buffer_size(buffer)
                .with_error_callback(move |error| {
                    let _ = errors.try_send(error.to_string());
                })
                .open_stream();
            if let Ok(stream) = result {
                return Ok(stream);
            }
        }
    }
    Err(NO_HEADPHONE_FORMAT.into())
}

pub(in crate::desktop) struct HeadphoneMix {
    blend: AtomicU32,
    level: AtomicU32,
}

impl Default for HeadphoneMix {
    fn default() -> Self {
        Self {
            blend: AtomicU32::new(0.0_f32.to_bits()),
            level: AtomicU32::new(0.5_f32.to_bits()),
        }
    }
}

impl HeadphoneMix {
    pub fn blend(&self) -> f32 {
        f32::from_bits(self.blend.load(Ordering::Relaxed))
    }

    pub fn set_blend(&self, blend: f32) {
        self.blend
            .store(blend.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn set_level(&self, level: f32) {
        self.level
            .store(level.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

pub(super) struct DeckCue {
    master_gain: AtomicU32,
    selected: AtomicBool,
}

impl Default for DeckCue {
    fn default() -> Self {
        Self {
            master_gain: AtomicU32::new(1.0_f32.to_bits()),
            selected: AtomicBool::new(false),
        }
    }
}

impl DeckCue {
    pub fn set_gain(&self, gain: f32) {
        self.master_gain.store(gain.to_bits(), Ordering::Relaxed);
    }

    pub fn selected(&self) -> bool {
        self.selected.load(Ordering::Relaxed)
    }

    pub fn set_selected(&self, selected: bool) {
        self.selected.store(selected, Ordering::Relaxed);
    }
}

pub(super) struct DeckSource<S: Source> {
    source: ChannelCountConverter<SampleRateConverter<S>>,
    rate: SampleRate,
    route: Arc<DeckCue>,
    frame: [f32; 4],
    channel: usize,
}

impl<S: Source> DeckSource<S> {
    pub fn new(source: S, rate: SampleRate, route: Arc<DeckCue>) -> Self {
        let channels = source.channels();
        let input_rate = source.sample_rate();
        let resampled = SampleRateConverter::new(source, input_rate, rate, channels);
        Self {
            source: ChannelCountConverter::new(resampled, channels, STEREO),
            rate,
            route,
            frame: [0.0; 4],
            channel: 0,
        }
    }
}

impl<S: Source> Iterator for DeckSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.channel == 0 {
            let left = self.source.next()?;
            let right = self.source.next().unwrap_or(0.0);
            let gain = f32::from_bits(self.route.master_gain.load(Ordering::Relaxed));
            let cue = f32::from(self.route.selected());
            self.frame = [left * gain, right * gain, left * cue, right * cue];
        }
        let sample = self.frame[self.channel];
        self.channel = (self.channel + 1) % self.frame.len();
        Some(sample)
    }
}

impl<S: Source> Source for DeckSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        FOUR_CHANNELS
    }

    fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub(super) struct DeckOutput {
    pub mixer: Mixer,
    pub rate: SampleRate,
}

pub(super) struct RoutedMix {
    master_only: MixerSource,
    decks: MixerSource,
    rate: SampleRate,
    channels: ChannelCount,
    channel: usize,
    frame: [f32; 4],
    controls: Arc<HeadphoneMix>,
    peak: PeakCapture,
    recording: Recorder,
}

pub(super) fn mix(
    channels: ChannelCount,
    rate: SampleRate,
    peak: Arc<Peak>,
    controls: Arc<HeadphoneMix>,
) -> AudioResult<(Mixer, DeckOutput, RoutedMix, SyncSender<Capture>)> {
    if channels < FOUR_CHANNELS {
        return Err(NO_HEADPHONE_FORMAT.into());
    }
    let (master, master_only) = mixer(STEREO, rate);
    let (deck_mixer, decks) = mixer(FOUR_CHANNELS, rate);
    let (recording, port) = Recorder::new(STEREO.get());
    let routed = RoutedMix {
        master_only,
        decks,
        rate,
        channels,
        channel: 0,
        frame: [0.0; 4],
        controls,
        peak: PeakCapture::new(peak, rate.get(), usize::from(STEREO.get())),
        recording,
    };
    Ok((
        master,
        DeckOutput {
            mixer: deck_mixer,
            rate,
        },
        routed,
        port,
    ))
}

impl Iterator for RoutedMix {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.channel == 0 {
            let [deck_left, deck_right, cue_left, cue_right] =
                std::array::from_fn(|_| self.decks.next().unwrap_or(0.0));
            let left = deck_left + self.master_only.next().unwrap_or(0.0);
            let right = deck_right + self.master_only.next().unwrap_or(0.0);
            let blend = self.controls.blend();
            let level = self.controls.level();
            self.frame = [
                left,
                right,
                (cue_left * (1.0 - blend) + left * blend) * level,
                (cue_right * (1.0 - blend) + right * blend) * level,
            ];
            // The WAV and master meter follow the stereo master before output routing.
            for sample in [left, right] {
                self.peak.push(sample);
                self.recording.push(sample);
            }
        }
        let sample = self.frame.get(self.channel).copied().unwrap_or(0.0);
        self.channel = (self.channel + 1) % usize::from(self.channels.get());
        Some(sample)
    }
}

impl Source for RoutedMix {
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
mod tests {
    use super::*;
    use rodio::{buffer::SamplesBuffer, nz};

    #[test]
    fn pre_fader_cue_stays_isolated_during_master_fade_and_recording() {
        let rate = nz!(8_000);
        let controls = Arc::new(HeadphoneMix::default());
        controls.set_level(1.0);
        let (master, decks, mut routed, port) =
            mix(nz!(16), rate, Arc::default(), controls.clone()).unwrap();
        let (capture, progress, blocks) = super::super::recording::capture();
        port.try_send(capture).ok().unwrap();
        let a = Arc::new(DeckCue::default());
        let b = Arc::new(DeckCue::default());
        a.set_selected(true);
        a.set_gain(0.5);
        b.set_gain(0.25);
        let a_source = SamplesBuffer::new(nz!(2), rate, [0.5, -0.25].repeat(4));
        let b_source = SamplesBuffer::new(nz!(2), rate, [-0.125, 0.5].repeat(4));
        decks.mixer.add(DeckSource::new(a_source, rate, a.clone()));
        decks.mixer.add(DeckSource::new(b_source, rate, b));
        master.add(SamplesBuffer::new(nz!(2), rate, [0.125, 0.25].repeat(4)));
        let mut expected_recording = Vec::new();
        for (gain, selected, blend, expected) in [
            (0.5, true, 0.0, [0.34375, 0.25, 0.5, -0.25]),
            (0.0, true, 0.0, [0.09375, 0.375, 0.5, -0.25]),
            (0.0, false, 0.0, [0.09375, 0.375, 0.0, 0.0]),
            (0.0, false, 1.0, [0.09375, 0.375, 0.09375, 0.375]),
        ] {
            a.set_gain(gain);
            a.set_selected(selected);
            controls.set_blend(blend);
            let frame = std::array::from_fn::<_, 16, _>(|_| routed.next().unwrap());
            assert_eq!(&frame[..4], &expected);
            assert_eq!(&frame[4..], &[0.0; 12]);
            expected_recording.extend_from_slice(&expected[..2]);
        }
        progress.stop();
        assert_eq!(routed.next(), Some(0.0));
        assert_eq!(blocks.recv().unwrap().samples(), expected_recording);
        assert!(blocks.recv().is_err());
    }

    #[test]
    fn resampled_deck_frames_stay_aligned_across_master_and_headphone_pairs() {
        let device_rate = nz!(11_025);
        let controls = Arc::new(HeadphoneMix::default());
        controls.set_level(1.0);
        let (_, decks, mut routed, _) = mix(nz!(4), device_rate, Arc::default(), controls).unwrap();
        let cue = Arc::new(DeckCue::default());
        cue.set_selected(true);
        cue.set_gain(0.5);
        let clip = SamplesBuffer::new(nz!(1), nz!(8_000), [0.5, 0.25, 0.125].repeat(1024));
        decks.mixer.add(DeckSource::new(clip, device_rate, cue));
        for _ in 0..1_024 {
            let [left, right, cue_left, cue_right] =
                std::array::from_fn(|_| routed.next().unwrap());
            assert!(cue_left > 0.0);
            assert_eq!(cue_left, cue_right);
            assert_eq!(left, cue_left * 0.5);
            assert_eq!(right, cue_right * 0.5);
        }
    }

    #[test]
    fn headphone_output_rejects_a_three_channel_stream() {
        let result = mix(nz!(3), nz!(8_000), Arc::default(), Arc::default());
        assert!(result.is_err());
    }
}
