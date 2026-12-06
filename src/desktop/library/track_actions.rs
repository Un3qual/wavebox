use gpui::{
    AnyElement, App, Context, Div, MouseButton, Render, SharedString, Stateful, WeakEntity, Window,
    component::{
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, DropdownMenu, PopupMenu},
    },
    div,
    prelude::*,
    rgb,
};

use crate::catalog::{PlaylistEntrySelection, PlaylistMove, append_catalog_tracks};

use super::{PreviewDeck, playlist_label};
use crate::desktop::{
    LINE, Media, SELECTED, SURFACE, TrackId, TrackPane, browser::Browser, dismiss_menu,
};

pub(super) struct TrackMenu {
    index: usize,
    generation: u64,
    popup: WeakEntity<PopupMenu>,
}

#[derive(Clone)]
pub(super) struct TrackDrag {
    pane: TrackPane,
    index: usize,
    generation: u64,
    source: Option<i64>,
    label: SharedString,
}

impl TrackDrag {
    pub(super) fn for_row(
        pane: TrackPane,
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
            TrackPane::Main => (main, main_id),
            TrackPane::Split => (split, split_id),
        };
        if !self.is_current_source(browser, playlist) {
            return Vec::new();
        }
        browser
            .command_entries(self.index, self.generation)
            .into_iter()
            .map(|entry| entry.track_id)
            .collect()
    }

    fn is_current_source(&self, browser: &Browser, playlist: Option<i64>) -> bool {
        self.source == playlist
            && self.generation == browser.generation
            && browser.visible_position(self.index).is_some()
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
    pub(in crate::desktop) fn dismiss_stale_track_menu(&mut self, cx: &mut App) {
        let browser = &self.main.browser;
        if self.library.track_menu.as_ref().is_some_and(|menu| {
            menu.generation != browser.generation || browser.selected != Some(menu.index)
        }) {
            self.dismiss_track_menu(cx);
        }
    }

    pub(in crate::desktop) fn dismiss_track_menu(&mut self, cx: &mut App) {
        dismiss_menu(self.library.track_menu.take().map(|menu| menu.popup), cx);
    }

    pub(in crate::desktop) fn render_track_actions(
        &self,
        pane: TrackPane,
        row: Stateful<Div>,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let browser = &self.pane(pane).browser;
        let track_id = browser.tracks[index].id;
        let generation = browser.generation;
        let row = row.when(matches!(track_id, TrackId::Catalog(_)), |row| {
            let source = match pane {
                TrackPane::Main => self.playlist_id(),
                TrackPane::Split => self.split.playlist_id(),
            };
            row.on_drag(
                TrackDrag::for_row(pane, browser, source, index),
                |drag, _, _, cx| cx.new(|_| drag.clone()),
            )
        });
        if pane == TrackPane::Split {
            return row.into_any_element();
        }

        let deck = cx.weak_entity();
        let open = move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
            let Some(deck) = deck.upgrade() else {
                return menu;
            };
            let popup = cx.weak_entity();
            deck.update(cx, |deck, cx| {
                if !deck.main.browser.select_for_command(index, generation) {
                    return menu;
                }
                dismiss_menu(deck.toolbar_menu.take(), cx);
                deck.dismiss_track_menu(cx);
                deck.library.track_menu = Some(TrackMenu {
                    index,
                    generation,
                    popup,
                });
                deck.main.focus.focus(window, cx);
                cx.notify();
                deck.track_popup(menu, index, generation, cx)
            })
        };
        let row = row.child(
            Button::new(("track-actions", index))
                .ghost()
                .label("⋯")
                .tooltip("Track actions")
                .w_6()
                .h_5()
                .px_0()
                .flex_none()
                .tab_stop(false)
                .dropdown_menu(open.clone()),
        );
        let row = if let TrackId::Catalog(track_id) = track_id {
            self.playlist_editor_drop_target(
                row,
                Some(PlaylistEntrySelection {
                    position: index,
                    track_id,
                }),
                cx,
            )
        } else {
            row
        };
        row.capture_any_mouse_down(cx.listener(
            move |deck, event: &gpui::MouseDownEvent, window, cx| {
                if event.button == MouseButton::Right && deck.main.browser.generation == generation
                {
                    deck.main.focus.focus(window, cx);
                }
            },
        ))
        .context_menu(open)
        .into_any_element()
    }

    pub(in crate::desktop) fn track_list_footer(
        &self,
        row: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.playlist_editor_drop_target(row, None, cx)
    }

    fn playlist_editor_drop_target(
        &self,
        row: Stateful<Div>,
        before: Option<PlaylistEntrySelection>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let generation = self.main.browser.generation;
        row.when_some(
            self.manual_playlist()
                .filter(|_| !self.library.busy && !self.performance.active),
            |row, target| {
                let view = cx.weak_entity();
                row.can_drop(move |value, _, cx| {
                    value.downcast_ref::<TrackDrag>().is_some_and(|drag| {
                        view.read_with(cx, |deck, _| {
                            deck.can_drop_in_playlist_editor(drag, target, generation)
                        })
                        .unwrap_or(false)
                    })
                })
                .drag_over::<TrackDrag>(move |style, _, _, _| {
                    if before.is_some() {
                        style.border_color(rgb(crate::desktop::ACCENT))
                    } else {
                        style.bg(rgb(SELECTED))
                    }
                })
                .on_drop(
                    cx.listener(move |deck, drag: &TrackDrag, _, cx| match drag.pane {
                        TrackPane::Main => {
                            let entries = deck
                                .main
                                .browser
                                .command_entries(drag.index, drag.generation);
                            if !entries.is_empty() {
                                deck.reorder_tracks(target, entries, before, cx);
                            }
                        }
                        TrackPane::Split => deck.copy_dragged_tracks(drag, target, cx),
                    }),
                )
            },
        )
    }

    fn can_drop_in_playlist_editor(&self, drag: &TrackDrag, target: i64, generation: u64) -> bool {
        if self.performance.active
            || self.library.busy
            || self.main.browser.generation != generation
            || self.manual_playlist() != Some(target)
            || !self
                .track_from_drag(drag)
                .is_some_and(|track| matches!(track.id, TrackId::Catalog(_)))
        {
            return false;
        }
        match drag.pane {
            TrackPane::Main => {
                drag.source == Some(target)
                    && self.main.browser.sort_column().is_none()
                    && self.main.browser.matches.len() == self.main.browser.tracks.len()
            }
            TrackPane::Split => drag.source != Some(target),
        }
    }

    /// A deck takes the row under the pointer, even when that row is part of a selection.
    fn track_from_drag(&self, drag: &TrackDrag) -> Option<&crate::desktop::TrackRow> {
        let (browser, playlist) = match drag.pane {
            TrackPane::Main => (&self.main.browser, self.playlist_id()),
            TrackPane::Split if self.library.split_open => {
                (&self.split.browser, self.split.playlist_id())
            }
            TrackPane::Split => return None,
        };
        if !drag.is_current_source(browser, playlist) {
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
                view.main.focus.focus(window, cx);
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
        let split = &self.split;
        if drag.pane == TrackPane::Split && !self.library.split_open {
            return;
        }
        let tracks = drag.resolve(
            &self.main.browser,
            &split.browser,
            self.playlist_id(),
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
        let visible = self.playlist_id() == Some(target);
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

    fn track_popup(
        &self,
        menu: PopupMenu,
        index: usize,
        generation: u64,
        cx: &Context<Self>,
    ) -> PopupMenu {
        let track = &self.main.browser.tracks[index];
        let can_edit = !self.performance.active && !self.library.busy;
        let load = if self.performance.active {
            format!("Load to {}", self.performance.target.label())
        } else {
            "Load in Preparation".into()
        };
        let remove = if self.main.browser.selected_positions().count() > 1 {
            "Remove selected entries"
        } else {
            "Remove from playlist"
        };
        let item = |label: &str, action: fn(&mut Self, &mut Context<Self>)| {
            Self::menu_item(
                label.to_owned(),
                move |deck, window, cx| {
                    if deck.main.browser.generation == generation
                        && deck.main.browser.selected == Some(index)
                    {
                        deck.main.focus.focus(window, cx);
                        action(deck, cx);
                    }
                },
                cx,
            )
        };
        menu.min_w(gpui::px(208.0))
            .action_context(self.main.focus.clone())
            .when(!matches!(track.media, Media::Unavailable { .. }), |menu| {
                menu.item(item(&load, Self::load_selected))
            })
            .when(can_edit && self.has_metadata_selection(), |menu| {
                menu.item(item("Edit metadata…", Self::open_metadata))
            })
            .when(can_edit && self.can_copy_tracks(), |menu| {
                menu.item(item("Copy to playlist…", Self::choose_track_copy))
            })
            .when(can_edit && self.manual_playlist().is_some(), |menu| {
                menu.item(item(remove, Self::remove_tracks))
                    .item(item("Move up in playlist", |deck, cx| {
                        deck.move_tracks(PlaylistMove::Up, cx)
                    }))
                    .item(item("Move down in playlist", |deck, cx| {
                        deck.move_tracks(PlaylistMove::Down, cx)
                    }))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{TrackRow, browser::SelectGesture};

    #[test]
    fn playlist_drop_source_expires_when_the_browser_changes() {
        let mut browser = Browser::default();
        let mut track = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[0]);
        track.id = TrackId::Catalog(12);
        browser.replace(vec![track.clone()]);
        let drag = TrackDrag::for_row(TrackPane::Split, &browser, Some(4), 0);
        assert!(drag.is_current_source(&browser, Some(4)));
        assert!(!drag.is_current_source(&browser, Some(5)));
        browser.replace(vec![track]);
        assert!(!drag.is_current_source(&browser, Some(4)));
    }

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
        let drag = TrackDrag::for_row(TrackPane::Split, &right, Some(4), 0);
        assert_eq!(drag.resolve(&left, &right, Some(3), Some(4)), [38, 38]);
        assert!(drag.resolve(&left, &right, Some(3), Some(5)).is_empty());
        right.replace(vec![right_track]);
        assert!(drag.resolve(&left, &right, Some(3), Some(4)).is_empty());
    }
}
