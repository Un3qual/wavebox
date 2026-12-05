use gpui::{Context, Div, IntoElement, div, prelude::*, px, rgb};

use crate::catalog::performance_pads::{self, Layout, PadOrders};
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
    fn layout(self) -> Option<Layout> {
        match self {
            Self::HotCues => None,
            Self::BeatJump => Some(Layout::Jump),
            Self::BeatLoop => Some(Layout::Loop),
        }
    }

    fn configured_assignment(self, orders: &PadOrders, slot: usize) -> Option<Assignment> {
        let order = &orders[self.layout()? as usize];
        self.assignment(usize::from(*order.get(slot)?))
    }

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
    pub(in crate::desktop) fn restore_performance_pad_orders(&mut self) {
        match performance_pads::read(&self.library.path) {
            Ok(orders) => self.performance.pad_orders = orders,
            Err(error) => self.error = Some(format!("Could not read pad order: {error}")),
        }
    }

    fn click_performance_pad(&mut self, side: Side, slot: usize, cx: &mut Context<Self>) {
        let Some((_, first)) = self.performance.pad_edit.filter(|(deck, _)| *deck == side) else {
            self.trigger_performance_pad(side, slot, cx);
            return;
        };
        self.performance.pad_edit = Some((side, None));
        match first {
            None => self.performance.pad_edit = Some((side, Some(slot))),
            Some(first) if first != slot => {
                let mode = self.performance.channels[side as usize].pad_mode;
                if let Some(layout) = mode.layout() {
                    match performance_pads::swap(&self.library.path, layout, first, slot) {
                        Ok(orders) => {
                            self.performance.pad_orders = orders;
                            self.performance.pad_edit = None;
                            self.error = None;
                        }
                        Err(error) => self.error = Some(format!("Could not reorder pads: {error}")),
                    }
                }
            }
            Some(_) => {}
        }
        cx.notify();
    }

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
        if self
            .performance
            .pad_edit
            .is_some_and(|(deck, _)| deck == side)
        {
            return;
        }
        let Some(loaded) = channel.loaded.as_ref() else {
            return;
        };
        let Some(pad) = channel
            .pad_mode
            .configured_assignment(&self.performance.pad_orders, slot)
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
        let edit = self.performance.pad_edit.filter(|(deck, _)| *deck == side);
        let edit_label = match edit {
            None => "Swap pads",
            Some((_, None)) => "Pick first pad",
            Some((_, Some(_))) => "Pick second pad",
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .children(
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
                            deck.performance.pad_edit = None;
                            deck.table_focus.focus(window);
                            cx.notify();
                        }))
                }),
            )
            .when(mode.layout().is_some(), |row| {
                row.child(
                    header_button("swap-beat-pads", edit_label)
                        .h_6()
                        .px_2()
                        .text_xs()
                        .when(edit.is_some(), |button| button.bg(rgb(SELECTED)))
                        .tooltip(|_, cx| {
                            cx.new(|_| {
                                ControlHint("Choose two pads to swap. Click again to cancel.")
                            })
                            .into()
                        })
                        .on_click(cx.listener(move |deck, _, window, cx| {
                            deck.performance.select_deck(side);
                            deck.performance.pad_edit = edit.is_none().then_some((side, None));
                            deck.table_focus.focus(window);
                            cx.notify();
                        })),
                )
            })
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
        let edit = self.performance.pad_edit.filter(|(deck, _)| *deck == side);
        div()
            .flex()
            .gap_1()
            .children(HOT_SLOTS.into_iter().enumerate().filter_map(|(slot, key)| {
                let pad = channel
                    .pad_mode
                    .configured_assignment(&self.performance.pad_orders, slot)?;
                let enabled = edit.is_some() || pad.enabled(channel, loaded);
                let queued_exit =
                    pad.action == PadAction::Exit && channel.transport.loop_exit_pending();
                let selected = edit.is_some_and(|(_, first)| first == Some(slot));
                let hint = if edit.is_some() {
                    "Choose this pad to swap its action"
                } else if no_grid && matches!(pad.action, PadAction::Beat(_)) {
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
                        .when(queued_exit || selected, |pad| pad.bg(rgb(SELECTED)))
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
                                        deck.click_performance_pad(side, slot, cx);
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

    #[test]
    fn reordered_pads_use_the_same_labels_and_actions() {
        let mut orders = [performance_pads::DEFAULT_ORDER; 2];
        orders[Layout::Jump as usize].swap(0, 5);
        let jump = PadMode::BeatJump.configured_assignment(&orders, 0).unwrap();
        assert_eq!(jump.label, "+2");
        assert_eq!(jump.action, PadAction::Beat(BeatAction::Jump(2)));
        let looping = PadMode::BeatLoop.configured_assignment(&orders, 0).unwrap();
        assert_eq!(looping.action, PadAction::Beat(BeatAction::Loop(1)));
    }
}
