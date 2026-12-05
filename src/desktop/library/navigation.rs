use std::collections::{BTreeMap, BTreeSet};

use gpui::{Context, Div, Stateful, div, prelude::*, rgb, uniform_list};
use serde::{Deserialize, Serialize};

use super::{PreviewDeck, TrackRow, TrackSource, library_row};
use crate::desktop::{ACCENT, MUTED, SELECTED, header_button, preferences};

const FILE: &str = "library-pins.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum Category {
    Artist,
    Album,
    Genre,
    DateAdded,
}

impl Category {
    fn label(self) -> &'static str {
        match self {
            Self::Artist => "Artist",
            Self::Album => "Album",
            Self::Genre => "Genre",
            Self::DateAdded => "Added",
        }
    }

    pub(in crate::desktop) fn value(self, track: &TrackRow) -> Option<&str> {
        let value = match self {
            Self::Artist => track.artist.as_deref(),
            Self::Album => track.album.as_deref(),
            Self::Genre => track.genre.as_deref(),
            Self::DateAdded => track.date_added.as_deref().and_then(|date| date.get(..7)),
        }?;
        let value = value.trim();
        (!value.is_empty()).then_some(value)
    }

    fn options(self, tracks: &[TrackRow]) -> Vec<(String, String)> {
        let mut names = BTreeMap::new();
        for name in tracks.iter().filter_map(|track| self.value(track)) {
            names
                .entry(name.to_lowercase())
                .or_insert_with(|| name.to_owned());
        }
        let mut options: Vec<_> = names.into_iter().collect();
        if self == Self::DateAdded {
            options.reverse();
        }
        options
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(super) enum Pin {
    Playlist(i64),
    Folder {
        source: Option<String>,
        path: Vec<String>,
    },
}

#[derive(Default)]
pub(super) struct Navigation {
    pins: BTreeSet<Pin>,
    folder: Option<Pin>,
    category: Option<Category>,
    options: Vec<(String, String)>,
    selected: Option<String>,
}

impl PreviewDeck {
    pub(in crate::desktop) fn restore_library_pins(&mut self) {
        match preferences::read(&self.library.path, FILE) {
            Ok(pins) => self.library.navigation.pins = pins,
            Err(error) => {
                self.library.message = Some(format!("Could not read library pins: {error}"))
            }
        }
    }

    pub(in crate::desktop) fn refresh_collection_categories(&mut self) {
        if self.library.source == TrackSource::AllTracks {
            let nav = &mut self.library.navigation;
            nav.options = nav
                .category
                .map_or_else(Vec::new, |category| category.options(&self.browser.tracks));
            let selected = nav
                .selected
                .clone()
                .filter(|value| nav.options.iter().any(|(key, _)| key == value));
            nav.selected = selected.clone();
            self.browser.browse_category(nav.category.zip(selected));
        }
    }

    fn select_collection_category(&mut self, category: Category, cx: &mut Context<Self>) {
        let nav = &mut self.library.navigation;
        let current = self.library.source == TrackSource::AllTracks;
        nav.category = (!current || nav.category != Some(category)).then_some(category);
        nav.selected = None;
        if current {
            self.refresh_collection_categories();
        } else {
            self.open_all_tracks(cx);
        }
        cx.notify();
    }

    pub(super) fn clear_collection_focus(&mut self) {
        self.library.navigation.selected = None;
        self.browser.browse_category(None);
    }

    pub(super) fn category_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = &self.library.navigation;
        let categories = [
            Category::Artist,
            Category::Album,
            Category::Genre,
            Category::DateAdded,
        ];
        div()
            .flex()
            .flex_col()
            .child(div().flex().px_1().children(categories.map(|category| {
                header_button(category.label(), category.label())
                    .text_xs()
                    .h_5()
                    .flex_1()
                    .min_w_0()
                    .px_0()
                    .when(
                        self.library.source == TrackSource::AllTracks
                            && nav.category == Some(category),
                        |button| button.bg(rgb(SELECTED)),
                    )
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        deck.select_collection_category(category, cx)
                    }))
            })))
            .when_some(
                nav.category
                    .filter(|_| self.library.source == TrackSource::AllTracks),
                |panel, category| {
                    panel
                        .child(
                            library_row(("category-all", 0), "All values".into())
                                .h_6()
                                .when(nav.selected.is_none(), |row| row.text_color(rgb(ACCENT)))
                                .on_click(cx.listener(|deck, _, window, cx| {
                                    deck.library.navigation.selected = None;
                                    deck.browser.browse_category(None);
                                    deck.table_focus.focus(window);
                                    cx.notify();
                                })),
                        )
                        .when(!nav.options.is_empty(), |panel| {
                            panel.child(
                                uniform_list(
                                    "category-values",
                                    nav.options.len(),
                                    cx.processor(
                                        move |deck, range: std::ops::Range<usize>, _, cx| {
                                            range
                                                .filter_map(|index| {
                                                    let nav = &deck.library.navigation;
                                                    let (key, label) = nav.options.get(index)?;
                                                    let chosen = nav.selected.as_ref() == Some(key);
                                                    let key = key.clone();
                                                    Some(
                                                        library_row(
                                                            ("category-value", index),
                                                            label.clone().into(),
                                                        )
                                                        .h_6()
                                                        .when(chosen, |row| {
                                                            row.bg(rgb(SELECTED))
                                                                .text_color(rgb(ACCENT))
                                                        })
                                                        .on_click(cx.listener(
                                                            move |deck, _, window, cx| {
                                                                deck.library.navigation.selected =
                                                                    Some(key.clone());
                                                                deck.browser.browse_category(Some(
                                                                    (category, key.clone()),
                                                                ));
                                                                deck.scroll.scroll_to_item(
                                                                    0,
                                                                    gpui::ScrollStrategy::Top,
                                                                );
                                                                deck.table_focus.focus(window);
                                                                cx.notify();
                                                            },
                                                        )),
                                                    )
                                                })
                                                .collect()
                                        },
                                    ),
                                )
                                .w_full()
                                .h(gpui::px(24.0 * nav.options.len().min(5) as f32)),
                            )
                        })
                },
            )
    }

    pub(super) fn pin_button(&self, pin: Pin, cx: &mut Context<Self>) -> Stateful<Div> {
        let pinned = self.library.navigation.pins.contains(&pin);
        header_button("library-pin", if pinned { "★" } else { "☆" })
            .h_5()
            .w_5()
            .px_0()
            .flex_none()
            .text_xs()
            .text_color(rgb(if pinned { ACCENT } else { MUTED }))
            .tooltip(move |_, cx| {
                cx.new(|_| {
                    crate::desktop::style::ControlHint(if pinned {
                        "Unpin"
                    } else {
                        "Pin to sidebar"
                    })
                })
                .into()
            })
            .on_click(cx.listener(move |deck, _, _, cx| {
                cx.stop_propagation();
                let nav = &mut deck.library.navigation;
                let mut pins = nav.pins.clone();
                if !pins.remove(&pin) {
                    pins.insert(pin.clone());
                }
                match preferences::write(&deck.library.path, FILE, &pins) {
                    Ok(()) => nav.pins = pins,
                    Err(error) => {
                        deck.library.message = Some(format!("Could not save pins: {error}"))
                    }
                }
                cx.notify();
            }))
    }

    pub(super) fn pinned_rows(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = &self.library.navigation;
        let mut panel = div().flex().flex_col();
        if nav.pins.is_empty() {
            return panel;
        }
        panel = panel.child(
            div()
                .px_2()
                .text_xs()
                .text_color(rgb(MUTED))
                .child("Pinned"),
        );
        if let Some(Pin::Folder { source, path }) = &nav.folder {
            panel = panel.child(
                library_row(("pins-back", 0), "‹ Pinned".into())
                    .h_6()
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.library.navigation.folder = None;
                        cx.notify();
                    })),
            );
            let mut children = BTreeSet::new();
            for playlist in self.library.playlists.iter().filter(|item| {
                source
                    .as_ref()
                    .map_or_else(|| item.is_native(), |source| &item.source == source)
                    && item.path.starts_with(path)
            }) {
                if playlist.path.len() == path.len() + 1 {
                    children.insert(Pin::Playlist(playlist.id));
                } else if playlist.path.len() > path.len() + 1 {
                    children.insert(Pin::Folder {
                        source: source.clone(),
                        path: playlist.path[..path.len() + 1].to_vec(),
                    });
                }
            }
            if source.is_none() {
                children.extend(
                    self.library
                        .organizer
                        .folders
                        .iter()
                        .filter(|folder| folder.starts_with(path) && folder.len() == path.len() + 1)
                        .map(|path| Pin::Folder {
                            source: None,
                            path: path.clone(),
                        }),
                );
            }
            if children.is_empty() {
                panel = panel.child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Folder is empty"),
                );
            }
            panel.children(
                children
                    .iter()
                    .enumerate()
                    .filter_map(|(i, pin)| self.pinned_row(i, pin, cx)),
            )
        } else {
            panel.children(
                nav.pins
                    .iter()
                    .enumerate()
                    .filter_map(|(i, pin)| self.pinned_row(i, pin, cx)),
            )
        }
    }

    fn pinned_row(&self, index: usize, pin: &Pin, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (title, drop_target) = match pin {
            Pin::Playlist(id) => {
                let playlist = self.library.playlists.iter().find(|item| item.id == *id)?;
                let target =
                    (playlist.is_native() && playlist.smart_rules.is_none()).then_some(*id);
                (playlist.path.last()?.clone(), target)
            }
            Pin::Folder { path, .. } => (format!("▸ {}", path.last()?), None),
        };
        let target = pin.clone();
        let row = library_row(("pinned-item", index), title.into())
            .h_6()
            .child(self.pin_button(pin.clone(), cx))
            .on_click(cx.listener(move |deck, _, window, cx| {
                match &target {
                    Pin::Playlist(id) => {
                        deck.open_playlist(*id, cx);
                        deck.table_focus.focus(window);
                    }
                    Pin::Folder { .. } => deck.library.navigation.folder = Some(target.clone()),
                }
                cx.notify();
            }));
        Some(row.when_some(drop_target, |row, id| {
            self.playlist_track_drop_target(row, id, cx)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_group_large_collections_case_insensitively_and_show_recent_months_first() {
        let fixture = crate::fixture::FIXTURE_TRACKS[0];
        let tracks = (0..25_000)
            .map(|index| {
                let mut row = TrackRow::fixture(fixture);
                row.artist = Some(format!("Artist {}", index % 8_000));
                row.date_added = Some(
                    if index % 2 == 0 {
                        "2025-02-11"
                    } else {
                        "2026-08-23"
                    }
                    .into(),
                );
                row
            })
            .collect::<Vec<_>>();
        assert_eq!(Category::Artist.options(&tracks).len(), 8_000);
        assert_eq!(
            Category::DateAdded.options(&tracks).first().unwrap().1,
            "2026-08"
        );
    }
}
