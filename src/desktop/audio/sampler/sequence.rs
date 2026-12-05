use std::time::Duration;

use rodio::{
    ChannelCount, SampleRate, Source, buffer::SamplesBuffer, nz, source::UniformSourceIterator,
};

use crate::catalog::sampler::{PAD_COUNT, Pattern, STEPS};

use super::MAX_SECONDS;

const RATE: SampleRate = nz!(48_000);
const CHANNELS: ChannelCount = nz!(2);
const SAMPLES_PER_MINUTE: u32 = RATE.get() * 60;

pub(in crate::desktop) struct PatternSource {
    clips: [Option<Box<[f32]>>; PAD_COUNT],
    cursors: [usize; PAD_COUNT],
    pattern: Pattern,
    step: usize,
    next_step: bool,
    clock: u32,
    step_rate: u32,
    right: bool,
}

impl PatternSource {
    pub(in crate::desktop) fn compile(
        pattern: Pattern,
        clips: [Option<SamplesBuffer>; PAD_COUNT],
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
        let mut index = 0;
        let clips = clips.map(|clip| {
            let enabled = used & (1 << index) != 0;
            index += 1;
            clip.filter(|_| enabled).map(|clip| {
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
            pattern,
            step: 0,
            next_step: true,
            // Keep sub-frame remainder across steps and bars. The half-frame
            // starting offset places every event at its nearest sample frame.
            clock: step_rate / 2,
            step_rate,
            right: false,
        })
    }
}

impl Iterator for PatternSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.next_step {
            for (pad, cursor) in self.cursors.iter_mut().enumerate() {
                if self.pattern.steps[self.step] & (1 << pad) != 0 {
                    *cursor = 0;
                }
            }
            self.next_step = false;
        }

        let mut sum = 0.0;
        for (clip, cursor) in self.clips.iter().zip(&mut self.cursors) {
            if let Some(sample) = clip.as_ref().and_then(|clip| clip.get(*cursor)) {
                sum += sample;
                *cursor += 1;
            }
        }

        if self.right {
            self.clock += self.step_rate;
            if self.clock >= SAMPLES_PER_MINUTE {
                self.clock -= SAMPLES_PER_MINUTE;
                self.step = (self.step + 1) % STEPS;
                self.next_step = true;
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

    #[test]
    fn pattern_bar_keeps_sample_time_across_repetitions_and_reaches_master_recording() {
        let mut pattern = Pattern {
            tempo: 137,
            ..Default::default()
        };
        pattern.steps[0] = 1;
        pattern.steps[1] = 2;
        let clips = [
            Some(SamplesBuffer::new(CHANNELS, RATE, [0.5, -0.5])),
            Some(SamplesBuffer::new(CHANNELS, RATE, [0.25, -0.25])),
            None,
            None,
        ];
        let source = PatternSource::compile(pattern, clips).unwrap();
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
        let clips = [
            Some(SamplesBuffer::new(
                CHANNELS,
                RATE,
                std::iter::repeat_n([0.1, -0.1], 9_000)
                    .flatten()
                    .collect::<Vec<_>>(),
            )),
            Some(SamplesBuffer::new(
                CHANNELS,
                RATE,
                std::iter::repeat_n([0.2, -0.2], 8_000)
                    .flatten()
                    .collect::<Vec<_>>(),
            )),
            None,
            None,
        ];
        let samples: Vec<_> = PatternSource::compile(pattern, clips)
            .unwrap()
            .step_by(2)
            .take(96_005)
            .collect();
        assert_eq!(samples[6_000], 0.1);
        assert_eq!(samples[14_999], 0.1);
        assert_eq!(samples[15_000], 0.0);
        assert!((samples[96_000] - 0.3).abs() < 1e-6);
    }
}
