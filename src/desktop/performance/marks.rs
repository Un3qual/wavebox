use gpui::{App, ClickEvent, Context, Div, Stateful, Window, div, prelude::*, px, rgb};

use crate::{MarkKind, PositionMark};

use super::Side;
use crate::desktop::{
    ACCENT, LINE, LoadedTrack, MUTED, PreviewDeck, audio::LoopFrames, header_button,
    preparation::HOT_SLOTS, wave_pointer::WaveDeck,
};

const LOOP_COLOR: u32 = 0xdac188;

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

fn hot_mark(loaded: &LoadedTrack, slot: usize) -> Option<HotMark> {
    marks(loaded)
        .iter()
        .filter(|mark| mark.slot == Some(slot as i64))
        .find_map(|mark| match mark.kind {
            MarkKind::Cue if mark.start_us >= 0 => {
                let frame = loaded.audio.frame_at_us(mark.start_us);
                (frame < loaded.audio.frames).then_some(HotMark::Cue(frame))
            }
            MarkKind::Loop => loop_range(loaded, mark).map(HotMark::Loop),
            MarkKind::Cue => None,
        })
}

impl PreviewDeck {
    pub(in crate::desktop) fn trigger_hot_pad(
        &mut self,
        side: Side,
        slot: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.performance.active {
            return;
        }
        let channel = &self.performance.channels[side as usize];
        let Some(mark) = channel
            .loaded
            .as_ref()
            .filter(|_| channel.load.is_none())
            .and_then(|loaded| hot_mark(loaded, slot))
        else {
            return;
        };
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.target = side;
        let channel = &mut self.performance.channels[side as usize];
        if let Some(loaded) = &channel.loaded {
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

    fn exit_performance_loop(&mut self, side: Side, cx: &mut Context<Self>) {
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.target = side;
        self.performance.channels[side as usize]
            .transport
            .exit_loop();
        cx.notify();
    }

    pub(in crate::desktop) fn toggle_performance_loop(&mut self, cx: &mut Context<Self>) {
        if self.performance.active {
            let side = self.performance.target;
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
        let can_launch = channel.load.is_none();
        let active = channel.transport.loop_frames();
        let count = saved_loops(loaded).count();
        let index = channel.selected_loop.min(count.saturating_sub(1));
        let selection = saved_loops(loaded).nth(index);
        let loop_label = selection.map_or_else(
            || "No saved loops".to_owned(),
            |(mark, _)| {
                if mark.name.trim().is_empty() {
                    format!("Saved loop {} / {count}", index + 1)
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .pr_1()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Hot cues"),
                    )
                    .children(HOT_SLOTS.into_iter().enumerate().map(|(slot, label)| {
                        let mark = hot_mark(loaded, slot);
                        let enabled = can_launch && mark.is_some();
                        let color = match mark {
                            Some(HotMark::Loop(_)) if enabled => LOOP_COLOR,
                            Some(HotMark::Cue(_)) if enabled => ACCENT,
                            _ => MUTED,
                        };
                        div()
                            .id(("hot-pad", slot))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(26.0))
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(LINE))
                            .text_xs()
                            .text_color(rgb(color))
                            .child(label)
                            .when(enabled, |pad| {
                                pad.cursor_pointer()
                                    .hover(|pad| pad.border_color(rgb(color)))
                                    .on_click(cx.listener(move |deck, _, window, cx| {
                                        deck.table_focus.focus(window);
                                        deck.trigger_hot_pad(side, slot, cx);
                                    }))
                            })
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(loop_button(
                        "perf-previous-loop",
                        "‹",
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
                        "›",
                        can_launch && index + 1 < count,
                        cx.listener(move |deck, _, window, cx| {
                            deck.table_focus.focus(window);
                            deck.step_saved_loop(side, 1, cx);
                        }),
                    ))
                    .child(loop_button(
                        "perf-engage-loop",
                        "Loop",
                        can_engage,
                        cx.listener(move |deck, _, window, cx| {
                            deck.table_focus.focus(window);
                            deck.engage_saved_loop(side, cx);
                        }),
                    ))
                    .when(active.is_some(), |row| {
                        row.child(
                            header_button("perf-exit-loop", "Exit loop")
                                .px_2()
                                .h_6()
                                .text_color(rgb(LOOP_COLOR))
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.exit_performance_loop(side, cx);
                                })),
                        )
                    }),
            )
    }
}

fn loop_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let button = header_button(id, label).px_2().h_6();
    if enabled {
        button.on_click(handler)
    } else {
        button.text_color(rgb(MUTED)).cursor_default()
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
    fn pads_resolve_saved_cue_and_hot_loop_without_exposing_invalid_marks() {
        let mark = |kind, slot, start_us, end_us| PositionMark {
            name: String::new(),
            kind,
            slot,
            start_us,
            end_us,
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
                grid: Vec::new(),
            })),
        };
        let at = |micros| loaded.audio.frame_at_us(micros);
        assert!(matches!(hot_mark(&loaded, 0), Some(HotMark::Cue(frame)) if frame == at(100_000)));
        assert!(hot_mark(&loaded, 1).is_none());
        assert!(matches!(hot_mark(&loaded, 2), Some(HotMark::Loop(range))
            if (range.start, range.end) == (at(500_000), at(700_000))));
        assert!(hot_mark(&loaded, 3).is_none());
        assert!(hot_mark(&loaded, 4).is_none());
        assert_eq!(saved_loops(&loaded).count(), 2);
    }
}
