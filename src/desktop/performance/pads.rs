use gpui::{Context, Div, IntoElement, MouseButton, Window, div, prelude::*, px, rgb};

use crate::catalog::performance_pads::{self, Layout, PadOrders};
use crate::desktop::{
    ACCENT, LINE, LoadedTrack, MUTED, PreviewDeck, SELECTED, audio::MAX_KEY_SHIFT, header_button,
    preparation::HOT_SLOTS, style::ControlHint,
};

#[cfg(target_os = "macos")]
use crate::desktop::midi::{Action as MidiAction, PadControl};

use super::{
    Channel, Performance, Side,
    beats::{BeatAction, ManualLoopAction, grid, slicer_ranges},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum PadMode {
    #[default]
    HotCues,
    BeatJump,
    BeatLoop,
    Slicer,
    KeyShift,
    PadFx,
    Keyboard,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum SlicerHold {
    Pointer(usize),
    Key(usize),
    #[cfg(target_os = "macos")]
    Midi(usize, PadControl),
}

impl SlicerHold {
    pub(super) fn slot(self) -> usize {
        match self {
            Self::Pointer(slot) | Self::Key(slot) => slot,
            #[cfg(target_os = "macos")]
            Self::Midi(slot, _) => slot,
        }
    }
}

impl Channel {
    pub(super) fn release_slice(&mut self) -> bool {
        self.slice_hold = None;
        self.deck.transport.stop_slice()
    }
}

impl Performance {
    fn set_pad_mode(&mut self, side: Side, mode: PadMode) -> bool {
        if !self.active || !self.workspace.layout.enables(side) {
            return false;
        }
        self.select_deck(side);
        let channel = &mut self.channels[side as usize];
        if channel.pad_mode != mode {
            channel.release_slice();
            self.clear_fx_editor(side);
            self.channels[side as usize].pad_mode = mode;
        }
        self.pad_edit = None;
        true
    }

    fn pad_action(&self, side: Side, slot: usize) -> Option<PadAction> {
        let channel = &self.channels[side as usize];
        let loaded = channel.deck.loaded.as_ref()?;
        channel
            .pad_mode
            .configured_assignment(&self.pad_orders, slot)
            .filter(|assignment| assignment.enabled(channel, loaded))
            .map(|assignment| assignment.action)
    }

    fn can_slice(&self, side: Side) -> bool {
        let channel = &self.channels[side as usize];
        channel.deck.transport.can_slice()
            && !self
                .channels
                .iter()
                .any(|other| other.deck.transport.follows_source(&channel.deck.transport))
    }

    fn release_slices(&mut self, matches: impl Fn(SlicerHold) -> bool) -> bool {
        let mut changed = false;
        for channel in &mut self.channels {
            changed |= channel.release_fx_pads(&matches);
            if channel.slice_hold.is_some_and(&matches) {
                changed |= channel.release_slice();
            }
        }
        changed
    }

    pub(in crate::desktop) fn release_pointer_slices(&mut self) -> bool {
        self.release_slices(|hold| matches!(hold, SlicerHold::Pointer(_)))
    }

    pub(in crate::desktop) fn release_key_slice(&mut self, side: Side, slot: usize) -> bool {
        let channel = &mut self.channels[side as usize];
        let hold = SlicerHold::Key(slot);
        let fx = channel.release_fx_pads(|held| held == hold);
        fx | (channel.slice_hold == Some(hold) && channel.release_slice())
    }

    #[cfg(target_os = "macos")]
    pub(in crate::desktop) fn release_midi_slice(&mut self, control: PadControl) -> bool {
        self.release_slices(|hold| matches!(hold, SlicerHold::Midi(_, held) if held == control))
    }

    #[cfg(target_os = "macos")]
    pub(in crate::desktop) fn release_midi_slices(&mut self) -> bool {
        self.release_slices(|hold| matches!(hold, SlicerHold::Midi(_, _)))
    }

    pub(in crate::desktop) fn release_all_slices(&mut self) -> bool {
        self.release_slices(|_| true)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PadAction {
    Beat(BeatAction),
    Reloop,
    Exit,
    KeyShift(Option<i8>),
    Keyboard(i8),
}

#[derive(Clone, Copy)]
struct Assignment {
    action: PadAction,
    label: &'static str,
    hint: &'static str,
}

impl Assignment {
    fn enabled(self, channel: &Channel, loaded: &LoadedTrack) -> bool {
        channel.deck.load.is_none()
            && match self.action {
                PadAction::Beat(_) => !grid(loaded).is_empty(),
                PadAction::Reloop => channel.deck.transport.can_reloop(),
                PadAction::Exit => channel.deck.transport.loop_frames().is_some(),
                PadAction::KeyShift(_) => true,
                PadAction::Keyboard(_) => channel.keyboard_hot_cue(loaded).is_some(),
            }
    }

    fn key_shift_selected(self, channel: &Channel) -> bool {
        match self.action {
            PadAction::KeyShift(shift) => channel.deck.transport.key_shift() == shift,
            PadAction::Keyboard(shift) => channel.deck.transport.key_shift() == Some(shift),
            _ => false,
        }
    }
}

impl PadMode {
    fn layout(self) -> Option<Layout> {
        match self {
            Self::HotCues | Self::Slicer | Self::KeyShift | Self::PadFx | Self::Keyboard => None,
            Self::BeatJump => Some(Layout::Jump),
            Self::BeatLoop => Some(Layout::Loop),
        }
    }

    fn configured_assignment(self, orders: &PadOrders, slot: usize) -> Option<Assignment> {
        let slot = match self.layout() {
            Some(layout) => usize::from(*orders[layout as usize].get(slot)?),
            None => slot,
        };
        self.assignment(slot)
    }

    fn assignment(self, slot: usize) -> Option<Assignment> {
        let (action, label, hint) = match self {
            Self::HotCues | Self::Slicer | Self::PadFx => return None,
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
            Self::Keyboard => {
                let label = *["−3", "−2", "−1", "0", "+1", "+2", "+3", "+4"].get(slot)?;
                (
                    PadAction::Keyboard(slot as i8 - 3),
                    label,
                    "Retrigger the selected hot cue at this pitch",
                )
            }
            Self::KeyShift => {
                let (shift, label, hint) = *[
                    (
                        Some(-MAX_KEY_SHIFT),
                        "−6",
                        "Lower the original key by six semitones",
                    ),
                    (Some(-2), "−2", "Lower the original key by two semitones"),
                    (Some(-1), "−1", "Lower the original key by one semitone"),
                    (Some(0), "0", "Hold the original pitch as tempo changes"),
                    (Some(1), "+1", "Raise the original key by one semitone"),
                    (Some(2), "+2", "Raise the original key by two semitones"),
                    (
                        Some(MAX_KEY_SHIFT),
                        "+6",
                        "Raise the original key by six semitones",
                    ),
                    (
                        None,
                        "Off",
                        "Release Key Shift and keep the deck’s Key Lock setting",
                    ),
                ]
                .get(slot)?;
                (PadAction::KeyShift(shift), label, hint)
            }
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
            Err(error) => self.preview.error = Some(format!("Could not read pad order: {error}")),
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
                            self.preview.error = None;
                        }
                        Err(error) => {
                            self.preview.error = Some(format!("Could not reorder pads: {error}"))
                        }
                    }
                }
            }
            Some(_) => {}
        }
        cx.notify();
    }

    pub(in crate::desktop) fn trigger_keyboard_pad(
        &mut self,
        side: Side,
        slot: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.performance.channels[side as usize].pad_mode {
            PadMode::Slicer => {
                self.main.focus.focus(window, cx);
                self.start_slicer(side, SlicerHold::Key(slot), cx);
            }
            PadMode::PadFx => {
                self.main.focus.focus(window, cx);
                self.trigger_fx_pad(side, SlicerHold::Key(slot), cx);
            }
            _ => self.trigger_performance_pad(side, slot, cx),
        }
    }

    #[cfg(target_os = "macos")]
    pub(in crate::desktop) fn trigger_midi_pad(
        &mut self,
        side: Side,
        slot: u8,
        control: PadControl,
        window_active: bool,
        cx: &mut Context<Self>,
    ) {
        let hold = SlicerHold::Midi(usize::from(slot), control);
        match self.performance.channels[side as usize].pad_mode {
            PadMode::Slicer if window_active => self.start_slicer(side, hold, cx),
            PadMode::PadFx if window_active => self.trigger_fx_pad(side, hold, cx),
            PadMode::Slicer | PadMode::PadFx => {}
            _ => self.apply_performance_midi(MidiAction::ActivePad(side, slot), 1.0, cx),
        }
    }

    fn start_slicer(&mut self, side: Side, hold: SlicerHold, cx: &mut Context<Self>) {
        if !self.performance.active || !self.performance.workspace.layout.enables(side) {
            return;
        }
        let channel = &self.performance.channels[side as usize];
        if channel.pad_mode != PadMode::Slicer
            || channel.deck.load.is_some()
            || !self.performance.can_slice(side)
        {
            return;
        }
        let Some(loaded) = channel.deck.loaded.as_ref() else {
            return;
        };
        let Some(range) = slicer_ranges(loaded, channel.deck.transport.slicer_frame())
            .get(hold.slot())
            .copied()
            .flatten()
        else {
            return;
        };
        self.performance.handoff_automix();
        self.performance.select_deck(side);
        let channel = &mut self.performance.channels[side as usize];
        if channel.deck.transport.start_slice(range) {
            channel.slice_hold = Some(hold);
            cx.notify();
        }
    }

    pub(in crate::desktop) fn trigger_performance_pad(
        &mut self,
        side: Side,
        slot: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.performance.active || !self.performance.workspace.layout.enables(side) {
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
        let Some(action) = self.performance.pad_action(side, slot) else {
            return;
        };
        match action {
            PadAction::Beat(action) => self.apply_beat_action(side, action, cx),
            PadAction::Reloop => self.apply_manual_loop(side, ManualLoopAction::Reloop, cx),
            PadAction::Exit => self.exit_performance_loop(side, cx),
            PadAction::KeyShift(shift) => {
                self.performance.select_deck(side);
                self.performance.set_key_shift(side, shift);
                cx.notify();
            }
            PadAction::Keyboard(shift) => self.trigger_keyboard_note(side, shift, cx),
        }
    }

    pub(super) fn set_performance_pad_mode(
        &mut self,
        side: Side,
        mode: PadMode,
        cx: &mut Context<Self>,
    ) {
        if self.performance.set_pad_mode(side, mode) {
            cx.notify();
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
            .flex_wrap()
            .gap_1()
            .children(
                [
                    ("pad-mode-hot-cues", "Hot cues", PadMode::HotCues),
                    ("pad-mode-beat-jump", "Beat jump", PadMode::BeatJump),
                    ("pad-mode-beat-loop", "Beat loop", PadMode::BeatLoop),
                    ("pad-mode-slicer", "Slicer", PadMode::Slicer),
                    ("pad-mode-key-shift", "Key Shift", PadMode::KeyShift),
                    ("pad-mode-keyboard", "Keyboard", PadMode::Keyboard),
                    ("pad-mode-fx", "Pad FX", PadMode::PadFx),
                ]
                .map(|(id, label, choice)| {
                    header_button(id, label)
                        .h_6()
                        .px_2()
                        .text_xs()
                        .when(mode == choice, |button| button.bg(rgb(SELECTED)))
                        .on_click(cx.listener(move |deck, _, window, cx| {
                            deck.main.focus.focus(window, cx);
                            deck.set_performance_pad_mode(side, choice, cx);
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
                            deck.main.focus.focus(window, cx);
                            cx.notify();
                        })),
                )
            })
    }

    pub(super) fn render_slicer_pads(
        &self,
        side: Side,
        loaded: &LoadedTrack,
        cx: &mut Context<Self>,
    ) -> Div {
        let channel = &self.performance.channels[side as usize];
        let transport = &channel.deck.transport;
        let position = transport.slicer_frame();
        let can_slice = self.performance.can_slice(side);
        let ranges = slicer_ranges(loaded, position);
        let track = loaded.track.id;
        let playing_slice = transport
            .is_slicing()
            .then_some(channel.slice_hold)
            .flatten();
        div()
            .flex()
            .gap_1()
            .children(ranges.into_iter().enumerate().map(|(slot, range)| {
                let enabled = channel.deck.load.is_none() && can_slice && range.is_some();
                let current =
                    range.is_some_and(|range| (range.start..range.end).contains(&position));
                let hint = if grid(loaded).is_empty() {
                    "Add a beat grid to use Slicer"
                } else if !can_slice {
                    "Slicer needs forward playback without a loop or beat sync"
                } else if range.is_none() {
                    "This slice is outside the track"
                } else {
                    "Hold to repeat this beat. Release to resume playback."
                };
                header_button(("slicer-pad", slot), (slot + 1).to_string())
                    .flex_1()
                    .min_w_0()
                    .max_w(px(40.0))
                    .h_7()
                    .px_0()
                    .text_xs()
                    .when(current, |pad| pad.text_color(rgb(ACCENT)))
                    .when(
                        playing_slice.is_some_and(|held| held.slot() == slot),
                        |pad| pad.bg(rgb(SELECTED)),
                    )
                    .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
                    .when(!enabled, |pad| pad.opacity(0.45).cursor_default())
                    .when(enabled, |pad| {
                        pad.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |deck, _, window, cx| {
                                if deck.performance.channels[side as usize]
                                    .deck
                                    .loaded
                                    .as_ref()
                                    .is_some_and(|loaded| loaded.track.id == track)
                                {
                                    deck.main.focus.focus(window, cx);
                                    deck.start_slicer(side, SlicerHold::Pointer(slot), cx);
                                }
                            }),
                        )
                    })
            }))
    }

    pub(super) fn render_assigned_pads(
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
                    pad.action == PadAction::Exit && channel.deck.transport.loop_exit_pending();
                let selected = pad.key_shift_selected(channel)
                    || edit.is_some_and(|(_, first)| first == Some(slot));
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
                                        .deck
                                        .loaded
                                        .as_ref()
                                        .is_some_and(|loaded| loaded.track.id == track_id)
                                    {
                                        deck.main.focus.focus(window, cx);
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
    fn keyboard_notes_refer_to_the_selected_hot_cue_at_distinct_pitches() {
        use crate::desktop::{TrackRow, audio::PreviewAudio};
        use crate::fixture::FIXTURE_TRACKS;
        use crate::{PositionMark, TrackPreparation};
        use std::sync::Arc;

        let mut performance = Performance {
            active: true,
            ..Performance::default()
        };
        let mode = serde_json::from_str::<PadMode>(r#""keyboard""#).unwrap();
        assert!(performance.set_pad_mode(Side::A, mode));
        assert_eq!(performance.pad_action(Side::A, 0), None);
        let prep = TrackPreparation {
            marks: vec![
                PositionMark::hot_cue(1, 100_000),
                PositionMark::hot_cue(5, 250_000),
            ],
            ..Default::default()
        };
        assert!(performance.replace_track(
            Side::A,
            TrackRow::fixture(FIXTURE_TRACKS[0]),
            PreviewAudio::fixture(110),
            Some(Arc::new(prep)),
        ));
        assert_eq!(
            performance.pad_action(Side::A, 0),
            Some(PadAction::Keyboard(-3))
        );
        let channel = &mut performance.channels[0];
        let loaded = channel.deck.loaded.as_ref().unwrap();
        assert_eq!(channel.keyboard_hot_cue(loaded), Some(1));
        channel.keyboard_cue = Some(5);
        assert_eq!(channel.keyboard_hot_cue(loaded), Some(5));
        assert_eq!(
            performance.pad_action(Side::A, 7),
            Some(PadAction::Keyboard(4))
        );
    }

    #[test]
    fn key_shift_pads_follow_the_live_shift_and_leave_it_active_when_switching_modes() {
        use crate::{
            desktop::{
                TrackRow,
                audio::{MAX_KEY_SHIFT, PreviewAudio},
            },
            fixture::FIXTURE_TRACKS,
        };

        let mut performance = Performance {
            active: true,
            pad_edit: Some((Side::A, Some(2))),
            ..Performance::default()
        };
        assert!(performance.set_pad_mode(Side::A, PadMode::KeyShift));
        assert!(performance.pad_edit.is_none());
        assert_eq!(performance.pad_action(Side::A, 0), None);
        assert!(performance.replace_track(
            Side::A,
            TrackRow::fixture(FIXTURE_TRACKS[0]),
            PreviewAudio::fixture(110),
            None,
        ));

        let presets = [
            Some(-MAX_KEY_SHIFT),
            Some(-2),
            Some(-1),
            Some(0),
            Some(1),
            Some(2),
            Some(MAX_KEY_SHIFT),
            None,
        ];
        for (slot, shift) in presets.into_iter().enumerate() {
            let Some(PadAction::KeyShift(value)) = performance.pad_action(Side::A, slot) else {
                panic!("missing Key Shift pad {slot}");
            };
            assert_eq!(value, shift);
            performance.set_key_shift(Side::A, value);
            let channel = &performance.channels[Side::A as usize];
            assert_eq!(channel.deck.transport.key_shift(), shift);
            let selected = (0..presets.len()).find(|&slot| {
                PadMode::KeyShift
                    .configured_assignment(&performance.pad_orders, slot)
                    .unwrap()
                    .key_shift_selected(channel)
            });
            assert_eq!(selected, Some(slot));
        }
        assert_eq!(performance.pad_action(Side::A, 8), None);
        assert!(PadMode::KeyShift.layout().is_none());
        performance.set_key_shift(Side::A, Some(MAX_KEY_SHIFT + 2));
        assert!(performance.set_pad_mode(Side::A, PadMode::HotCues));
        assert_eq!(performance.pad_action(Side::A, 0), None);
        assert_eq!(
            performance.channels[0].deck.transport.key_shift(),
            Some(MAX_KEY_SHIFT)
        );
        assert!(performance.set_pad_mode(Side::A, PadMode::KeyShift));
        assert!(
            PadMode::KeyShift
                .assignment(6)
                .unwrap()
                .key_shift_selected(&performance.channels[0])
        );
        assert!(!performance.set_pad_mode(Side::C, PadMode::KeyShift));
    }

    #[test]
    fn key_shift_midi_mode_preserves_the_existing_pad_action_encoding() {
        use crate::desktop::midi::Action;

        for (encoded, action) in [
            (
                r#"{"set_pad_mode":["A","beat_loop"]}"#,
                Action::SetPadMode(Side::A, PadMode::BeatLoop),
            ),
            (
                r#"{"set_pad_mode":["A","key_shift"]}"#,
                Action::SetPadMode(Side::A, PadMode::KeyShift),
            ),
            (r#"{"active_pad":["A",7]}"#, Action::ActivePad(Side::A, 7)),
        ] {
            assert_eq!(serde_json::from_str::<Action>(encoded).unwrap(), action);
            assert_eq!(serde_json::to_string(&action).unwrap(), encoded);
        }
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
