use gpui::{
    Context, Div, IntoElement, ScrollStrategy, SharedString, Stateful, UniformListScrollHandle,
    assets::IconName, div, prelude::*, px, rgb, uniform_list,
};

use crate::catalog::catalog_track_by_id;
use crate::desktop::{
    Browser, LINE, LoadTrack, MUTED, NextTrack, PreviewDeck, PreviousTrack, SELECTED, SURFACE,
    Side, TrackId, header_button, icon_button,
};

use super::library_row;

struct QueueEntry {
    id: i64,
    title: SharedString,
    artist: Option<SharedString>,
}

#[derive(Default)]
pub(super) struct SetQueue {
    open: bool,
    entries: Vec<QueueEntry>,
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
}

impl SetQueue {
    fn add_selection(&mut self, browser: &Browser) {
        let mut added = browser
            .selected_positions()
            .filter_map(|row| {
                let track = &browser.tracks[row];
                let TrackId::Catalog(id) = track.id else {
                    return None;
                };
                Some((browser.visible_position(row)?, id, track))
            })
            .collect::<Vec<_>>();
        added.sort_unstable_by_key(|&(visible, _, _)| visible);
        if !added.is_empty() {
            self.selected = Some(self.entries.len());
            self.entries
                .extend(added.into_iter().map(|(_, id, track)| QueueEntry {
                    id,
                    title: track.title.clone().into(),
                    artist: track.artist.clone().map(Into::into),
                }));
            self.reveal_selection();
        }
    }

    fn reveal_selection(&self) {
        if let Some(selected) = self.selected {
            self.scroll.scroll_to_item(selected, ScrollStrategy::Center);
        }
    }

    fn select_adjacent(&mut self, direction: isize) {
        if let Some(last) = self.entries.len().checked_sub(1) {
            self.selected = Some(self.selected.map_or(0, |selected| {
                selected.saturating_add_signed(direction).min(last)
            }));
            self.reveal_selection();
        }
    }

    fn move_positions(&self, direction: isize) -> Option<(usize, usize)> {
        let selected = self.selected?;
        let target = selected.checked_add_signed(direction)?;
        (target < self.entries.len()).then_some((selected, target))
    }

    fn move_selected(&mut self, direction: isize) {
        if let Some((selected, target)) = self.move_positions(direction) {
            self.entries.swap(selected, target);
            self.selected = Some(target);
            self.reveal_selection();
        }
    }

    fn remove_selected(&mut self) {
        if let Some(selected) = self.selected {
            self.entries.remove(selected);
            self.selected = self
                .entries
                .len()
                .checked_sub(1)
                .map(|last| selected.min(last));
            self.reveal_selection();
        }
    }

    pub(super) fn track_ids(&self) -> Vec<i64> {
        self.entries.iter().map(|track| track.id).collect()
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn automix_queue(&self) -> Vec<i64> {
        self.library.queue.track_ids()
    }

    pub(in crate::desktop) fn queue_is_open(&self) -> bool {
        self.library.queue.open
    }

    pub(in crate::desktop) fn queue_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.library.queue.entries.len();
        let label = if count == 0 {
            "Set queue".to_owned()
        } else {
            format!("Set queue ({count})")
        };
        header_button("set-queue-toggle", label)
            .h_7()
            .px_2()
            .text_xs()
            .when(self.queue_is_open(), |button| button.bg(rgb(SELECTED)))
            .on_click(cx.listener(|deck, _, window, cx| {
                deck.library.queue.open = !deck.library.queue.open;
                if !deck.library.queue.open && deck.library.queue_focus.is_focused(window) {
                    deck.main.focus.focus(window, cx);
                }
                cx.notify();
            }))
    }

    fn load_queue_track(&mut self, side: Side, cx: &mut Context<Self>) {
        let queue = &self.library.queue;
        let Some(entry) = queue.selected.and_then(|row| queue.entries.get(row)) else {
            return;
        };
        match catalog_track_by_id(&self.library.path, entry.id) {
            Ok(Some(track)) => {
                if self.performance.active {
                    self.load_performance_track(side, Some(track.into()), cx);
                } else {
                    self.load_preview_track(track.into(), cx);
                }
            }
            Ok(None) => {
                self.library.message = Some(format!("{} is no longer in the catalog", entry.title));
                cx.notify();
            }
            Err(error) => {
                self.library.message = Some(format!("Could not read queued track: {error}"));
                cx.notify();
            }
        }
    }

    pub(in crate::desktop) fn queue_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let queue = &self.library.queue;
        let can_add = self
            .main
            .browser
            .selected_positions()
            .any(|row| matches!(self.main.browser.tracks[row].id, TrackId::Catalog(_)));
        let can_save = !self.library.busy && !queue.entries.is_empty();
        let has_selection = queue.selected.is_some();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .min_h_0()
            .border_t_1()
            .border_color(rgb(LINE))
            .key_context("SetQueue")
            .track_focus(&self.library.queue_focus)
            .on_action(cx.listener(|deck, _: &LoadTrack, _, cx| {
                deck.load_queue_track(deck.performance.target, cx);
            }))
            .on_action(cx.listener(|deck, _: &PreviousTrack, _, cx| {
                deck.library.queue.select_adjacent(-1);
                cx.notify();
            }))
            .on_action(cx.listener(|deck, _: &NextTrack, _, cx| {
                deck.library.queue.select_adjacent(1);
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .h_8()
                    .bg(rgb(SURFACE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .child("Set queue"),
                    )
                    .child(
                        queue_button("set-queue-add", "Add selected")
                            .when(!can_add, |button| button.opacity(0.4).cursor_default())
                            .when(can_add, |button| {
                                button.on_click(cx.listener(|deck, _, _, cx| {
                                    deck.library.queue.add_selection(&deck.main.browser);
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(self.queue_move_button(
                        "set-queue-up",
                        IconName::ChevronUp,
                        "Move up",
                        -1,
                        cx,
                    ))
                    .child(self.queue_move_button(
                        "set-queue-down",
                        IconName::ChevronDown,
                        "Move down",
                        1,
                        cx,
                    ))
                    .child(
                        icon_button("set-queue-remove", IconName::Close, "Remove from set queue")
                            .h_7()
                            .when(!has_selection, |button| {
                                button.opacity(0.4).cursor_default()
                            })
                            .when(has_selection, |button| {
                                button.on_click(cx.listener(|deck, _, _, cx| {
                                    deck.library.queue.remove_selected();
                                    cx.notify();
                                }))
                            }),
                    )
                    .when(!self.performance.active, |header| {
                        header.child(self.queue_load_button(
                            "set-queue-load-a",
                            "Load",
                            Side::A,
                            cx,
                        ))
                    })
                    .when(self.performance.active, |header| {
                        header.children(self.performance.shown_decks().map(|side| {
                            let (id, label) = [
                                ("set-queue-load-a", "Load A"),
                                ("set-queue-load-b", "Load B"),
                                ("set-queue-load-c", "Load C"),
                                ("set-queue-load-d", "Load D"),
                            ][side as usize];
                            self.queue_load_button(id, label, side, cx)
                        }))
                    })
                    .child(
                        queue_button("set-queue-save", "Save playlist…")
                            .when(!can_save, |button| button.opacity(0.4).cursor_default())
                            .when(can_save, |button| {
                                button.on_click(cx.listener(|deck, _, window, cx| {
                                    deck.start_queue_playlist_name(window, cx);
                                }))
                            }),
                    ),
            )
            .when(queue.entries.is_empty(), |panel| {
                panel.child(
                    div()
                        .h_7()
                        .px_3()
                        .flex()
                        .items_center()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("No tracks in the set queue"),
                )
            })
            .when(!queue.entries.is_empty(), |panel| {
                panel.child(
                    uniform_list(
                        "set-queue-tracks",
                        queue.entries.len(),
                        cx.processor(|deck, range: std::ops::Range<usize>, _, cx| {
                            range.map(|index| deck.queue_row(index, cx)).collect()
                        }),
                    )
                    .track_scroll(&queue.scroll)
                    .w_full()
                    .h(px(28.0 * queue.entries.len().min(3) as f32)),
                )
            })
    }

    fn queue_move_button(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        direction: isize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let can_move = self.library.queue.move_positions(direction).is_some();
        icon_button(id, icon, label)
            .h_7()
            .when(!can_move, |button| button.opacity(0.4).cursor_default())
            .when(can_move, |button| {
                button.on_click(cx.listener(move |deck, _, _, cx| {
                    deck.library.queue.move_selected(direction);
                    cx.notify();
                }))
            })
    }

    fn queue_load_button(
        &self,
        id: &'static str,
        label: &'static str,
        side: Side,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let has_selection = self.library.queue.selected.is_some();
        queue_button(id, label)
            .when(!has_selection, |button| {
                button.opacity(0.4).cursor_default()
            })
            .when(has_selection, |button| {
                button.on_click(cx.listener(move |deck, _, _, cx| deck.load_queue_track(side, cx)))
            })
    }

    fn queue_row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let queue = &self.library.queue;
        let entry = &queue.entries[index];
        library_row(("set-queue-track", index), entry.title.clone())
            .w_full()
            .px_3()
            .when(queue.selected == Some(index), |row| row.bg(rgb(SELECTED)))
            .when_some(entry.artist.clone(), |row, artist| {
                row.child(
                    div()
                        .w_1_3()
                        .flex_none()
                        .truncate()
                        .text_color(rgb(MUTED))
                        .child(artist),
                )
            })
            .on_click(
                cx.listener(move |deck, event: &gpui::ClickEvent, window, cx| {
                    deck.library.queue.selected = Some(index);
                    deck.library.queue_focus.focus(window, cx);
                    if event.click_count() == 2 {
                        deck.load_queue_track(deck.performance.target, cx);
                    }
                    cx.notify();
                }),
            )
    }
}

fn queue_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    header_button(id, label).px_2().h_7().text_xs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::save_setlist_playlist,
        catalog_playlist_tracks, catalog_tracks,
        desktop::{TrackRow, browser::SortColumn},
        fixture::FIXTURE_TRACKS,
        import_rekordbox_collection,
    };

    #[test]
    fn set_queue_saves_browser_selection_in_edited_order_with_repeats()
    -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let xml = directory.path().join("collection.xml");
        std::fs::write(
            &xml,
            r#"<DJ_PLAYLISTS><COLLECTION>
                <TRACK TrackID="1" Name="Bravo" Location="file://localhost/Missing/Bravo.wav"/>
                <TRACK TrackID="2" Name="Alpha" Location="file://localhost/Missing/Alpha.wav"/>
                <TRACK TrackID="3" Name="Charlie" Location="file://localhost/Missing/Charlie.wav"/>
            </COLLECTION></DJ_PLAYLISTS>"#,
        )?;
        import_rekordbox_collection(&xml, &catalog)?;

        let mut browser = Browser::default();
        browser.replace(
            catalog_tracks(&catalog)?
                .into_iter()
                .map(TrackRow::from)
                .collect(),
        );
        browser.sort(Some(SortColumn::Title));
        browser.select_positions(&[0, 1, 2]);
        let mut queue = SetQueue::default();
        queue.add_selection(&browser);
        assert_eq!(
            queue
                .entries
                .iter()
                .map(|entry| entry.title.as_str())
                .collect::<Vec<_>>(),
            ["Alpha", "Bravo", "Charlie"]
        );

        let bravo = browser
            .tracks
            .iter()
            .find(|track| track.title == "Bravo")
            .unwrap()
            .clone();
        browser.replace(vec![TrackRow::fixture(FIXTURE_TRACKS[0]), bravo]);
        browser.select_positions(&[0, 1]);
        queue.add_selection(&browser);
        queue.selected = Some(2);
        queue.remove_selected();
        queue.move_selected(-1);
        queue.move_selected(-1);
        queue.move_selected(-1);
        assert_eq!(queue.selected, Some(0));

        let playlist = save_setlist_playlist(&catalog, "Friday", &queue.track_ids())?;
        let tracks = catalog_playlist_tracks(&catalog, playlist)?;
        assert_eq!(
            tracks
                .iter()
                .map(|track| track.display_title())
                .collect::<Vec<_>>(),
            ["Bravo", "Alpha", "Bravo"]
        );
        assert_eq!(tracks[0].id, tracks[2].id);
        assert_eq!(
            catalog_track_by_id(&catalog, queue.entries[0].id)?.map(|track| track.id),
            Some(tracks[0].id)
        );
        Ok(())
    }
}
