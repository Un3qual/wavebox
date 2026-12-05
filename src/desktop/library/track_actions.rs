use gpui::{
    Context, Div, IntoElement, MouseButton, Pixels, Point, Render, SharedString, Stateful, Window,
    anchored, deferred, div, prelude::*, rgb,
};

use crate::catalog::{PlaylistEntrySelection, PlaylistMove, append_catalog_tracks};

use super::{PreviewDeck, library_row, playlist_label};
use crate::desktop::{LINE, Media, SELECTED, SURFACE, TrackId, browser::Browser, header_button};

#[derive(Clone, Copy)]
pub(in crate::desktop) struct TrackMenu {
    index: usize,
    generation: u64,
    position: Point<Pixels>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DragPane {
    Main,
    Split,
}

#[derive(Clone)]
pub(super) struct TrackDrag {
    pane: DragPane,
    index: usize,
    generation: u64,
    source: Option<i64>,
    label: SharedString,
}

impl TrackDrag {
    pub(super) fn for_row(
        pane: DragPane,
        browser: &Browser,
        source: Option<i64>,
        index: usize,
    ) -> Self {
        let count = if browser.is_selected(index) {
            browser.selected_positions().count()
        } else {
            1
        };
        let label = if count > 1 {
            format!("{count} tracks").into()
        } else {
            browser.tracks[index].title.clone().into()
        };
        Self {
            pane,
            index,
            generation: browser.generation,
            source,
            label,
        }
    }

    fn resolve(
        &self,
        main: &Browser,
        split: &Browser,
        main_id: Option<i64>,
        split_id: Option<i64>,
    ) -> Vec<i64> {
        let (browser, playlist) = match self.pane {
            DragPane::Main => (main, main_id),
            DragPane::Split => (split, split_id),
        };
        if self.source != playlist {
            return Vec::new();
        }
        browser
            .command_entries(self.index, self.generation)
            .into_iter()
            .map(|entry| entry.track_id)
            .collect()
    }
}

impl Render for TrackDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w_64()
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SELECTED))
            .text_sm()
            .truncate()
            .child(self.label.clone())
    }
}

impl Browser {
    fn command_entries(&self, index: usize, generation: u64) -> Vec<PlaylistEntrySelection> {
        if self.generation != generation || self.visible_position(index).is_none() {
            return Vec::new();
        }
        let entry = |position| {
            let track: &crate::desktop::TrackRow = self.tracks.get(position)?;
            let TrackId::Catalog(track_id) = track.id else {
                return None;
            };
            Some(PlaylistEntrySelection { position, track_id })
        };
        if self.is_selected(index) {
            self.selected_positions().filter_map(entry).collect()
        } else {
            entry(index).into_iter().collect()
        }
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn render_track_actions(
        &self,
        row: Stateful<Div>,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let generation = self.browser.generation;
        let track = &self.browser.tracks[index];
        let track_id = track.id;
        let row = row
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |deck, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    deck.open_track_menu(index, generation, event.position, window, cx);
                }),
            )
            .child(
                header_button("track-actions", "⋯")
                    .tooltip(|_, cx| {
                        cx.new(|_| crate::desktop::style::ControlHint("Track actions"))
                            .into()
                    })
                    .w_6()
                    .h_5()
                    .px_0()
                    .flex_none()
                    .on_click(
                        cx.listener(move |deck, event: &gpui::ClickEvent, window, cx| {
                            cx.stop_propagation();
                            deck.open_track_menu(index, generation, event.position(), window, cx);
                        }),
                    ),
            );
        let row = if matches!(track.id, TrackId::Catalog(_))
            || (self.performance.active && matches!(track.media, Media::Fixture(_)))
        {
            row.on_drag(
                TrackDrag::for_row(
                    DragPane::Main,
                    &self.browser,
                    self.library.playlist_id(),
                    index,
                ),
                |drag, _, _, cx| cx.new(|_| drag.clone()),
            )
        } else {
            row
        };
        let target = self.manual_playlist();
        let can_reorder = self.can_reorder_tracks();
        row.when_some(
            target.filter(|_| !self.library.busy && !self.performance.active),
            |row, target| {
                row.drag_over::<TrackDrag>(move |style, drag, _, _| {
                    let reorder =
                        can_reorder && drag.pane == DragPane::Main && drag.generation == generation;
                    let copy = drag.pane == DragPane::Split && drag.source != Some(target);
                    if reorder || copy {
                        style.border_color(rgb(crate::desktop::ACCENT))
                    } else {
                        style
                    }
                })
                .on_drop(cx.listener(move |deck, drag: &TrackDrag, _, cx| {
                    if drag.pane == DragPane::Split && deck.manual_playlist() == Some(target) {
                        deck.copy_dragged_tracks(drag, target, cx);
                    } else if let TrackId::Catalog(track_id) = track_id {
                        deck.drop_before_track(
                            drag,
                            generation,
                            Some(PlaylistEntrySelection {
                                position: index,
                                track_id,
                            }),
                            cx,
                        );
                    }
                }))
            },
        )
    }

    pub(in crate::desktop) fn track_list_footer(
        &self,
        row: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let generation = self.browser.generation;
        let can_reorder = self.can_reorder_tracks();
        row.when_some(
            self.manual_playlist()
                .filter(|_| !self.library.busy && !self.performance.active),
            |row, target| {
                row.drag_over::<TrackDrag>(move |style, drag, _, _| {
                    let reorder =
                        can_reorder && drag.pane == DragPane::Main && drag.generation == generation;
                    let copy = drag.pane == DragPane::Split && drag.source != Some(target);
                    if reorder || copy {
                        style.bg(rgb(SELECTED))
                    } else {
                        style
                    }
                })
                .on_drop(cx.listener(move |deck, drag: &TrackDrag, _, cx| {
                    if drag.pane == DragPane::Split && deck.manual_playlist() == Some(target) {
                        deck.copy_dragged_tracks(drag, target, cx);
                    } else {
                        deck.drop_before_track(drag, generation, None, cx);
                    }
                }))
            },
        )
    }

    fn can_reorder_tracks(&self) -> bool {
        !self.performance.active
            && !self.library.busy
            && self.manual_playlist().is_some()
            && self.browser.sort_column().is_none()
            && self.browser.matches.len() == self.browser.tracks.len()
    }

    fn drop_before_track(
        &mut self,
        drag: &TrackDrag,
        generation: u64,
        before: Option<PlaylistEntrySelection>,
        cx: &mut Context<Self>,
    ) {
        if drag.pane != DragPane::Main
            || !self.can_reorder_tracks()
            || self.browser.generation != generation
            || drag.source != self.library.playlist_id()
        {
            return;
        }
        let entries = self.browser.command_entries(drag.index, drag.generation);
        let Some(playlist) = drag.source else { return };
        if !entries.is_empty() {
            self.reorder_tracks(playlist, entries, before, cx);
        }
    }

    /// A deck takes the row under the pointer, even when that row is part of a selection.
    fn track_from_drag(&self, drag: &TrackDrag) -> Option<&crate::desktop::TrackRow> {
        let (browser, playlist) = match drag.pane {
            DragPane::Main => (&self.browser, self.library.playlist_id()),
            DragPane::Split if self.library.split.open() => (
                self.library.split.tracks(),
                self.library.split.playlist_id(),
            ),
            DragPane::Split => return None,
        };
        if drag.source != playlist
            || drag.generation != browser.generation
            || browser.visible_position(drag.index).is_none()
        {
            return None;
        }
        browser.tracks.get(drag.index)
    }

    pub(in crate::desktop) fn deck_drop_target(
        &self,
        deck: Stateful<Div>,
        side: crate::desktop::Side,
        playing: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        deck.drag_over::<TrackDrag>(move |style, _, _, _| {
            style.bg(rgb(if playing { SURFACE } else { SELECTED }))
        })
        .on_drop(cx.listener(move |view, drag: &TrackDrag, window, cx| {
            if let Some(track) = view.track_from_drag(drag).cloned() {
                view.load_dropped_performance_track(side, track, cx);
                view.table_focus.focus(window);
            }
        }))
    }

    pub(super) fn playlist_track_drop_target(
        &self,
        row: Stateful<Div>,
        target: i64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.external_audio_drop_target(row, Some(target), cx).when(
            !self.library.busy && !self.performance.active,
            |row| {
                row.drag_over::<TrackDrag>(move |style, drag, _, _| {
                    if drag.source != Some(target) {
                        style.bg(rgb(SELECTED))
                    } else {
                        style
                    }
                })
                .on_drop(cx.listener(move |deck, drag: &TrackDrag, _, cx| {
                    deck.copy_dragged_tracks(drag, target, cx);
                }))
            },
        )
    }

    pub(super) fn copy_dragged_tracks(
        &mut self,
        drag: &TrackDrag,
        target: i64,
        cx: &mut Context<Self>,
    ) {
        if self.library.busy || self.performance.active || drag.source == Some(target) {
            return;
        }
        let split = &self.library.split;
        if drag.pane == DragPane::Split && !split.open() {
            return;
        }
        let tracks = drag.resolve(
            &self.browser,
            split.tracks(),
            self.library.playlist_id(),
            split.playlist_id(),
        );
        if tracks.is_empty() {
            return;
        }
        let Some(playlist) = self.library.playlists.iter().find(|playlist| {
            playlist.id == target && playlist.is_native() && playlist.smart_rules.is_none()
        }) else {
            return;
        };
        let title = playlist_label(&playlist.path);
        let visible = self.library.playlist_id() == Some(target);
        self.change_playlist(cx, move |catalog| {
            append_catalog_tracks(&catalog, target, &tracks)?;
            let unit = if tracks.len() == 1 { "track" } else { "tracks" };
            let message = format!("Copied {} {unit} to {title}", tracks.len());
            if visible {
                let mut change = super::local::Change::open(target);
                change.message = Some(message);
                Ok(change)
            } else {
                Ok(super::local::Change::message(message))
            }
        });
    }

    fn open_track_menu(
        &mut self,
        index: usize,
        generation: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.browser.select_for_command(index, generation) {
            return;
        }
        self.library.track_menu = Some(TrackMenu {
            index,
            generation,
            position,
        });
        self.table_focus.focus(window);
        cx.notify();
    }

    pub(in crate::desktop) fn render_track_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let TrackMenu {
            index,
            generation,
            position,
        } = self.library.track_menu?;
        if self.browser.generation != generation || self.browser.selected != Some(index) {
            return None;
        }
        let track = self.browser.tracks.get(index)?;
        let available = !matches!(track.media, Media::Unavailable { .. });
        let can_edit = !self.performance.active && !self.library.busy;
        let can_copy = can_edit && self.can_copy_tracks();
        let can_remove = can_edit && self.manual_playlist().is_some();
        let entries = self.browser.selected_positions().count();
        let load_label = if self.performance.active {
            format!("Load to {}", self.performance.target.label())
        } else {
            "Load in Preparation".to_owned()
        };
        let menu = div()
            .id("track-context-menu")
            .occlude()
            .w(gpui::px(208.0))
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|deck, _, _, cx| {
                deck.library.track_menu = None;
                cx.notify();
            }))
            .when(available, |menu| {
                menu.child(self.track_menu_item(0, load_label, Self::load_selected, cx))
            })
            .when(can_edit && self.has_metadata_selection(), |menu| {
                menu.child(self.track_menu_item(1, "Edit metadata…", Self::open_metadata, cx))
            })
            .when(can_copy, |menu| {
                menu.child(self.track_menu_item(
                    2,
                    "Copy to playlist…",
                    Self::choose_track_copy,
                    cx,
                ))
            })
            .when(can_remove, |menu| {
                menu.child(self.track_menu_item(
                    3,
                    if entries > 1 {
                        "Remove selected entries"
                    } else {
                        "Remove from playlist"
                    },
                    Self::remove_tracks,
                    cx,
                ))
                .child(self.track_menu_item(
                    4,
                    "Move up in playlist",
                    |deck, cx| deck.move_tracks(PlaylistMove::Up, cx),
                    cx,
                ))
                .child(self.track_menu_item(
                    5,
                    "Move down in playlist",
                    |deck, cx| deck.move_tracks(PlaylistMove::Down, cx),
                    cx,
                ))
            });
        Some(div().absolute().child(
            deferred(anchored().position(position).snap_to_window().child(menu)).with_priority(1),
        ))
    }

    fn track_menu_item(
        &self,
        id: usize,
        label: impl Into<SharedString>,
        action: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        library_row(("track-context-action", id), label.into())
            .h_7()
            .on_click(cx.listener(move |deck, _, _, cx| {
                let Some(menu) = deck.library.track_menu.take() else {
                    return;
                };
                if deck.browser.generation == menu.generation
                    && deck.browser.selected == Some(menu.index)
                {
                    action(deck, cx);
                }
                cx.notify();
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{TrackRow, browser::SelectGesture};

    #[test]
    fn split_drag_uses_its_own_generation_and_keeps_repeated_entries() {
        let mut left = Browser::default();
        let mut right = Browser::default();
        let mut left_track = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[0]);
        left_track.id = TrackId::Catalog(12);
        let mut right_track = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[1]);
        right_track.id = TrackId::Catalog(38);
        left.replace(vec![left_track]);
        right.replace(vec![right_track.clone(), right_track.clone()]);
        let generation = right.generation;
        right.click(1, generation, 1, SelectGesture::Range);
        let drag = TrackDrag::for_row(DragPane::Split, &right, Some(4), 0);
        assert_eq!(drag.resolve(&left, &right, Some(3), Some(4)), [38, 38]);
        assert!(drag.resolve(&left, &right, Some(3), Some(5)).is_empty());
        right.replace(vec![right_track]);
        assert!(drag.resolve(&left, &right, Some(3), Some(4)).is_empty());
    }
}
