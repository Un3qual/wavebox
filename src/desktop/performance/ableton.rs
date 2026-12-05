use gpui::{Context, IntoElement, div, prelude::*, rgb};

use crate::desktop::{PreviewDeck, SELECTED, audio::LinkStatus, header_button};

use super::sync::grid_bpm;

impl PreviewDeck {
    fn toggle_ableton_link(&mut self, cx: &mut Context<Self>) {
        let enable = self.performance.link.is_none();
        match self.output.enable_link(enable) {
            Ok(()) => {
                self.performance.release_all_sync();
                self.performance.sync_master = None;
                self.performance.link = self.output.link_status();
                self.performance.clear_output_error();
            }
            Err(error) => {
                self.performance.output_error =
                    Some(format!("Could not start Ableton Link: {error}"));
            }
        }
        cx.notify();
    }

    pub(super) fn update_ableton_link(&mut self) -> bool {
        let status = self.output.link_status();
        if self.performance.link == status {
            return false;
        }
        if status.is_none() {
            self.performance.release_all_sync();
        }
        self.performance.link = status;
        true
    }

    pub(super) fn render_ableton_link(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.performance.link.is_some();
        let target = self.performance.target;
        let deck_tempo = (!self.performance.following(target))
            .then(|| grid_bpm(&self.performance.channels[target as usize]))
            .flatten()
            .map(|bpm| bpm * f64::from(self.performance.manual_speed(target)));
        let label = self.performance.link.map_or_else(
            || "Ableton Link".into(),
            |LinkStatus { bpm, peers }| {
                let peer = if peers == 1 { "peer" } else { "peers" };
                format!("Link · {bpm:.1} BPM · {peers} {peer}")
            },
        );
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                header_button("ableton-link", label)
                    .h_6()
                    .text_xs()
                    .when(enabled, |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(|deck, _, _, cx| deck.toggle_ableton_link(cx))),
            )
            .when_some(deck_tempo.filter(|_| enabled), |row, bpm| {
                row.child(
                    header_button("publish-link-tempo", format!("Use {} tempo", target.deck()))
                        .h_6()
                        .text_xs()
                        .on_click(
                            cx.listener(move |deck, _, _, _| deck.output.publish_link_tempo(bpm)),
                        ),
                )
            })
    }
}
