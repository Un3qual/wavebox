use gpui::{Context, IntoElement, Pixels, Window, div, prelude::*, rgb};

use crate::desktop::{
    SELECTED,
    audio::frame_at,
    style::ControlHint,
    wave_pointer::{WaveAnchor, linked_wave_frames},
};

use super::{
    LINE, MUTED, Performance, PreviewDeck, Side, WARNING, WELL, WaveAxis, glass, header_button,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Workspace {
    Preparation,
    DualPlayer,
    Performance,
}

impl Performance {
    pub(in crate::desktop) fn dual_player_active(&self) -> bool {
        self.dual_player_return.is_some()
    }

    pub(in crate::desktop) fn dual_linked_peer(&self, side: Side) -> Option<Side> {
        (self.dual_player_active()
            && self.dual_link_movement
            && Side::MAIN.contains(&side)
            && self.dual_ready())
        .then(|| side.other())
    }

    fn enter_dual_player(&mut self) {
        if self.dual_player_active() {
            return;
        }
        self.dual_player_return = Some((self.layout, self.target));
        self.set_four_decks(false);
    }

    fn leave_dual_player(&mut self) {
        if let Some((layout, target)) = self.dual_player_return.take() {
            self.layout = layout;
            self.target = target;
        }
    }

    fn dual_playing(&self) -> bool {
        Side::MAIN
            .iter()
            .any(|&side| self.channels[side as usize].transport.is_playing())
    }

    fn dual_ready(&self) -> bool {
        Side::MAIN.iter().all(|&side| {
            let channel = &self.channels[side as usize];
            channel.loaded.is_some() && channel.load.is_none()
        })
    }
}

impl PreviewDeck {
    pub(super) fn switch_workspace(
        &mut self,
        mode: Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_preferences();
        let dual_player = mode == Workspace::DualPlayer;
        if self.performance.dual_player_active() != dual_player {
            self.switch_performance(false, window, cx);
            if dual_player {
                self.performance.enter_dual_player();
            } else {
                self.performance.leave_dual_player();
            }
        }
        self.switch_performance(mode != Workspace::Preparation, window, cx);
    }

    pub(in crate::desktop) fn seek_deck_overview(
        &mut self,
        side: Side,
        fraction: f32,
        cx: &mut Context<Self>,
    ) {
        if let Some(peer) = self.performance.dual_linked_peer(side) {
            let anchor = |side: Side| {
                let channel = &self.performance.channels[side as usize];
                channel
                    .loaded
                    .as_ref()
                    .map(|loaded| WaveAnchor::new(&loaded.audio, &channel.transport))
            };
            if let (Some(primary), Some(partner)) = (anchor(side), anchor(peer)) {
                let (target, peer_target) =
                    linked_wave_frames(primary, partner, frame_at(fraction, primary.frames));
                self.seek_performance_with(peer, cx, |_, _| peer_target);
                self.seek_performance_with(side, cx, |_, _| target);
                return;
            }
        }
        self.seek_performance(side, fraction, cx);
    }

    fn toggle_dual_playback(&mut self, cx: &mut Context<Self>) {
        if !self.performance.dual_player_active() {
            return;
        }
        let playing = self.performance.dual_playing();
        if !playing && !self.performance.dual_ready() {
            return;
        }

        let target = self.performance.target;
        self.performance.cancel_rehearsal();
        if playing {
            for side in Side::MAIN {
                if self.performance.channels[side as usize]
                    .transport
                    .is_playing()
                {
                    self.toggle_performance(side, cx);
                }
            }
        } else {
            for side in Side::MAIN {
                self.toggle_performance(side, cx);
                if !self.performance.channels[side as usize]
                    .transport
                    .is_playing()
                {
                    for side in Side::MAIN {
                        if self.performance.channels[side as usize]
                            .transport
                            .is_playing()
                        {
                            self.toggle_performance(side, cx);
                        }
                    }
                    break;
                }
            }
        }
        self.performance.select_deck(target);
        cx.notify();
    }

    pub(in crate::desktop) fn render_dual_player(
        &self,
        waveform_height: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let [a, b] = Side::MAIN;
        let playing = self.performance.dual_playing();
        let can_play = playing || self.performance.dual_ready();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .bg(glass())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px_3()
                    .py_1p5()
                    .gap_1()
                    .bg(rgb(WELL))
                    .child(self.render_wave_lane(a, waveform_height, WaveAxis::Horizontal, cx))
                    .child(self.render_wave_lane(b, waveform_height, WaveAxis::Horizontal, cx)),
            )
            .child(
                div()
                    .flex()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(self.render_channel(a, true, cx))
                    .child(self.render_mixer([a, b], cx))
                    .child(self.render_channel(b, true, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(rgb(WELL))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        header_button(
                            "dual-player-linked-transport",
                            if playing { "Pause both" } else { "Play both" },
                        )
                        .h_6()
                        .text_xs()
                        .when(!can_play, |button| button.opacity(0.45).cursor_default())
                        .when(can_play, |button| {
                            button.on_click(
                                cx.listener(|deck, _, _, cx| deck.toggle_dual_playback(cx)),
                            )
                        }),
                    )
                    .child(
                        header_button("dual-player-link-movement", "Link movement")
                            .h_6()
                            .text_xs()
                            .when(self.performance.dual_link_movement, |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .tooltip(|_, cx| {
                                cx.new(|_| {
                                    ControlHint(
                                        "Move both waveforms and use Beat Jump on both decks",
                                    )
                                })
                                .into()
                            })
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.finish_wave();
                                deck.performance.dual_link_movement =
                                    !deck.performance.dual_link_movement;
                                cx.notify();
                            })),
                    )
                    .when(!can_play, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("Load tracks into Deck A and Deck B"),
                        )
                    })
                    .child(div().ml_auto().child(self.wave_color_controls(cx))),
            )
            .child(self.render_rehearsal(cx))
            .when_some(self.performance.output_error.clone(), |panel, error| {
                panel.child(
                    div()
                        .px_3()
                        .pb_1()
                        .text_xs()
                        .text_color(rgb(WARNING))
                        .child(error),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_player_limits_load_targets_and_restores_the_performance_layout() {
        let mut performance = Performance::default();
        performance.set_four_decks(true);
        performance.select_deck(Side::D);
        performance.enter_dual_player();
        assert_eq!(performance.shown_decks(), [Side::A, Side::B]);
        assert_eq!(performance.available_decks(), &[Side::A, Side::B]);
        performance.select_deck(Side::B);
        performance.enter_dual_player();
        performance.leave_dual_player();
        assert_eq!(performance.shown_decks(), [Side::C, Side::D]);
        assert_eq!(performance.target, Side::D);
    }
}
