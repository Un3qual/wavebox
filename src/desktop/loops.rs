use gpui::{Context, div, prelude::*, px, rgb};

use crate::{MarkKind, PositionMark, TrackPreparation};

use super::{
    ACCENT, MUTED, PreviewDeck,
    audio::{LoopFrames, PreviewAudio},
    header_button,
    preparation::{SelectAfterSave, position_label},
};

#[derive(Default)]
pub(super) struct LoopEditor {
    selected: Option<usize>,
    start: Option<i64>,
    end: Option<i64>,
}

impl LoopEditor {
    fn endpoints(&self, audio: &PreviewAudio) -> Result<((i64, i64), LoopFrames), &'static str> {
        let (Some(start), Some(end)) = (self.start, self.end) else {
            return Err("Set both In and Out");
        };
        if start < 0 || end <= start || end as u128 > audio.duration_at(audio.frames).as_micros() {
            return Err("Set In before Out, within the track");
        }
        let frames = LoopFrames::new(
            audio.frame_at_us(start),
            audio.frame_at_us(end),
            audio.frames,
        )
        .ok_or("The loop must contain at least one audio frame")?;
        Ok(((start, end), frames))
    }
}

fn store_loop(
    marks: &mut Vec<PositionMark>,
    selected: Option<usize>,
    (start, end): (i64, i64),
) -> Option<usize> {
    if let Some(index) = selected {
        let mark = marks
            .get_mut(index)
            .filter(|mark| mark.kind == MarkKind::Loop)?;
        mark.start_us = start;
        mark.end_us = Some(end);
        return Some(index);
    }
    let index = marks.len();
    marks.push(PositionMark {
        name: String::new(),
        kind: MarkKind::Loop,
        slot: None,
        start_us: start,
        end_us: Some(end),
    });
    Some(index)
}

impl PreviewDeck {
    pub(super) fn reset_loops(&mut self) {
        let index = self.preparation().and_then(|prep| {
            prep.marks
                .iter()
                .position(|mark| mark.kind == MarkKind::Loop)
        });
        self.select_saved_loop(index);
    }

    pub(super) fn select_saved_loop(&mut self, selected: Option<usize>) {
        let endpoints = self.preparation().and_then(|prep| {
            let index = selected?;
            let mark = prep
                .marks
                .get(index)
                .filter(|mark| mark.kind == MarkKind::Loop)?;
            Some((index, mark.start_us, mark.end_us))
        });
        self.editor.loops =
            endpoints.map_or_else(LoopEditor::default, |(index, start, end)| LoopEditor {
                selected: Some(index),
                start: Some(start),
                end,
            });
    }

    fn move_loop_selection(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(prep) = self.preparation() else {
            return;
        };
        let saved: Vec<_> = prep
            .marks
            .iter()
            .enumerate()
            .filter(|(_, mark)| mark.kind == MarkKind::Loop)
            .map(|(index, _)| index)
            .collect();
        if let Some(last) = saved.len().checked_sub(1) {
            let selected = self
                .editor
                .loops
                .selected
                .and_then(|index| saved.iter().position(|&entry| entry == index));
            let position = selected.map_or(if step < 0 { last } else { 0 }, |index| {
                index.saturating_add_signed(step).min(last)
            });
            self.select_saved_loop(Some(saved[position]));
            cx.notify();
        }
    }

    fn set_loop_endpoint(&mut self, start: bool, cx: &mut Context<Self>) {
        let position = self.playhead_us();
        if start {
            self.editor.loops.start = position;
        } else {
            self.editor.loops.end = position;
        }
        cx.notify();
    }

    fn audition_loop(&mut self, cx: &mut Context<Self>) {
        self.finish_wave_for(super::WaveDeck::Preview);
        let Some(loaded) = &self.loaded else {
            return;
        };
        let (_, frames) = match self.editor.loops.endpoints(&loaded.audio) {
            Ok(value) => value,
            Err(error) => {
                self.preparation_notice(error, cx);
                return;
            }
        };
        self.error = self
            .transport
            .audition(frames, &loaded.audio, &mut self.output)
            .err()
            .map(|error| format!("Could not audition loop: {error}"));
        cx.notify();
    }

    pub(super) fn leave_loop(&mut self, cx: &mut Context<Self>) {
        self.finish_wave_for(super::WaveDeck::Preview);
        if let Some(loaded) = &self.loaded {
            self.error = self
                .transport
                .exit_loop(&loaded.audio, &mut self.output)
                .err()
                .map(|error| format!("Could not exit loop: {error}"));
            cx.notify();
        }
    }

    fn save_loop(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        let (endpoints, _) = match self.editor.loops.endpoints(&loaded.audio) {
            Ok(value) => value,
            Err(error) => {
                self.preparation_notice(error, cx);
                return;
            }
        };
        let Some(prep) = self.preparation() else {
            return;
        };
        let mut edited = prep.clone();
        if let Some(index) = store_loop(&mut edited.marks, self.editor.loops.selected, endpoints) {
            self.save_preparation(edited, SelectAfterSave::Loop(Some(index)), cx);
        }
    }

    fn delete_loop(&mut self, cx: &mut Context<Self>) {
        let (Some(prep), Some(index)) = (self.preparation(), self.editor.loops.selected) else {
            return;
        };
        if prep
            .marks
            .get(index)
            .is_some_and(|mark| mark.kind == MarkKind::Loop)
        {
            let mut edited = prep.clone();
            edited.marks.remove(index);
            self.save_preparation(edited, SelectAfterSave::Loop(None), cx);
        }
    }

    pub(super) fn render_loops(
        &self,
        prep: &TrackPreparation,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let draft = &self.editor.loops;
        let saved = prep
            .marks
            .iter()
            .enumerate()
            .filter(|(_, mark)| mark.kind == MarkKind::Loop);
        let count = saved.clone().count();
        let selection = draft.selected.and_then(|index| {
            saved
                .clone()
                .position(|(entry, _)| entry == index)
                .map(|position| (position + 1, &prep.marks[index]))
        });
        let title = selection.map_or_else(
            || "New loop".to_owned(),
            |(number, mark)| {
                if mark.name.is_empty() {
                    format!("Saved loop {number} of {count}")
                } else {
                    format!("{} · {number} of {count}", mark.name)
                }
            },
        );
        let endpoint =
            |position: Option<i64>| position.map_or_else(|| "—".to_owned(), position_label);
        let active = self.transport.loop_frames().is_some();

        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(count > 0, |row| {
                        row.child(header_button("previous-loop", "‹").on_click(
                            self.edit_click(cx, |deck, cx| deck.move_loop_selection(-1, cx)),
                        ))
                        .child(header_button("next-loop", "›").on_click(
                            self.edit_click(cx, |deck, cx| deck.move_loop_selection(1, cx)),
                        ))
                    })
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(title))
                    .when(selection.is_some(), |row| {
                        row.child(
                            header_button("new-loop", "New loop").on_click(self.edit_click(
                                cx,
                                |deck, cx| {
                                    deck.select_saved_loop(None);
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(
                        header_button("set-loop-in", "Set In").on_click(
                            self.edit_click(cx, |deck, cx| deck.set_loop_endpoint(true, cx)),
                        ),
                    )
                    .child(
                        div()
                            .w(px(74.0))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(endpoint(draft.start)),
                    )
                    .child(header_button("set-loop-out", "Set Out").on_click(
                        self.edit_click(cx, |deck, cx| deck.set_loop_endpoint(false, cx)),
                    ))
                    .child(
                        div()
                            .w(px(74.0))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(endpoint(draft.end)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        header_button("audition-loop", "Audition loop")
                            .on_click(self.edit_click(cx, |deck, cx| deck.audition_loop(cx))),
                    )
                    .when(active, |row| {
                        row.child(
                            header_button("exit-loop", "Exit loop")
                                .text_color(rgb(ACCENT))
                                .on_click(self.edit_click(cx, |deck, cx| deck.leave_loop(cx))),
                        )
                    })
                    .child(div().flex_1())
                    .when(selection.is_some(), |row| {
                        row.child(
                            header_button("delete-loop", "Delete loop")
                                .on_click(self.edit_click(cx, |deck, cx| deck.delete_loop(cx))),
                        )
                    })
                    .child(
                        header_button("save-loop", "Save loop")
                            .on_click(self.edit_click(cx, |deck, cx| deck.save_loop(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_loop_replacement_keeps_its_slot_and_other_marks() {
        let mut marks = Vec::new();
        let first = store_loop(&mut marks, None, (0, 1_000_000)).unwrap();
        marks[first].slot = Some(3);
        let other = store_loop(&mut marks, None, (2_000_000, 3_000_000)).unwrap();
        assert_eq!(
            store_loop(&mut marks, Some(first), (125_000, 1_250_000)),
            Some(first)
        );
        assert_eq!(marks[first].slot, Some(3));
        assert_eq!(marks[first].end_us, Some(1_250_000));
        assert_eq!(marks[other].start_us, 2_000_000);
    }

    #[test]
    fn only_ranges_inside_the_track_can_be_auditioned() {
        let audio = PreviewAudio::fixture(110);
        let mut draft = LoopEditor::default();
        assert!(draft.endpoints(&audio).is_err());
        draft.start = Some(2_000_000);
        draft.end = Some(1_000_000);
        assert!(draft.endpoints(&audio).is_err());
        draft.end = Some(99_000_000);
        assert!(draft.endpoints(&audio).is_err());
        draft.end = Some(3_000_000);
        assert_eq!(
            draft.endpoints(&audio).unwrap().1.end,
            audio.frame_at_us(3_000_000)
        );
    }
}
