use std::{sync::Arc, time::Instant};

use gpui::{Context, IntoElement, Task, div, prelude::*, rgb};
use rodio::Player;

use crate::catalog::sampler::{
    MAX_STEPS, MAX_TEMPO, MIN_TEMPO, PATTERN_SLOTS, Pattern, read_pattern, save_pattern,
};

use super::{
    super::super::audio::sampler::{
        play_source,
        sequence::{PatternPlayback, PatternSource},
    },
    MUTED, PreviewDeck, SELECTED, WARNING, header_button, pad_button,
};

#[derive(Default)]
enum Record {
    #[default]
    Idle,
    Armed,
    Capturing(Instant),
    Overdub,
}

#[derive(Default)]
pub(super) struct Sequencer {
    open: bool,
    pattern: Pattern,
    record: Record,
    slot: usize,
    catalog_busy: bool,
    preparing: Option<Task<()>>,
    generation: usize,
    voice: Option<Player>,
    controls: Option<Arc<PatternPlayback>>,
    message: Option<String>,
}

impl Sequencer {
    pub(super) fn recording(&self) -> bool {
        !matches!(self.record, Record::Idle)
    }

    pub(super) fn playing(&self) -> bool {
        self.voice.is_some() || self.preparing.is_some()
    }

    pub(super) fn tick(&mut self, now: Instant) -> bool {
        if let Record::Capturing(start) = self.record
            && self
                .pattern
                .step_at(now.saturating_duration_since(start))
                .is_none()
        {
            self.record = Record::Idle;
            return true;
        }
        false
    }

    pub(super) fn hit(&mut self, pad: usize, now: Instant) {
        let start = match self.record {
            Record::Idle => return,
            Record::Overdub => {
                if let Some(controls) = &self.controls {
                    let step = controls.nearest_step();
                    self.pattern.steps[step] |= 1 << pad;
                    controls.add_hit(step, pad);
                }
                return;
            }
            Record::Armed => {
                self.pattern.steps = [0; MAX_STEPS];
                self.record = Record::Capturing(now);
                now
            }
            Record::Capturing(start) => start,
        };
        if let Some(step) = self.pattern.step_at(now.saturating_duration_since(start)) {
            self.pattern.steps[step] |= 1 << pad;
        } else {
            self.record = Record::Idle;
        }
    }

    fn stop_playback(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.preparing = None;
        self.controls = None;
        if matches!(self.record, Record::Overdub) {
            self.record = Record::Idle;
        }
        if let Some(voice) = self.voice.take() {
            voice.stop();
        }
    }

    pub(super) fn park(&mut self) {
        self.stop_playback();
        self.record = Record::Idle;
    }

    pub(super) fn set_level(&self, level: f32) {
        if let Some(voice) = &self.voice {
            voice.set_volume(level);
        }
    }

    pub(super) fn set_pad_gain(&self, pad: usize, gain: f32) {
        if let Some(controls) = &self.controls {
            controls.set_gain(pad, gain);
        }
    }
}

impl PreviewDeck {
    fn toggle_pattern_playback(&mut self, cx: &mut Context<Self>) {
        let sampler = &mut self.performance.sampler;
        let ready = sampler.ready();
        let sequence = &mut sampler.sequence;
        if sequence.playing() {
            sequence.stop_playback();
            cx.notify();
            return;
        }
        if !ready || sequence.recording() || sequence.catalog_busy {
            return;
        }
        let clips = std::array::from_fn(|i| {
            sampler.pads[i]
                .assignment
                .as_ref()?
                .clip
                .as_ref()
                .ok()
                .cloned()
        });
        let pattern = sequence.pattern;
        let gains = std::array::from_fn(|index| sampler.pads[index].gain());
        sequence.generation = sequence.generation.wrapping_add(1);
        let generation = sequence.generation;
        sequence.message = None;
        sequence.preparing = Some(cx.spawn(async move |view, cx| {
            let compiled = cx
                .background_executor()
                .spawn(async move { PatternSource::compile(pattern, clips, gains) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let sampler = &mut deck.performance.sampler;
                let sequence = &mut sampler.sequence;
                if sequence.generation != generation {
                    return;
                }
                sequence.preparing = None;
                let result = compiled.map_err(str::to_owned).and_then(|source| {
                    let controls = source.controls();
                    for (index, pad) in sampler.pads.iter().enumerate() {
                        controls.set_gain(index, pad.gain());
                    }
                    play_source(source, &mut deck.output, sampler.level)
                        .map(|voice| (voice, controls))
                        .map_err(|error| format!("Pattern playback failed: {error}"))
                });
                match result {
                    Ok((voice, controls)) => {
                        sequence.voice = Some(voice);
                        sequence.controls = Some(controls);
                        deck.performance.output_error = None;
                    }
                    Err(error) => sequence.message = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn toggle_pattern_capture(&mut self, cx: &mut Context<Self>) {
        if !self.performance.sampler.ready() {
            return;
        }
        let sequence = &mut self.performance.sampler.sequence;
        if sequence.catalog_busy || sequence.preparing.is_some() {
            return;
        }
        sequence.record = if sequence.recording() {
            Record::Idle
        } else if sequence.voice.is_some() {
            Record::Overdub
        } else {
            Record::Armed
        };
        sequence.message = None;
        cx.notify();
    }

    fn cycle_pattern_bars(&mut self, cx: &mut Context<Self>) {
        let sequence = &mut self.performance.sampler.sequence;
        if sequence.recording() || sequence.playing() || sequence.catalog_busy {
            return;
        }
        sequence.pattern.bars = match sequence.pattern.bars {
            1 => 2,
            2 => 4,
            _ => 1,
        };
        let steps = sequence.pattern.step_count();
        sequence.pattern.steps[steps..].fill(0);
        cx.notify();
    }

    fn edit_pattern_tempo(&mut self, delta: i16, cx: &mut Context<Self>) {
        let sequence = &mut self.performance.sampler.sequence;
        if sequence.recording() || sequence.playing() || sequence.catalog_busy {
            return;
        }
        sequence.pattern.tempo = sequence
            .pattern
            .tempo
            .saturating_add_signed(delta)
            .clamp(MIN_TEMPO, MAX_TEMPO);
        cx.notify();
    }

    fn access_pattern(&mut self, save: bool, cx: &mut Context<Self>) {
        let sequence = &mut self.performance.sampler.sequence;
        if sequence.recording() || sequence.playing() || sequence.catalog_busy {
            return;
        }
        let catalog = self.library.path.clone();
        let slot = sequence.slot;
        let pattern = sequence.pattern;
        sequence.catalog_busy = true;
        sequence.message = None;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if save {
                        save_pattern(&catalog, slot, pattern).map(|()| Some(pattern))
                    } else {
                        read_pattern(&catalog, slot)
                    }
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let sequence = &mut deck.performance.sampler.sequence;
                sequence.catalog_busy = false;
                sequence.message = Some(match result {
                    Ok(Some(pattern)) => {
                        sequence.pattern = pattern;
                        if save {
                            format!("Saved pattern {}", slot + 1)
                        } else {
                            format!("Recalled pattern {}", slot + 1)
                        }
                    }
                    Ok(None) => format!("Pattern {} is empty", slot + 1),
                    Err(error) => format!("Could not access pattern {}: {error}", slot + 1),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_sequence(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sampler = &self.performance.sampler;
        let sequence = &sampler.sequence;
        let recording = sequence.recording();
        let playing = sequence.playing();
        let used = sequence.pattern.steps.iter().any(|&step| step != 0);
        let editable = !recording && !playing && !sequence.catalog_busy;
        let status = match sequence.record {
            Record::Armed => Some("Tap a pad to start recording"),
            Record::Capturing(_) => Some("Recording pattern"),
            Record::Overdub => Some("Overdubbing"),
            Record::Idle if sequence.preparing.is_some() => Some("Preparing pattern…"),
            Record::Idle if playing => Some("Playing pattern"),
            Record::Idle if sequence.catalog_busy => Some("Opening pattern slot…"),
            Record::Idle => sequence.message.as_deref(),
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(
                        header_button(
                            "sampler-sequence",
                            if playing {
                                "Sequence · Playing"
                            } else if recording {
                                "Sequence · Recording"
                            } else {
                                "Sequence"
                            },
                        )
                        .h_6()
                        .text_xs()
                        .when(sequence.open, |button| button.bg(rgb(SELECTED)))
                        .on_click(cx.listener(|deck, _, _, cx| {
                            let sequence = &mut deck.performance.sampler.sequence;
                            sequence.open = !sequence.open;
                            cx.notify();
                        })),
                    )
                    .when(sequence.open, |row| {
                        row.child(pad_button(
                            "pattern-tempo-down",
                            "−",
                            "Lower pattern tempo by 1 BPM",
                            editable && sequence.pattern.tempo > MIN_TEMPO,
                            |deck, cx| deck.edit_pattern_tempo(-1, cx),
                            cx,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(format!("{} BPM", sequence.pattern.tempo)),
                        )
                        .child(pad_button(
                            "pattern-tempo-up",
                            "+",
                            "Raise pattern tempo by 1 BPM",
                            editable && sequence.pattern.tempo < MAX_TEMPO,
                            |deck, cx| deck.edit_pattern_tempo(1, cx),
                            cx,
                        ))
                        .child(pad_button(
                            "pattern-record",
                            if recording { "Finish" } else if playing { "Overdub" } else { "Record" },
                            "Record pad hits on the sixteenth-note grid. During playback, add hits to the current pattern.",
                            sampler.ready() && !sequence.catalog_busy && sequence.preparing.is_none(),
                            |deck, cx| deck.toggle_pattern_capture(cx),
                            cx,
                        ))
                        .child(pad_button(
                            "pattern-play",
                            if playing { "Stop" } else { "Play" },
                            "Loop the current pattern using pads in the active bank",
                            playing || (sampler.ready() && used && editable),
                            |deck, cx| deck.toggle_pattern_playback(cx),
                            cx,
                        ))
                        .child(pad_button("pattern-length", format!("{} bar{}", sequence.pattern.bars, if sequence.pattern.bars == 1 { "" } else { "s" }), "Cycle sequence length between one, two, and four bars", editable, |deck, cx| deck.cycle_pattern_bars(cx), cx))
                        .when_some(
                            status.map(str::to_owned),
                            |row, status| {
                                row.child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(rgb(WARNING))
                                        .child(status),
                                )
                            },
                        )
                    }),
            )
            .when(sequence.open, |panel| {
                let slots = [
                    ("pattern-slot-one", "1"),
                    ("pattern-slot-two", "2"),
                    ("pattern-slot-three", "3"),
                    ("pattern-slot-four", "4"),
                ];
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().text_xs().text_color(rgb(MUTED)).child("Pattern slot"))
                        .children(slots.into_iter().take(PATTERN_SLOTS).enumerate().map(
                            |(slot, (id, label))| {
                                header_button(id, label)
                                    .h_6()
                                    .px_2()
                                    .text_xs()
                                    .when(slot == sequence.slot, |button| button.bg(rgb(SELECTED)))
                                    .when(editable, |button| {
                                        button.on_click(cx.listener(move |deck, _, _, cx| {
                                            deck.performance.sampler.sequence.slot = slot;
                                            cx.notify();
                                        }))
                                    })
                            },
                        ))
                        .child(pad_button(
                            "pattern-save",
                            "Save",
                            "Save the pattern to this catalog slot",
                            editable && used,
                            |deck, cx| deck.access_pattern(true, cx),
                            cx,
                        ))
                        .child(pad_button(
                            "pattern-recall",
                            "Recall",
                            "Recall the pattern in this catalog slot",
                            editable,
                            |deck, cx| deck.access_pattern(false, cx),
                            cx,
                        ))
                        .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                                "{} hits",
                                sequence
                                    .pattern
                                    .steps
                                    .iter()
                                    .map(|step| step.count_ones())
                                    .sum::<u32>()
                            ))),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn recording_anchors_the_first_tap_and_quantizes_a_fixed_bar() {
        let mut sequence = Sequencer {
            record: Record::Armed,
            ..Default::default()
        };
        let start = Instant::now();
        sequence.hit(0, start);
        sequence.hit(1, start + Duration::from_millis(181));
        sequence.hit(2, start + Duration::from_millis(190));
        sequence.hit(3, start + Duration::from_millis(1999));
        assert!(sequence.tick(start + Duration::from_secs(2)));
        sequence.hit(0, start + Duration::from_millis(2050));
        assert_eq!(sequence.pattern.steps[0], 0b0001);
        assert_eq!(sequence.pattern.steps[1], 0b0010);
        assert_eq!(sequence.pattern.steps[2], 0b0100);
        assert_eq!(sequence.pattern.steps[15], 0b1000);
        assert_eq!(
            sequence
                .pattern
                .steps
                .iter()
                .map(|hit| hit.count_ones())
                .sum::<u32>(),
            4
        );
    }
}
