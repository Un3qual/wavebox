use gpui::{Context, Div, IntoElement, div, prelude::*, px, rgb};

use crate::desktop::{
    ACCENT, LINE, LoadedTrack, MUTED, PreviewDeck, SELECTED, header_button, preparation::HOT_SLOTS,
    style::ControlHint,
};

use super::{
    Channel, Side,
    beats::{BeatAction, ManualLoopAction, grid},
};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum PadMode {
    #[default]
    HotCues,
    BeatJump,
    BeatLoop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PadAction {
    Beat(BeatAction),
    Reloop,
    Exit,
}

#[derive(Clone, Copy)]
struct Assignment {
    action: PadAction,
    label: &'static str,
    hint: &'static str,
}

impl Assignment {
    fn enabled(self, channel: &Channel, loaded: &LoadedTrack) -> bool {
        channel.load.is_none()
            && match self.action {
                PadAction::Beat(_) => !grid(loaded).is_empty(),
                PadAction::Reloop => channel.transport.can_reloop(),
                PadAction::Exit => channel.transport.loop_frames().is_some(),
            }
    }
}

impl PadMode {
    fn assignment(self, slot: usize) -> Option<Assignment> {
        let (action, label, hint) = match self {
            Self::HotCues => return None,
            Self::BeatJump => {
                let (count, label, hint) = *[
                    (-8, "−8", "Jump back 8 beats"),
                    (-4, "−4", "Jump back 4 beats"),
                    (-2, "−2", "Jump back 2 beats"),
                    (-1, "−1", "Jump back 1 beat"),
                    (1, "+1", "Jump forward 1 beat"),
                    (2, "+2", "Jump forward 2 beats"),
                    (4, "+4", "Jump forward 4 beats"),
                    (8, "+8", "Jump forward 8 beats"),
                ]
                .get(slot)?;
                (PadAction::Beat(BeatAction::Jump(count)), label, hint)
            }
            Self::BeatLoop => *[
                (PadAction::Beat(BeatAction::Loop(1)), "1", "Loop 1 beat"),
                (PadAction::Beat(BeatAction::Loop(2)), "2", "Loop 2 beats"),
                (PadAction::Beat(BeatAction::Loop(4)), "4", "Loop 4 beats"),
                (PadAction::Beat(BeatAction::Loop(8)), "8", "Loop 8 beats"),
                (PadAction::Beat(BeatAction::Loop(16)), "16", "Loop 16 beats"),
                (PadAction::Beat(BeatAction::Loop(32)), "32", "Loop 32 beats"),
                (PadAction::Reloop, "Reloop", "Return to the last loop"),
                (PadAction::Exit, "Exit", "Exit the active loop"),
            ]
            .get(slot)?,
        };
        Some(Assignment {
            action,
            label,
            hint,
        })
    }

    #[cfg(test)]
    pub(super) fn action(self, slot: usize) -> Option<PadAction> {
        self.assignment(slot).map(|assignment| assignment.action)
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn trigger_performance_pad(
        &mut self,
        side: Side,
        slot: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.performance.active || !self.performance.layout.enables(side) {
            return;
        }
        let channel = &self.performance.channels[side as usize];
        if channel.pad_mode == PadMode::HotCues {
            self.trigger_performance_hot_pad(side, slot, true, cx);
            return;
        }
        let Some(loaded) = channel.loaded.as_ref() else {
            return;
        };
        let Some(pad) = channel
            .pad_mode
            .assignment(slot)
            .filter(|pad| pad.enabled(channel, loaded))
        else {
            return;
        };
        match pad.action {
            PadAction::Beat(action) => self.apply_beat_action(side, action, cx),
            PadAction::Reloop => self.apply_manual_loop(side, ManualLoopAction::Reloop, cx),
            PadAction::Exit => self.exit_performance_loop(side, cx),
        }
    }

    pub(super) fn render_pad_modes(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.performance.channels[side as usize].pad_mode;
        div().flex().items_center().gap_1().children(
            [
                ("pad-mode-hot-cues", "Hot cues", PadMode::HotCues),
                ("pad-mode-beat-jump", "Beat jump", PadMode::BeatJump),
                ("pad-mode-beat-loop", "Beat loop", PadMode::BeatLoop),
            ]
            .map(|(id, label, choice)| {
                header_button(id, label)
                    .h_6()
                    .px_2()
                    .text_xs()
                    .when(mode == choice, |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(move |deck, _, window, cx| {
                        deck.performance.select_deck(side);
                        deck.performance.channels[side as usize].pad_mode = choice;
                        deck.table_focus.focus(window);
                        cx.notify();
                    }))
            }),
        )
    }

    pub(super) fn render_beat_pads(
        &self,
        side: Side,
        loaded: &LoadedTrack,
        cx: &mut Context<Self>,
    ) -> Div {
        let channel = &self.performance.channels[side as usize];
        let track_id = loaded.track.id;
        let no_grid = grid(loaded).is_empty();
        div()
            .flex()
            .gap_1()
            .children(HOT_SLOTS.into_iter().enumerate().filter_map(|(slot, key)| {
                let pad = channel.pad_mode.assignment(slot)?;
                let enabled = pad.enabled(channel, loaded);
                let queued_exit =
                    pad.action == PadAction::Exit && channel.transport.loop_exit_pending();
                let hint = if no_grid && matches!(pad.action, PadAction::Beat(_)) {
                    "Add a beat grid to use this pad"
                } else if queued_exit {
                    "Cancel the queued loop exit"
                } else {
                    pad.hint
                };
                Some(
                    div()
                        .id(("beat-pad", slot))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(40.0))
                        .h_7()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(LINE))
                        .when(queued_exit, |pad| pad.bg(rgb(SELECTED)))
                        .child(div().text_size(px(9.0)).text_color(rgb(MUTED)).child(key))
                        .child(
                            div()
                                .text_size(px(9.0))
                                .text_color(rgb(if enabled { ACCENT } else { MUTED }))
                                .child(pad.label),
                        )
                        .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
                        .when(enabled, |pad| {
                            pad.cursor_pointer()
                                .hover(|pad| pad.border_color(rgb(ACCENT)))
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
                        }),
                )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_eight_assignments_keep_the_displayed_pad_order() {
        assert_eq!(PadMode::default().action(0), None);
        let jumps = [-8, -4, -2, -1, 1, 2, 4, 8];
        for (slot, distance) in jumps.into_iter().enumerate() {
            assert_eq!(
                PadMode::BeatJump.action(slot),
                Some(PadAction::Beat(BeatAction::Jump(distance)))
            );
        }
        let lengths = [1, 2, 4, 8, 16, 32];
        for (slot, length) in lengths.into_iter().enumerate() {
            assert_eq!(
                PadMode::BeatLoop.action(slot),
                Some(PadAction::Beat(BeatAction::Loop(length)))
            );
        }
        assert_eq!(PadMode::BeatLoop.action(6), Some(PadAction::Reloop));
        assert_eq!(PadMode::BeatLoop.action(7), Some(PadAction::Exit));
        assert_eq!(PadMode::BeatLoop.action(8), None);
    }
}
