use std::collections::BTreeSet;

use gpui::{
    Context, Entity, FocusHandle, ScrollStrategy, Task, UniformListScrollHandle, Window, div,
    prelude::*, px, relative, rgb, uniform_list,
};

use super::{
    BrowseRows, PreviewDeck, TextField, library_row, load_collection_rows, load_playlist_rows,
    playlist_label,
    track_actions::{DragPane, TrackDrag},
};
use crate::desktop::{
    ACCENT, AuditionTrack, Browser, LINE, LoadTrack, MUTED, NextTrack, PreviousTrack, SELECTED,
    SURFACE, SelectGesture, SortColumn, header_button, track_update::TrackUpdate,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Source {
    #[default]
    AllTracks,
    Playlist(i64),
}

pub(in crate::desktop) struct SplitBrowser {
    open: bool,
    picker: bool,
    folder: Vec<String>,
    source: Source,
    browser: Browser,
    search: Entity<TextField>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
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
            picker: false,
            folder: Vec::new(),
            source: Source::default(),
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
        self.picker = false;
        self.load = None;
    }

    pub(super) fn playlist_id(&self) -> Option<i64> {
        match self.source {
            Source::Playlist(id) => Some(id),
            Source::AllTracks => None,
        }
    }

    pub(super) fn tracks(&self) -> &Browser {
        &self.browser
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

    fn replace(&mut self, BrowseRows { rows, rules }: BrowseRows, query: &str) {
        if let Some(rules) = rules {
            self.browser.replace_smart(rows, rules);
        } else {
            self.browser.replace(rows);
        }
        self.browser.filter(query);
        self.reveal_selection(ScrollStrategy::Top);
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
                split.picker = false;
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
        if !self.library.split.open {
            return;
        }
        let source = self.library.split.source;
        let source = match source {
            Source::Playlist(id)
                if !self
                    .library
                    .playlists
                    .iter()
                    .any(|playlist| playlist.id == id) =>
            {
                Source::AllTracks
            }
            source => source,
        };
        self.read_split_source(source, true, cx);
    }

    fn read_split_source(&mut self, source: Source, refresh: bool, cx: &mut Context<Self>) {
        if let Source::Playlist(id) = source
            && !self
                .library
                .playlists
                .iter()
                .any(|playlist| playlist.id == id)
        {
            return;
        }
        let split = &mut self.library.split;
        if split.source != source {
            // Old rows cannot be acted on under the new playlist name.
            split.browser.replace(Vec::new());
        }
        split.source = source;
        split.picker = false;
        split.error = None;
        let catalog = self.library.path.clone();
        split.load = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match source {
                        Source::AllTracks => load_collection_rows(&catalog).map(BrowseRows::from),
                        Source::Playlist(id) => load_playlist_rows(&catalog, id),
                    }
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let split = &mut deck.library.split;
                split.load = None;
                match result {
                    Ok(rows) => {
                        let browser = &split.browser;
                        let selection = if refresh {
                            browser
                                .selected_positions()
                                .map(|row| (row, browser.tracks[row].id))
                                .collect::<Vec<_>>()
                        } else {
                            Vec::new()
                        };
                        let previous_primary = browser.selected;
                        let query = split.search.read(cx).text.clone();
                        split.replace(rows, &query);
                        let browser = &mut split.browser;
                        let mut restored = std::collections::BTreeSet::new();
                        let mut primary = None;
                        for (old, id) in selection {
                            let position = browser
                                .matches
                                .iter()
                                .copied()
                                .find(|&row| {
                                    row == old
                                        && browser.tracks[row].id == id
                                        && !restored.contains(&row)
                                })
                                .or_else(|| {
                                    browser.matches.iter().copied().find(|&row| {
                                        browser.tracks[row].id == id && !restored.contains(&row)
                                    })
                                });
                            if let Some(position) = position {
                                restored.insert(position);
                                if Some(old) == previous_primary {
                                    primary = Some(position);
                                }
                            }
                        }
                        if !restored.is_empty() {
                            browser.select_positions(&restored.into_iter().collect::<Vec<_>>());
                            if let Some(primary) = primary {
                                browser.select_for_command(primary, browser.generation);
                            }
                            split.reveal_selection(ScrollStrategy::Center);
                        }
                    }
                    Err(error) => split.error = Some(format!("Could not read tracks: {error}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn load_split_track(&mut self, cx: &mut Context<Self>) {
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

    fn audition_split_track(&mut self, cx: &mut Context<Self>) {
        let browser = &self.library.split.browser;
        let Some(track) = browser
            .selected
            .and_then(|index| browser.tracks.get(index))
            .cloned()
        else {
            return;
        };
        if self.performance.active {
            self.audition_on_headphones(track.id, &track.media, None, cx);
        } else if self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.track.id == track.id)
        {
            self.toggle(cx);
        } else {
            self.load_inline_preview(track, 0.0, cx);
        }
    }

    fn move_split_selection(&mut self, direction: isize, extend: bool, cx: &mut Context<Self>) {
        self.use_split_track_inspector(true);
        let split = &mut self.library.split;
        if extend {
            split.browser.extend_selection(direction);
        } else {
            split.browser.move_selection(direction);
        }
        split.reveal_selection(if direction < 0 {
            ScrollStrategy::Top
        } else {
            ScrollStrategy::Bottom
        });
        cx.notify();
    }

    pub(in crate::desktop) fn render_split_browser(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let split = &self.library.split;
        let title = match split.source {
            Source::AllTracks => "All Tracks".to_owned(),
            Source::Playlist(id) => self
                .library
                .playlists
                .iter()
                .find(|playlist| playlist.id == id)
                .map_or_else(
                    || "Playlists".to_owned(),
                    |playlist| playlist_label(&playlist.path),
                ),
        };
        let target = split.playlist_id().filter(|&id| {
            !self.performance.active
                && !self.library.busy
                && self.library.playlists.iter().any(|playlist| {
                    playlist.id == id && playlist.is_native() && playlist.smart_rules.is_none()
                })
        });
        let rows = split.browser.matches.len();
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
                            .when(split.picker, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.library.split.picker = !deck.library.split.picker;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().min_w_0().child(split.search.clone())),
            )
            .when(split.picker, |pane| {
                pane.child(self.split_folder_columns(cx))
            })
            .when_some(target.filter(|_| !split.picker), |pane, target| {
                self.playlist_track_drop_target(pane, target, cx)
            })
            .when(!split.picker && split.source == Source::AllTracks, |pane| {
                self.external_audio_drop_target(pane, None, cx)
            })
            .when(!split.picker, |pane| {
                pane.child(
                    div()
                        .h_6()
                        .flex_none()
                        .flex()
                        .items_center()
                        .px_3()
                        .bg(rgb(SURFACE))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(
                            self.split_sort_heading("Title", Some(SortColumn::Title), cx)
                                .flex_1()
                                .min_w_0(),
                        )
                        .child(
                            self.split_sort_heading("Artist", Some(SortColumn::Artist), cx)
                                .w(relative(0.26))
                                .min_w_0()
                                .truncate()
                                .pr_1(),
                        )
                        .child(
                            self.split_sort_heading("Key", Some(SortColumn::Key), cx)
                                .w_9()
                                .flex_none(),
                        )
                        .child(
                            self.split_sort_heading("BPM", Some(SortColumn::Bpm), cx)
                                .w_12()
                                .flex_none(),
                        )
                        .child(self.split_sort_heading("#", None, cx).w_6().flex_none()),
                )
                .child(
                    div()
                        .id("split-table-focus")
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .key_context("TrackTable")
                        .track_focus(&split.focus)
                        .focus(|style| style.border_color(rgb(ACCENT)))
                        .border_l_1()
                        .border_color(rgb(LINE))
                        .on_action(
                            cx.listener(|deck, _: &LoadTrack, _, cx| deck.load_split_track(cx)),
                        )
                        .on_action(cx.listener(|deck, _: &AuditionTrack, _, cx| {
                            deck.audition_split_track(cx)
                        }))
                        .on_action(cx.listener(|deck, _: &PreviousTrack, _, cx| {
                            deck.move_split_selection(-1, false, cx)
                        }))
                        .on_action(cx.listener(|deck, _: &NextTrack, _, cx| {
                            deck.move_split_selection(1, false, cx)
                        }))
                        .on_action(cx.listener(
                            |deck, _: &crate::desktop::ExtendPreviousTrack, _, cx| {
                                deck.move_split_selection(-1, true, cx)
                            },
                        ))
                        .on_action(cx.listener(
                            |deck, _: &crate::desktop::ExtendNextTrack, _, cx| {
                                deck.move_split_selection(1, true, cx)
                            },
                        ))
                        .when(rows > 0, |table| {
                            table.child(
                                uniform_list(
                                    "split-tracks",
                                    rows,
                                    cx.processor(|deck, range: std::ops::Range<usize>, _, cx| {
                                        range
                                            .filter_map(|row| {
                                                deck.library.split.browser.matches.get(row).copied()
                                            })
                                            .map(|index| deck.render_split_row(index, cx))
                                            .collect()
                                    }),
                                )
                                .track_scroll(split.scroll.clone())
                                .w_full()
                                .flex_1()
                                .min_h_0(),
                            )
                        })
                        .when(rows == 0, |table| {
                            table.child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .px_3()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child(if split.load.is_some() {
                                        "Reading tracks…"
                                    } else if total == 0 {
                                        "No tracks"
                                    } else {
                                        "No matching tracks"
                                    }),
                            )
                        }),
                )
                .child(
                    div()
                        .h_6()
                        .flex_none()
                        .px_3()
                        .flex()
                        .items_center()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .truncate()
                        .child(split.error.clone().unwrap_or_else(|| {
                            if rows == total {
                                format!("{rows} tracks")
                            } else {
                                format!("{rows} of {total} tracks")
                            }
                        })),
                )
            })
    }

    fn split_folder_columns(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let folder = &self.library.split.folder;
        let folders: BTreeSet<_> = self
            .library
            .organizer
            .folders
            .iter()
            .map(Vec::as_slice)
            .chain(self.library.playlists.iter().filter_map(|playlist| {
                if playlist.is_collection() {
                    return None;
                }
                playlist.path.split_last().map(|(_, parent)| parent)
            }))
            .filter_map(|path| path.strip_prefix(folder.as_slice())?.first().cloned())
            .collect();
        let playlists = self.library.playlists.iter().filter_map(|playlist| {
            let (title, parent) = playlist.path.split_last()?;
            (!playlist.is_collection() && parent == folder).then_some((playlist, title))
        });
        let parent_label = folder.last().map(|name| format!("‹ {name}"));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.split_source_row(Source::AllTracks, 0, "All Tracks".into(), false, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .id("split-folders")
                            .w_2_5()
                            .min_w_0()
                            .overflow_y_scroll()
                            .border_r_1()
                            .border_color(rgb(LINE))
                            .px_1()
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("Folders"),
                            )
                            .when_some(parent_label, |column, label| {
                                column.child(
                                    library_row(("split-folder-parent", 0), label.into()).on_click(
                                        cx.listener(|deck, _, _, cx| {
                                            deck.library.split.folder.pop();
                                            cx.notify();
                                        }),
                                    ),
                                )
                            })
                            .children(folders.into_iter().enumerate().map(|(index, folder)| {
                                library_row(("split-folder", index), format!("{folder} ›").into())
                                    .on_click(cx.listener(move |deck, _, _, cx| {
                                        deck.library.split.folder.push(folder.clone());
                                        cx.notify();
                                    }))
                            })),
                    )
                    .child(
                        div()
                            .id("split-playlist-options")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .px_1()
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("Playlists"),
                            )
                            .children(playlists.map(|(playlist, title)| {
                                self.split_source_row(
                                    Source::Playlist(playlist.id),
                                    playlist.id as usize,
                                    title.clone(),
                                    playlist.is_native() && playlist.smart_rules.is_none(),
                                    cx,
                                )
                            })),
                    ),
            )
    }

    fn split_source_row(
        &self,
        source: Source,
        index: usize,
        title: String,
        accepts_copy: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let row = library_row(("split-source-option", index), title.into())
            .when(self.library.split.source == source, |row| {
                row.bg(rgb(SELECTED))
            })
            .on_click(cx.listener(move |deck, _, window, cx| {
                deck.read_split_source(source, false, cx);
                deck.library.split.focus.focus(window);
            }));
        match source {
            Source::Playlist(id) if accepts_copy => self.playlist_track_drop_target(row, id, cx),
            Source::AllTracks => self.external_audio_drop_target(row, None, cx),
            _ => row,
        }
    }

    fn split_sort_heading(
        &self,
        label: &'static str,
        column: Option<SortColumn>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(("split-sort", column.map_or(0, |column| column as usize + 1)))
            .cursor_pointer()
            .child(format!(
                "{label}{}",
                column.map_or("", |column| self.library.split.browser.sort_arrow(column))
            ))
            .on_click(cx.listener(move |deck, _, window, cx| {
                let split = &mut deck.library.split;
                split.browser.sort(column);
                split.reveal_selection(ScrollStrategy::Center);
                split.focus.focus(window);
                cx.notify();
            }))
    }

    fn render_split_row(&self, index: usize, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let browser = &self.library.split.browser;
        let generation = browser.generation;
        let track = &browser.tracks[index];
        let row = div()
            .id(("split-track-row", index))
            .w_full()
            .h_7()
            .when(self.columns.larger_rows(), |row| row.h_9().text_base())
            .px_3()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgb(LINE))
            .cursor_pointer()
            .hover(|row| row.bg(rgb(SURFACE)))
            .when(browser.is_selected(index), |row| row.bg(rgb(SELECTED)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr_2()
                    .truncate()
                    .text_sm()
                    .child(track.title.clone()),
            )
            .child(
                div()
                    .w(relative(0.26))
                    .min_w_0()
                    .pr_1()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(SortColumn::Artist.text(track)),
            )
            .child(
                div()
                    .w_9()
                    .flex_none()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(SortColumn::Key.text(track)),
            )
            .child(
                div()
                    .w_12()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(SortColumn::Bpm.text(track)),
            )
            .child(
                div()
                    .w_6()
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(browser.row_number(index).to_string()),
            )
            .on_click(
                cx.listener(move |deck, event: &gpui::ClickEvent, window, cx| {
                    let split = &mut deck.library.split;
                    let modifiers = event.modifiers();
                    let gesture = if modifiers.shift {
                        SelectGesture::Range
                    } else if modifiers.secondary() {
                        SelectGesture::Toggle
                    } else {
                        SelectGesture::Single
                    };
                    let Some(load) =
                        split
                            .browser
                            .click(index, generation, event.click_count(), gesture)
                    else {
                        return;
                    };
                    split.focus.focus(window);
                    deck.use_split_track_inspector(true);
                    if load {
                        deck.load_split_track(cx);
                    }
                    cx.notify();
                }),
            );
        row.when(
            matches!(track.id, crate::desktop::TrackId::Catalog(_)),
            |row| {
                row.on_drag(
                    TrackDrag::for_row(
                        DragPane::Split,
                        browser,
                        self.library.split.playlist_id(),
                        index,
                    ),
                    |drag, _, _, cx| cx.new(|_| drag.clone()),
                )
            },
        )
    }
}
