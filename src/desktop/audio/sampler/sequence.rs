use std::{
    sync::{
        Arc,
        atomic::{AtomicU16, AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};

use rodio::{
    ChannelCount, SampleRate, Source, buffer::SamplesBuffer, nz, source::UniformSourceIterator,
};

use crate::catalog::sampler::{MAX_STEPS, PAD_COUNT, Pattern};

use super::MAX_SECONDS;

const RATE: SampleRate = nz!(48_000);
const CHANNELS: ChannelCount = nz!(2);
const SAMPLES_PER_MINUTE: u32 = RATE.get() * 60;

pub(in crate::desktop) struct PatternSource {
    clips: [Option<Box<[f32]>>; PAD_COUNT],
    cursors: [usize; PAD_COUNT],
    performance: Arc<PatternPlayback>,
    steps: usize,
    step: usize,
    next_step: bool,
    clock: u32,
    step_rate: u32,
    right: bool,
}

pub(in crate::desktop) struct PatternPlayback {
    hits: [AtomicU16; MAX_STEPS],
    gains: [AtomicU32; PAD_COUNT],
    nearest: AtomicUsize,
}

impl PatternPlayback {
    fn new(pattern: Pattern, gains: [f32; PAD_COUNT]) -> Self {
        Self {
            hits: pattern.steps.map(AtomicU16::new),
            gains: gains.map(|gain| AtomicU32::new(gain.to_bits())),
            nearest: AtomicUsize::new(0),
        }
    }

    pub fn nearest_step(&self) -> usize {
        self.nearest.load(Ordering::Relaxed)
    }

    pub fn add_hit(&self, step: usize, pad: usize) {
        self.hits[step].fetch_or(1 << pad, Ordering::Relaxed);
    }

    pub fn set_gain(&self, pad: usize, gain: f32) {
        self.gains[pad].store(gain.to_bits(), Ordering::Relaxed);
    }
}

impl PatternSource {
    pub(in crate::desktop) fn compile(
        pattern: Pattern,
        clips: [Option<SamplesBuffer>; PAD_COUNT],
        gains: [f32; PAD_COUNT],
    ) -> Result<Self, &'static str> {
        if !pattern.valid() {
            return Err("Invalid sampler pattern");
        }
        let used = pattern.steps.iter().fold(0, |used, step| used | step);
        if used == 0 {
            return Err("Record some pad hits before playing the pattern");
        }
        if clips
            .iter()
            .enumerate()
            .any(|(pad, clip)| clip.is_none() && used & (1 << pad) != 0)
        {
            return Err("Assign audio to every pad used by this pattern");
        }
        let clips = clips.map(|clip| {
            clip.map(|clip| {
                let limit = (RATE.get() * MAX_SECONDS * u32::from(CHANNELS.get())) as usize;
                UniformSourceIterator::new(clip, CHANNELS, RATE)
                    .take(limit)
                    .collect::<Vec<_>>()
                    .into_boxed_slice()
            })
        });
        let step_rate = u32::from(pattern.tempo) * 4;
        Ok(Self {
            clips,
            cursors: [usize::MAX; PAD_COUNT],
            performance: Arc::new(PatternPlayback::new(pattern, gains)),
            steps: pattern.step_count(),
            step: 0,
            next_step: true,
            // Keep sub-frame remainder across steps and bars. The half-frame
            // starting offset places every event at its nearest sample frame.
            clock: step_rate / 2,
            step_rate,
            right: false,
        })
    }

    pub(in crate::desktop) fn controls(&self) -> Arc<PatternPlayback> {
        self.performance.clone()
    }
}

impl Iterator for PatternSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.next_step {
            let hits = self.performance.hits[self.step].load(Ordering::Relaxed);
            for (pad, cursor) in self.cursors.iter_mut().enumerate() {
                if hits & (1 << pad) != 0 {
                    *cursor = 0;
                }
            }
            self.next_step = false;
        }

        let mut sum = 0.0;
        for ((clip, cursor), gain) in self
            .clips
            .iter()
            .zip(&mut self.cursors)
            .zip(&self.performance.gains)
        {
            if let Some(sample) = clip.as_ref().and_then(|clip| clip.get(*cursor)) {
                sum += sample * f32::from_bits(gain.load(Ordering::Relaxed));
                *cursor += 1;
            }
        }

        if self.right {
            self.clock += self.step_rate;
            let next = (self.step + 1) % self.steps;
            if self.clock >= SAMPLES_PER_MINUTE {
                self.clock -= SAMPLES_PER_MINUTE;
                self.step = next;
                self.next_step = true;
            } else if (SAMPLES_PER_MINUTE / 2..SAMPLES_PER_MINUTE / 2 + self.step_rate)
                .contains(&self.clock)
            {
                self.performance.nearest.store(next, Ordering::Relaxed);
            }
        }
        self.right = !self.right;
        Some(sum)
    }
}

impl Source for PatternSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        CHANNELS
    }

    fn sample_rate(&self) -> SampleRate {
        RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::audio::{AudioOutput, metered_mixer, recording, sampler::play_source};

    fn two_clips(
        first: SamplesBuffer,
        second: SamplesBuffer,
    ) -> [Option<SamplesBuffer>; PAD_COUNT] {
        let mut clips = std::array::from_fn(|_| None);
        clips[0] = Some(first);
        clips[1] = Some(second);
        clips
    }

    #[test]
    fn pattern_bar_keeps_sample_time_across_repetitions_and_reaches_master_recording() {
        let mut pattern = Pattern {
            tempo: 137,
            ..Default::default()
        };
        pattern.steps[0] = 1;
        pattern.steps[1] = 2;
        let clips = two_clips(
            SamplesBuffer::new(CHANNELS, RATE, [0.5, -0.5]),
            SamplesBuffer::new(CHANNELS, RATE, [0.25, -0.25]),
        );
        let source = PatternSource::compile(pattern, clips, [1.0; PAD_COUNT]).unwrap();
        let (mixer, mut master) = metered_mixer(CHANNELS, RATE, Default::default());
        let mut output = AudioOutput::with_test_mixer(mixer);
        let (capture, progress, blocks) = recording::capture();
        master.recording_port().try_send(capture).ok().unwrap();
        let _voice = play_source(source, &mut output, 0.5).unwrap();
        // Four beats at 137 BPM take 84,087.591... frames at 48 kHz.
        let expected = [
            (0, 0.25),
            (5255, 0.125),
            (84088, 0.25),
            (89343, 0.125),
            (168175, 0.25),
        ];
        let mut events = Vec::new();
        for frame in 0..=168175 {
            let [left, right] = [master.next().unwrap(), master.next().unwrap()];
            assert_eq!(right.abs(), left.abs());
            if left != 0.0 {
                events.push((frame, left));
            }
            if frame == 0 {
                progress.stop();
            }
        }
        assert_eq!(master.next(), Some(0.0));
        assert_eq!(events, expected);
        let recorded = blocks.recv().unwrap();
        assert_eq!(&recorded.samples()[..2], &[0.25, -0.25]);
    }

    #[test]
    fn a_step_retriggers_the_same_pad_while_other_pad_tails_cross_the_loop() {
        let mut pattern = Pattern::default();
        pattern.steps[0] = 1;
        pattern.steps[1] = 1;
        pattern.steps[15] = 2;
        let clips = two_clips(
            SamplesBuffer::new(
                CHANNELS,
                RATE,
                std::iter::repeat_n([0.1, -0.1], 9_000)
                    .flatten()
                    .collect::<Vec<_>>(),
            ),
            SamplesBuffer::new(
                CHANNELS,
                RATE,
                std::iter::repeat_n([0.2, -0.2], 8_000)
                    .flatten()
                    .collect::<Vec<_>>(),
            ),
        );
        let samples: Vec<_> = PatternSource::compile(pattern, clips, [1.0; PAD_COUNT])
            .unwrap()
            .step_by(2)
            .take(96_005)
            .collect();
        assert_eq!(samples[6_000], 0.1);
        assert_eq!(samples[14_999], 0.1);
        assert_eq!(samples[15_000], 0.0);
        assert!((samples[96_000] - 0.3).abs() < 1e-6);
    }

    #[test]
    fn overdub_adds_slot_sixteen_on_the_second_bar_at_its_saved_gain() {
        let mut pattern = Pattern {
            bars: 2,
            ..Pattern::default()
        };
        pattern.steps[0] = 1;
        let mut clips = std::array::from_fn(|_| None);
        clips[0] = Some(SamplesBuffer::new(CHANNELS, RATE, [0.4, -0.4]));
        clips[15] = Some(SamplesBuffer::new(CHANNELS, RATE, [0.8, -0.8]));
        let mut source = PatternSource::compile(pattern, clips, [1.0; PAD_COUNT]).unwrap();
        let controls = source.controls();
        assert_eq!(source.next(), Some(0.4));
        assert_eq!(source.next(), Some(-0.4));
        source.by_ref().take(95_200 * 2).for_each(drop);
        let step = controls.nearest_step();
        assert_eq!(step, 16);
        controls.set_gain(15, 0.25);
        controls.add_hit(step, 15);
        source.by_ref().take(799 * 2).for_each(drop);
        assert_eq!(source.next(), Some(0.2));
        assert_eq!(source.next(), Some(-0.2));
    }
}
