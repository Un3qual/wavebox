use gpui::{App, ClickEvent, Context, Div, Stateful, Window, div, prelude::*, px, rgb};

use crate::{MarkKind, PositionMark, PreparationEdit, save_track_preparation};

#[cfg(target_os = "macos")]
use super::Performance;
use super::{Channel, Side, pads::PadMode};
use crate::desktop::{
    ACCENT, Icon, LINE, LoadedTrack, MUTED, PreviewDeck, SELECTED, TrackId, WARNING,
    audio::{AudioOutput, LoopFrames},
    header_button, icon_button,
    preparation::HOT_SLOTS,
    wave_pointer::WaveDeck,
};

const LOOP_COLOR: u32 = 0xceced4;

enum HotPad {
    Empty,
    Assigned(HotMark),
    Unavailable,
}

enum HotMark {
    Cue(usize),
    Loop(LoopFrames),
}

fn loop_range(loaded: &LoadedTrack, mark: &PositionMark) -> Option<LoopFrames> {
    if mark.kind != MarkKind::Loop {
        return None;
    }
    LoopFrames::from_us(&loaded.audio, mark.start_us, mark.end_us?).ok()
}

fn marks(loaded: &LoadedTrack) -> &[PositionMark] {
    loaded.preparation.as_ref().map_or(&[], |prep| &prep.marks)
}

fn saved_loops(loaded: &LoadedTrack) -> impl Iterator<Item = (&PositionMark, LoopFrames)> {
    marks(loaded)
        .iter()
        .filter_map(|mark| Some((mark, loop_range(loaded, mark)?)))
}

fn hot_pad(loaded: &LoadedTrack, slot: usize) -> HotPad {
    let mut assigned = marks(loaded)
        .iter()
        .filter(|mark| mark.slot == Some(slot as i64))
        .peekable();
    if assigned.peek().is_none() {
        return HotPad::Empty;
    }
    assigned
        .find_map(|mark| match mark.kind {
            MarkKind::Cue if mark.start_us >= 0 => {
                let frame = loaded.audio.frame_at_us(mark.start_us);
                (frame < loaded.audio.frames).then_some(HotMark::Cue(frame))
            }
            MarkKind::Loop => loop_range(loaded, mark).map(HotMark::Loop),
            MarkKind::Cue => None,
        })
        .map_or(HotPad::Unavailable, HotPad::Assigned)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum MemoryStep {
    Previous,
    Next,
}

impl Channel {
    pub(super) fn keyboard_hot_cue(&self, loaded: &LoadedTrack) -> Option<usize> {
        let assigned = |slot| matches!(hot_pad(loaded, slot), HotPad::Assigned(HotMark::Cue(_)));
        self.keyboard_cue
            .filter(|&slot| assigned(slot))
            .or_else(|| (0..HOT_SLOTS.len()).find(|&slot| assigned(slot)))
    }

    fn memory_cue_target(&self, step: MemoryStep) -> Option<usize> {
        let loaded = self.loaded.as_ref()?;
        let frame = self.transport.frame();
        // Browse from the last recalled cue while the playhead is near it, so
        // consecutive button presses can step through cues during playback.
        let reference = self
            .recalled_memory_cue
            .filter(|&cue| {
                self.transport.is_playing()
                    && frame.abs_diff(cue) <= loaded.audio.sample_rate.get() as usize / 4
            })
            .unwrap_or(frame);
        let frames = marks(loaded)
            .iter()
            .filter(|mark| mark.kind == MarkKind::Cue && mark.slot.is_none() && mark.start_us >= 0)
            .map(|mark| loaded.audio.frame_at_us(mark.start_us))
            .filter(|&frame| frame < loaded.audio.frames);
        match step {
            MemoryStep::Previous => frames.filter(|&frame| frame < reference).max(),
            MemoryStep::Next => frames.filter(|&frame| frame > reference).min(),
        }
    }

    fn recall_memory_cue(
        &mut self,
        step: MemoryStep,
        output: &mut AudioOutput,
    ) -> Result<(), String> {
        if let Some(loaded) = self.loaded.as_ref().filter(|_| self.load.is_none())
            && let Some(frame) = self.memory_cue_target(step)
        {
            self.transport
                .beat_jump(frame, None, &loaded.audio, output)
                .map_err(|error| format!("Could not recall memory cue: {error}"))?;
            self.recalled_memory_cue = Some(frame);
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Performance {
    pub(in crate::desktop) fn midi_feedback_state(
        &self,
        action: crate::desktop::midi::Action,
    ) -> bool {
        use crate::desktop::midi::Action;

        match action {
            Action::Play(side) => {
                self.layout.enables(side) && self.channels[side as usize].transport.is_playing()
            }
            Action::DeckCue(side) => self.deck_cue_lit(side),
            Action::Load(side) => {
                let channel = &self.channels[side as usize];
                self.layout.enables(side) && channel.load.is_none() && channel.loaded.is_some()
            }
            Action::HotCue(side, slot) => {
                let channel = &self.channels[side as usize];
                self.layout.enables(side)
                    && channel.load.is_none()
                    && channel.loaded.as_ref().is_some_and(|loaded| {
                        matches!(hot_pad(loaded, usize::from(slot)), HotPad::Assigned(_))
                    })
            }
            Action::Sync(side) => self.layout.enables(side) && self.following(side),
            Action::Master(side) => self.layout.enables(side) && self.sync_master == Some(side),
            Action::SetPadMode(side, mode) => {
                self.layout.enables(side) && self.channels[side as usize].pad_mode == mode
            }
            _ => false,
        }
    }
}

impl PreviewDeck {
    pub(super) fn recall_memory_cue(
        &mut self,
        side: Side,
        step: MemoryStep,
        cx: &mut Context<Self>,
    ) {
        let channel = &self.performance.channels[side as usize];
        if !self.performance.active
            || !self.performance.layout.enables(side)
            || channel.load.is_some()
            || channel.memory_cue_target(step).is_none()
        {
            return;
        }
        self.performance.handoff_automix();
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.target = side;
        let channel = &mut self.performance.channels[side as usize];
        channel.error = channel.recall_memory_cue(step, &mut self.output).err();
        if channel.error.is_none() {
            self.performance.output_error = None;
        }
        cx.notify();
    }

    pub(super) fn trigger_performance_hot_pad(
        &mut self,
        side: Side,
        slot: usize,
        create_empty: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.performance.active
            || !self.performance.layout.enables(side)
            || slot >= HOT_SLOTS.len()
        {
            return;
        }
        let channel = &self.performance.channels[side as usize];
        let Some(loaded) = channel.loaded.as_ref().filter(|_| channel.load.is_none()) else {
            return;
        };
        let pad = hot_pad(loaded, slot);
        if !create_empty && !matches!(pad, HotPad::Assigned(_)) {
            return;
        }
        self.performance.select_deck(side);
        let mark = match pad {
            HotPad::Empty => {
                self.set_performance_hot_cue(side, slot, cx);
                return;
            }
            HotPad::Unavailable => {
                self.performance.channels[side as usize].error = Some(format!(
                    "Hot cue {} is outside this track or has an invalid loop range",
                    HOT_SLOTS[slot]
                ));
                cx.notify();
                return;
            }
            HotPad::Assigned(mark) => mark,
        };
        self.launch_performance_hot_mark(side, mark, None, cx);
    }

    pub(super) fn trigger_keyboard_note(&mut self, side: Side, shift: i8, cx: &mut Context<Self>) {
        let channel = &self.performance.channels[side as usize];
        let Some(loaded) = channel.loaded.as_ref().filter(|_| channel.load.is_none()) else {
            return;
        };
        let Some(slot) = channel.keyboard_hot_cue(loaded) else {
            return;
        };
        if let HotPad::Assigned(mark @ HotMark::Cue(_)) = hot_pad(loaded, slot) {
            self.performance.select_deck(side);
            self.launch_performance_hot_mark(side, mark, Some(shift), cx);
        }
    }

    fn launch_performance_hot_mark(
        &mut self,
        side: Side,
        mark: HotMark,
        shift: Option<i8>,
        cx: &mut Context<Self>,
    ) {
        self.performance.handoff_automix();
        self.finish_wave_for(WaveDeck::Performance(side));
        let channel = &mut self.performance.channels[side as usize];
        if let Some(loaded) = &channel.loaded {
            if let Some(shift) = shift {
                channel.transport.set_key_shift(Some(shift));
            }
            let result = match mark {
                HotMark::Cue(frame) => {
                    channel
                        .transport
                        .launch(frame, &loaded.audio, &mut self.output)
                }
                HotMark::Loop(range) => {
                    channel
                        .transport
                        .audition(range, &loaded.audio, &mut self.output)
                }
            };
            if result.is_ok() {
                self.performance.output_error = None;
            }
            channel.error = result
                .err()
                .map(|error| format!("Could not launch hot cue: {error}"));
        }
        cx.notify();
    }

    fn set_performance_hot_cue(&mut self, side: Side, slot: usize, cx: &mut Context<Self>) {
        if self.editor.saving {
            return;
        }
        let channel = &mut self.performance.channels[side as usize];
        let Some(loaded) = &channel.loaded else {
            return;
        };
        let audio = &loaded.audio;
        let frame = channel.transport.frame().min(audio.frames - 1);
        let position_us = audio.duration_at(frame).as_micros() as i64;
        let position_us = if channel.quantize && self.preferences.hot_cue_snap() {
            let grid = crate::desktop::beatgrid::BeatGrid(super::beats::grid(loaded));
            let at = position_us as f64;
            [grid.at_or_before(at), grid.next(at)]
                .into_iter()
                .flatten()
                .filter(|&beat| {
                    beat >= 0.0 && audio.frame_at_us(beat.round() as i64) < audio.frames
                })
                .min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()))
                .map_or(position_us, |beat| beat.round() as i64)
        } else {
            position_us
        };
        let track_id = loaded.track.id;
        channel.error = None;
        let TrackId::Catalog(id) = track_id else {
            let mut preparation = loaded.preparation.as_deref().cloned().unwrap_or_default();
            preparation
                .marks
                .push(PositionMark::hot_cue(slot, position_us));
            self.performance.refresh_preparation(track_id, &preparation);
            cx.notify();
            return;
        };
        let catalog = self.library.path.clone();
        self.editor.saving = true;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    save_track_preparation(
                        &catalog,
                        id,
                        PreparationEdit::AddHotCue { slot, position_us },
                    )
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.editor.saving = false;
                match result {
                    Ok(preparation) => deck.show_saved_preparation(id, preparation, cx),
                    Err(error) => {
                        let channel = &mut deck.performance.channels[side as usize];
                        if channel
                            .loaded
                            .as_ref()
                            .is_some_and(|loaded| loaded.track.id == track_id)
                        {
                            channel.error = Some(format!("Could not save hot cue: {error}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn step_saved_loop(&mut self, side: Side, step: isize, cx: &mut Context<Self>) {
        let channel = &mut self.performance.channels[side as usize];
        if let Some(loaded) = channel.loaded.as_ref().filter(|_| channel.load.is_none()) {
            let last = saved_loops(loaded).count().saturating_sub(1);
            channel.selected_loop = channel
                .selected_loop
                .min(last)
                .saturating_add_signed(step)
                .min(last);
            self.performance.target = side;
            cx.notify();
        }
    }

    fn engage_saved_loop(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.performance.active {
            return;
        }
        let channel = &self.performance.channels[side as usize];
        let Some(range) = channel
            .loaded
            .as_ref()
            .filter(|_| channel.load.is_none())
            .and_then(|loaded| {
                let last = saved_loops(loaded).count().checked_sub(1)?;
                saved_loops(loaded)
                    .nth(channel.selected_loop.min(last))
                    .map(|(_, range)| range)
            })
        else {
            return;
        };
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.target = side;
        let channel = &mut self.performance.channels[side as usize];
        if let Some(loaded) = &channel.loaded {
            let result = channel
                .transport
                .engage_loop(range, &loaded.audio, &mut self.output);
            if result.is_ok() {
                self.performance.output_error = None;
            }
            channel.error = result
                .err()
                .map(|error| format!("Could not engage loop: {error}"));
        }
        cx.notify();
    }

    pub(in crate::desktop) fn toggle_performance_loop_at(
        &mut self,
        side: Side,
        cx: &mut Context<Self>,
    ) {
        if self.performance.active {
            if self.performance.channels[side as usize]
                .transport
                .loop_frames()
                .is_some()
            {
                self.exit_performance_loop(side, cx);
            } else {
                self.engage_saved_loop(side, cx);
            }
        }
    }

    pub(super) fn render_performance_marks(
        &self,
        side: Side,
        loaded: &LoadedTrack,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let track_id = loaded.track.id;
        let hot_cues = channel.pad_mode == PadMode::HotCues;
        let can_launch = channel.load.is_none();
        let active = channel.transport.loop_frames();
        let count = saved_loops(loaded).count();
        let index = channel.selected_loop.min(count.saturating_sub(1));
        let selection = saved_loops(loaded).nth(index);
        let loop_label = selection.map_or_else(
            || "No loops".to_owned(),
            |(mark, _)| {
                if mark.name.trim().is_empty() {
                    format!("Loop {} / {count}", index + 1)
                } else {
                    format!("{} · {} / {count}", mark.name, index + 1)
                }
            },
        );
        let can_engage = can_launch && selection.is_some_and(|(_, range)| Some(range) != active);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.render_pad_modes(side, cx))
            .when(hot_cues, |panel| {
                panel.child(div().flex().items_center().gap_1().children(
                    HOT_SLOTS.into_iter().enumerate().map(|(slot, label)| {
                        let pad = hot_pad(loaded, slot);
                        let enabled =
                            can_launch && (!matches!(pad, HotPad::Empty) || !self.editor.saving);
                        let assigned = matches!(&pad, HotPad::Assigned(_));
                        let is_loop = matches!(&pad, HotPad::Assigned(HotMark::Loop(_)));
                        let (label, color) = match pad {
                            HotPad::Assigned(HotMark::Cue(_)) => (label.to_owned(), ACCENT),
                            HotPad::Assigned(HotMark::Loop(_)) => (label.to_owned(), LOOP_COLOR),
                            HotPad::Empty => (format!("{label}+"), MUTED),
                            HotPad::Unavailable => (format!("{label}!"), WARNING),
                        };
                        let color = if can_launch { color } else { MUTED };
                        div()
                            .id(("hot-pad", slot))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(40.0))
                            .h_7()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(if is_loop { LOOP_COLOR } else { LINE }))
                            .when(assigned, |pad| pad.bg(rgb(SELECTED)))
                            .text_xs()
                            .text_color(rgb(color))
                            .child(label)
                            .when(enabled, |pad| {
                                pad.cursor_pointer()
                                    .hover(|pad| pad.border_color(rgb(color)))
                                    .on_click(cx.listener(move |deck, _, window, cx| {
                                        if deck.performance.channels[side as usize]
                                            .loaded
                                            .as_ref()
                                            .is_some_and(|loaded| loaded.track.id == track_id)
                                        {
                                            deck.table_focus.focus(window);
                                            deck.trigger_performance_pad(side, slot, cx);
                                        }
                                    }))
                            })
                    }),
                ))
            })
            .when(channel.pad_mode == PadMode::PadFx, |panel| {
                panel.child(self.render_fx_pads(side, loaded, cx))
            })
            .when(channel.pad_mode == PadMode::Slicer, |panel| {
                panel.child(self.render_slicer_pads(side, loaded, cx))
            })
            .when(channel.pad_mode == PadMode::Keyboard, |panel| {
                let selected = channel.keyboard_hot_cue(loaded);
                let chooser =
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().text_xs().text_color(rgb(MUTED)).child(
                            if selected.is_some() {
                                "Source cue"
                            } else {
                                "Set a hot cue to use Keyboard"
                            },
                        ))
                        .children(
                            HOT_SLOTS
                                .into_iter()
                                .enumerate()
                                .filter_map(|(slot, label)| {
                                    if !matches!(
                                        hot_pad(loaded, slot),
                                        HotPad::Assigned(HotMark::Cue(_))
                                    ) {
                                        return None;
                                    }
                                    Some(
                                        header_button(("keyboard-hot-cue", slot), label)
                                            .h_5()
                                            .text_xs()
                                            .when(selected == Some(slot), |button| {
                                                button.bg(rgb(SELECTED))
                                            })
                                            .when(can_launch, |button| {
                                                button.on_click(cx.listener(
                                                    move |deck, _, window, cx| {
                                                        let channel =
                                                            &mut deck.performance.channels
                                                                [side as usize];
                                                        if channel.load.is_none()
                                                            && channel.loaded.as_ref().is_some_and(
                                                                |loaded| {
                                                                    loaded.track.id == track_id
                                                                        && matches!(
                                                                            hot_pad(loaded, slot),
                                                                            HotPad::Assigned(
                                                                                HotMark::Cue(_)
                                                                            )
                                                                        )
                                                                },
                                                            )
                                                        {
                                                            channel.keyboard_cue = Some(slot);
                                                            deck.performance.select_deck(side);
                                                            deck.table_focus.focus(window);
                                                            cx.notify();
                                                        }
                                                    },
                                                ))
                                            }),
                                    )
                                }),
                        );
                panel
                    .child(chooser)
                    .child(self.render_assigned_pads(side, loaded, cx))
            })
            .when(
                matches!(
                    channel.pad_mode,
                    PadMode::BeatJump | PadMode::BeatLoop | PadMode::KeyShift
                ),
                |panel| panel.child(self.render_assigned_pads(side, loaded, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(loop_button(
                        "perf-previous-loop",
                        Icon::Previous,
                        "Previous saved loop",
                        can_launch && index > 0,
                        cx.listener(move |deck, _, window, cx| {
                            deck.table_focus.focus(window);
                            deck.step_saved_loop(side, -1, cx);
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(loop_label),
                    )
                    .child(loop_button(
                        "perf-next-loop",
                        Icon::Next,
                        "Next saved loop",
                        can_launch && index + 1 < count,
                        cx.listener(move |deck, _, window, cx| {
                            deck.table_focus.focus(window);
                            deck.step_saved_loop(side, 1, cx);
                        }),
                    ))
                    .child(loop_button(
                        "perf-engage-loop",
                        Icon::Loop,
                        "Engage saved loop",
                        can_engage,
                        cx.listener(move |deck, _, window, cx| {
                            deck.table_focus.focus(window);
                            deck.engage_saved_loop(side, cx);
                        }),
                    ))
                    .child(
                        div()
                            .ml_1()
                            .pl_2()
                            .border_l_1()
                            .border_color(rgb(LINE))
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Memory"),
                    )
                    .children(
                        [
                            (
                                "perf-previous-memory",
                                Icon::Previous,
                                "Previous memory cue",
                                MemoryStep::Previous,
                            ),
                            (
                                "perf-next-memory",
                                Icon::Next,
                                "Next memory cue",
                                MemoryStep::Next,
                            ),
                        ]
                        .into_iter()
                        .map(|(id, icon, label, step)| {
                            loop_button(
                                id,
                                icon,
                                label,
                                can_launch && channel.memory_cue_target(step).is_some(),
                                cx.listener(move |deck, _, window, cx| {
                                    deck.table_focus.focus(window);
                                    deck.recall_memory_cue(side, step, cx);
                                }),
                            )
                        }),
                    ),
            )
    }
}

pub(super) fn loop_button(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let button = icon_button(id, glyph, label).h_6().w_5();
    if enabled {
        button.on_click(handler)
    } else {
        button.opacity(0.45).cursor_default()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::{
        TrackPreparation,
        desktop::{TrackRow, audio::PreviewAudio},
        fixture::FIXTURE_TRACKS,
    };

    use super::*;

    #[test]
    fn performance_memory_cue_recall_uses_time_order_and_preserves_play_state() {
        use rodio::nz;

        let memory = |start_us| PositionMark {
            name: String::new(),
            kind: MarkKind::Cue,
            slot: None,
            start_us,
            end_us: None,
            color: None,
        };
        let mut channel = Channel {
            loaded: Some(LoadedTrack {
                track: TrackRow::fixture(FIXTURE_TRACKS[0]),
                audio: PreviewAudio::fixture(110),
                preparation: Some(Arc::new(TrackPreparation {
                    marks: vec![
                        memory(800_000),
                        memory(100_000),
                        PositionMark::hot_cue(0, 40_000),
                        memory(200_000),
                        memory(i64::MAX),
                    ],
                    ..TrackPreparation::default()
                })),
            }),
            transport: crate::desktop::audio::Transport::default(),
            ..Default::default()
        };
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        channel
            .recall_memory_cue(MemoryStep::Next, &mut output)
            .unwrap();
        assert_eq!(channel.transport.frame(), 4_410);
        assert!(!channel.transport.is_playing());
        channel
            .recall_memory_cue(MemoryStep::Next, &mut output)
            .unwrap();
        assert_eq!(channel.transport.frame(), 8_820);
        channel
            .transport
            .toggle(&channel.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        assert_eq!(samples.by_ref().take(12).count(), 12);
        channel
            .recall_memory_cue(MemoryStep::Previous, &mut output)
            .unwrap();
        assert_eq!(channel.transport.frame(), 4_410);
        assert!(channel.transport.is_playing());
        assert!(channel.memory_cue_target(MemoryStep::Previous).is_none());
    }

    #[test]
    fn pads_resolve_saved_cue_and_hot_loop_without_exposing_invalid_marks() {
        let mark = |kind, slot, start_us, end_us| PositionMark {
            name: String::new(),
            kind,
            slot,
            start_us,
            end_us,
            color: None,
        };
        let loaded = LoadedTrack {
            track: TrackRow::fixture(FIXTURE_TRACKS[0]),
            audio: PreviewAudio::fixture(FIXTURE_TRACKS[0].tone_hz),
            preparation: Some(Arc::new(TrackPreparation {
                marks: vec![
                    mark(MarkKind::Cue, Some(0), 100_000, None),
                    mark(MarkKind::Loop, None, 250_000, Some(300_000)),
                    mark(MarkKind::Loop, Some(2), 500_000, Some(700_000)),
                    mark(MarkKind::Loop, Some(3), 800_000, Some(800_000)),
                    mark(MarkKind::Cue, Some(4), i64::MAX, None),
                ],
                ..TrackPreparation::default()
            })),
        };
        let at = |micros| loaded.audio.frame_at_us(micros);
        assert!(
            matches!(hot_pad(&loaded, 0), HotPad::Assigned(HotMark::Cue(frame)) if frame == at(100_000))
        );
        assert!(matches!(hot_pad(&loaded, 1), HotPad::Empty));
        assert!(
            matches!(hot_pad(&loaded, 2), HotPad::Assigned(HotMark::Loop(range))
            if (range.start, range.end) == (at(500_000), at(700_000)))
        );
        assert!(matches!(hot_pad(&loaded, 3), HotPad::Unavailable));
        assert!(matches!(hot_pad(&loaded, 4), HotPad::Unavailable));
        assert_eq!(saved_loops(&loaded).count(), 2);
    }
}
