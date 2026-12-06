use gpui::{Context, ScrollStrategy, div, prelude::*, px, rgb};

use super::{PlaylistTree, PreviewDeck, TrackSource, playlist_label};
use crate::desktop::{
    Browser, LINE, SELECTED, TableDensity, TrackPane, header_button, track_update::TrackUpdate,
};

impl PreviewDeck {
    pub(in crate::desktop) fn apply_split_track_update(
        &mut self,
        update: &TrackUpdate<'_>,
        cx: &mut Context<Self>,
    ) {
        if !self.library.split_open {
            return;
        }
        let split = &mut self.split;
        if split.browser.apply_track_update(update) {
            split.reveal(ScrollStrategy::Center);
        }
        // A background read may have captured the library before the edit was saved.
        if split.load.is_some() {
            self.refresh_split_browser(cx);
        }
    }

    pub(in crate::desktop) fn split_browser_tracks(&self) -> &Browser {
        &self.split.browser
    }

    pub(in crate::desktop) fn split_browser_toggle(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.toolbar_toggle(
            "split-browser",
            "Split browser",
            self.library.split_open,
            |deck, window, cx| {
                if deck.library.split_open {
                    let split = &deck.split;
                    if split.focus.is_focused(window)
                        || split.search.read(cx).focus.is_focused(window)
                    {
                        deck.main.focus.focus(window, cx);
                    }
                    deck.close_split();
                } else {
                    deck.library.split_open = true;
                    deck.library.files.open = false;
                    deck.refresh_split_browser(cx);
                }
            },
            cx,
        )
    }

    pub(in crate::desktop) fn refresh_split_browser(&mut self, cx: &mut Context<Self>) {
        if self.library.split_open {
            self.read_pane_source(TrackPane::Split, self.split.source, true, cx);
        }
    }

    pub(in crate::desktop) fn render_split_browser(
        &self,
        tree: &PlaylistTree<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let split = &self.split;
        let title = match split.source {
            TrackSource::Playlist(id) => self
                .library
                .playlists
                .iter()
                .find(|playlist| playlist.id == id)
                .map_or_else(
                    || "Playlists".to_owned(),
                    |playlist| playlist_label(&playlist.path),
                ),
            _ => "All Tracks".into(),
        };
        let target = split.playlist_id().filter(|&id| {
            !self.performance.active
                && !self.library.busy
                && self.library.playlists.iter().any(|playlist| {
                    playlist.id == id && playlist.is_native() && playlist.smart_rules.is_none()
                })
        });
        let total = split.browser.track_count();
        div()
            .id("split-browser-pane")
            .w_1_3()
            .min_w(px(crate::desktop::SECONDARY_PANE_MIN_WIDTH))
            .max_w(px(crate::desktop::SECONDARY_PANE_MAX_WIDTH))
            .flex_none()
            .min_h_0()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .h(px(41.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .child(
                        header_button("split-source", format!("{title} ▾"))
                            .w_1_2()
                            .min_w_0()
                            .justify_start()
                            .truncate()
                            .px_2()
                            .text_xs()
                            .when(split.folders.open, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(|deck, _, _, cx| {
                                let folders = &mut deck.split.folders;
                                folders.open = !folders.open;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().min_w_0().child(split.search.clone())),
            )
            .when(split.folders.open, |pane| {
                pane.child(self.all_tracks_row(TrackPane::Split, cx)).child(
                    self.playlist_columns(tree, TrackPane::Split, cx)
                        .flex_1()
                        .min_h_0(),
                )
            })
            .when_some(target.filter(|_| !split.folders.open), |pane, target| {
                self.playlist_track_drop_target(pane, target, cx)
            })
            .when(
                !split.folders.open && split.source == TrackSource::AllTracks,
                |pane| self.external_audio_drop_target(pane, None, cx),
            )
            .when(!split.folders.open, |pane| {
                pane.child(self.render_track_heading(TableDensity::Split, cx))
                    .child(self.render_track_list(
                        TableDensity::Split,
                        if split.load.is_some() {
                            "Reading tracks…"
                        } else if total == 0 {
                            "No tracks"
                        } else {
                            "No matching tracks"
                        },
                        cx,
                    ))
                    .child(Self::track_footer(&split.browser, split.error.as_deref()).truncate())
            })
    }
}
