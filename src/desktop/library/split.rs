use gpui::{
    Context, Entity, FocusHandle, ScrollStrategy, Task, UniformListScrollHandle, Window, div,
    prelude::*, px, rgb,
};

use super::{
    PlaylistTree, PreviewDeck, TextField, TrackSource, folder_columns::FolderColumns,
    playlist_label,
};
use crate::desktop::{
    Browser, LINE, SELECTED, TableDensity, TrackPane, header_button, track_update::TrackUpdate,
};

pub(in crate::desktop) struct SplitBrowser {
    open: bool,
    pub(super) folders: FolderColumns,
    pub(super) source: TrackSource,
    pub(in crate::desktop) browser: Browser,
    search: Entity<TextField>,
    pub(in crate::desktop) focus: FocusHandle,
    pub(in crate::desktop) scroll: UniformListScrollHandle,
    load: Option<Task<()>>,
    error: Option<String>,
}

impl SplitBrowser {
    pub(super) fn new(cx: &mut Context<PreviewDeck>) -> Self {
        let search =
            cx.new(|cx| TextField::new("split-search", "TrackSearch", "Search right pane", cx));
        cx.observe(&search, |deck, input, cx| {
            let split = &mut deck.library.split;
            if split.browser.filter(&input.read(cx).text) {
                split.reveal_selection(ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach();
        Self {
            open: false,
            folders: FolderColumns::default(),
            source: TrackSource::AllTracks,
            browser: Browser::default(),
            search,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            load: None,
            error: None,
        }
    }

    pub(in crate::desktop) fn open(&self) -> bool {
        self.open
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.folders.open = false;
        self.load = None;
    }

    pub(super) fn playlist_id(&self) -> Option<i64> {
        self.source.playlist_id()
    }

    pub(in crate::desktop) fn search_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.open && self.search.read(cx).focus.is_focused(window)
    }

    pub(in crate::desktop) fn focus_search_from_table(
        &self,
        window: &mut Window,
        cx: &gpui::App,
    ) -> bool {
        if !self.open || !self.focus.is_focused(window) {
            return false;
        }
        self.search.read(cx).focus.focus(window);
        true
    }

    pub(in crate::desktop) fn focus_table_from_search(
        &self,
        window: &mut Window,
        cx: &gpui::App,
    ) -> bool {
        if !self.search_focused(window, cx) {
            return false;
        }
        self.focus.focus(window);
        true
    }

    pub(in crate::desktop) fn search_composing(&self, cx: &gpui::App) -> bool {
        self.open && self.search.read(cx).composing()
    }

    fn reveal_selection(&self, strategy: ScrollStrategy) {
        if let Some(row) = self.browser.selected_visible() {
            self.scroll.scroll_to_item(row, strategy);
        }
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn apply_split_track_update(
        &mut self,
        update: &TrackUpdate<'_>,
        cx: &mut Context<Self>,
    ) {
        let split = &mut self.library.split;
        if !split.open {
            return;
        }
        if split.browser.apply_track_update(update) {
            split.reveal_selection(ScrollStrategy::Center);
        }
        // A background read may have captured the library before the edit was saved.
        if split.load.is_some() {
            self.refresh_split_browser(cx);
        }
    }

    pub(in crate::desktop) fn split_browser_tracks(&self) -> &Browser {
        &self.library.split.browser
    }

    pub(in crate::desktop) fn split_browser_toggle(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.toolbar_toggle(
            "split-browser",
            "Split browser",
            self.library.split.open,
            |deck, window, cx| {
                let split = &mut deck.library.split;
                let focused = split.focus.is_focused(window) || split.search_focused(window, cx);
                split.open = !split.open;
                split.folders.open = false;
                if split.open {
                    deck.library.files.open = false;
                    deck.refresh_split_browser(cx);
                } else {
                    split.load = None;
                    if focused {
                        deck.table_focus.focus(window);
                    }
                }
            },
            cx,
        )
    }

    pub(in crate::desktop) fn refresh_split_browser(&mut self, cx: &mut Context<Self>) {
        if self.library.split.open {
            self.read_split_source(self.library.split.source, true, cx);
        }
    }

    pub(super) fn read_split_source(
        &mut self,
        mut source: TrackSource,
        refresh: bool,
        cx: &mut Context<Self>,
    ) {
        if let TrackSource::Playlist(id) = source
            && !self
                .library
                .playlists
                .iter()
                .any(|playlist| playlist.id == id)
        {
            if !refresh {
                return;
            }
            source = TrackSource::AllTracks;
        }
        let split = &mut self.library.split;
        if split.source != source {
            // Old rows cannot be acted on under the new playlist name.
            split.browser.replace(Vec::new());
        }
        split.source = source;
        split.folders.open = false;
        split.error = None;
        let catalog = self.library.path.clone();
        split.load = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { source.read_rows(&catalog) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let split = &mut deck.library.split;
                split.load = None;
                match result {
                    Ok(rows) => {
                        if refresh {
                            split.browser.reload_rows(rows);
                            split.reveal_selection(ScrollStrategy::Center);
                        } else {
                            split.browser.open_rows(rows);
                            split.browser.filter(&split.search.read(cx).text);
                            split.reveal_selection(ScrollStrategy::Top);
                        }
                    }
                    Err(error) => split.error = Some(format!("Could not read tracks: {error}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(in crate::desktop) fn load_split_track(&mut self, cx: &mut Context<Self>) {
        let browser = &self.library.split.browser;
        let Some(track) = browser
            .selected
            .and_then(|row| browser.tracks.get(row))
            .cloned()
        else {
            return;
        };
        if self.performance.active {
            self.load_performance_track(self.performance.target, Some(track), cx);
        } else {
            self.load_preview_track(track, cx);
        }
    }

    pub(in crate::desktop) fn render_split_browser(
        &self,
        tree: &PlaylistTree<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let split = &self.library.split;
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
                                let folders = &mut deck.library.split.folders;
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
