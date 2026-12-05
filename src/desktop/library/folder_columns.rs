use std::{collections::BTreeSet, path::Path};

use gpui::{Context, ScrollHandle, SharedString, div, prelude::*, px, rgb};

use super::{PreviewDeck, library_row};
use crate::{
    CatalogPlaylist,
    desktop::{ACCENT, LINE, MUTED, SELECTED, WELL, header_button},
};

#[derive(Default)]
pub(super) struct FolderColumns {
    pub(super) open: bool,
    source: Option<String>,
    path: Vec<String>,
    scroll: ScrollHandle,
}

impl FolderColumns {
    pub(super) fn reveal(&mut self, playlist: &CatalogPlaylist) {
        self.source = (!playlist.is_native()).then(|| playlist.source.clone());
        self.path = playlist
            .path
            .split_last()
            .map_or_else(Vec::new, |(_, parent)| parent.to_vec());
        self.scroll.scroll_to_item(self.path.len() + 1);
    }
}

struct FolderItems<'a> {
    folders: BTreeSet<&'a str>,
    playlists: Vec<(&'a CatalogPlaylist, &'a str)>,
}

fn folder_items<'a>(
    native_folders: &'a [Vec<String>],
    playlists: &'a [CatalogPlaylist],
    source: Option<&str>,
    parent: &[String],
) -> FolderItems<'a> {
    let mut children = FolderItems {
        folders: BTreeSet::new(),
        playlists: Vec::new(),
    };
    if source.is_none() {
        children.folders.extend(
            native_folders
                .iter()
                .filter_map(|folder| folder.strip_prefix(parent)?.first().map(String::as_str)),
        );
    }
    for playlist in playlists {
        if playlist.is_collection()
            || !source.map_or_else(|| playlist.is_native(), |source| playlist.source == source)
        {
            continue;
        }
        match playlist.path.strip_prefix(parent) {
            Some([title]) => children.playlists.push((playlist, title)),
            Some([folder, _, ..]) => {
                children.folders.insert(folder);
            }
            _ => {}
        }
    }
    children
}

impl PreviewDeck {
    pub(in crate::desktop) fn folder_columns_visible(&self) -> bool {
        self.library.folder_columns.open
            && !self.performance.active
            && self.library.import.is_none()
            && self.library.organizer.destination.is_none()
    }

    pub(super) fn folder_columns_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        header_button("playlist-folder-columns-toggle", "Folder Columns")
            .h_6()
            .px_2()
            .w_full()
            .justify_start()
            .text_xs()
            .when(self.library.folder_columns.open, |button| {
                button.bg(rgb(SELECTED))
            })
            .on_click(cx.listener(|deck, _, _, cx| {
                let browser = &mut deck.library.folder_columns;
                browser.open = !browser.open;
                if browser.open {
                    let depth = if browser.source.is_none() {
                        deck.library.organizer.selected_folder.len()
                    } else {
                        browser.path.len()
                    };
                    browser.scroll.scroll_to_item(depth + 1);
                }
                cx.notify();
            }))
    }

    pub(in crate::desktop) fn render_folder_columns(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = &self.library.folder_columns;
        let source = state.source.as_deref();
        let path = if source.is_none() {
            &self.library.organizer.selected_folder
        } else {
            &state.path
        };
        let sources: BTreeSet<_> = self
            .library
            .playlists
            .iter()
            .filter(|list| !list.is_native() && !list.is_collection())
            .map(|list| list.source.as_str())
            .collect();
        div()
            .id("playlist-folder-columns")
            .w_full()
            .h(px(122.0))
            .flex_none()
            .flex()
            .overflow_x_scroll()
            .track_scroll(&state.scroll)
            .bg(rgb(WELL))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                column("playlist-folder-sources").children(
                    std::iter::once(None)
                        .chain(sources.into_iter().map(Some))
                        .enumerate()
                        .map(|(index, item)| {
                            let active = source == item;
                            let label = item.map_or("Wavebox", |path| {
                                Path::new(path)
                                    .file_name()
                                    .and_then(|name| name.to_str())
                                    .unwrap_or(path)
                            });
                            let choice = item.map(str::to_owned);
                            library_row(("folder-column-source", index), label.to_owned().into())
                                .child(div().flex_none().text_color(rgb(MUTED)).child("›"))
                                .when(active, |row| row.bg(rgb(SELECTED)).text_color(rgb(ACCENT)))
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    let state = &mut deck.library.folder_columns;
                                    state.source.clone_from(&choice);
                                    state.path.clear();
                                    if choice.is_none() {
                                        deck.library.organizer.selected_folder.clear();
                                    }
                                    state.scroll.scroll_to_item(1);
                                    cx.notify();
                                }))
                        }),
                ),
            )
            .children((0..=path.len()).map(|depth| {
                let items = folder_items(
                    &self.library.organizer.folders,
                    &self.library.playlists,
                    source,
                    &path[..depth],
                );
                let empty = items.folders.is_empty() && items.playlists.is_empty();
                column(SharedString::from(format!(
                    "playlist-folder-column:{source:?}:{:?}",
                    &path[..depth]
                )))
                .when(empty, |column| {
                    column.child(
                        div()
                            .p_2()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Empty folder"),
                    )
                })
                .children(items.folders.into_iter().enumerate().map(|(index, name)| {
                    let active = path.get(depth).is_some_and(|part| part == name);
                    let child: Vec<_> = path[..depth]
                        .iter()
                        .cloned()
                        .chain([name.to_owned()])
                        .collect();
                    library_row(("folder-column-folder", index), name.to_owned().into())
                        .child(div().flex_none().text_color(rgb(MUTED)).child("›"))
                        .when(active, |row| row.bg(rgb(SELECTED)).text_color(rgb(ACCENT)))
                        .on_click(cx.listener(move |deck, _, _, cx| {
                            let state = &mut deck.library.folder_columns;
                            if state.source.is_none() {
                                deck.library.organizer.selected_folder.clone_from(&child);
                            } else {
                                state.path.clone_from(&child);
                            }
                            state.scroll.scroll_to_item(depth + 2);
                            cx.notify();
                        }))
                }))
                .children(items.playlists.into_iter().map(|(playlist, title)| {
                    let id = playlist.id;
                    let row = library_row(
                        ("folder-column-playlist", id as usize),
                        title.to_owned().into(),
                    )
                    .when(self.library.playlist_id() == Some(id), |row| {
                        row.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
                    })
                    .on_click(cx.listener(move |deck, _, window, cx| {
                        deck.open_playlist(id, cx);
                        deck.table_focus.focus(window);
                    }));
                    if playlist.is_native() && playlist.smart_rules.is_none() {
                        self.playlist_track_drop_target(row, id, cx)
                    } else {
                        row
                    }
                }))
            }))
    }
}

fn column(id: impl Into<gpui::ElementId>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(148.0))
        .h_full()
        .flex_none()
        .overflow_y_scroll()
        .border_r_1()
        .border_color(rgb(LINE))
        .px_1()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_folder_column_shows_immediate_children_from_its_source() {
        let playlist = |id, source: &str, path: &[&str]| CatalogPlaylist {
            id,
            source: source.into(),
            path: path.iter().map(|part| (*part).to_owned()).collect(),
            smart_rules: None,
        };
        let playlists = [
            playlist(1, "wavebox:local", &["Mixes", "Tonight"]),
            playlist(2, "wavebox:local", &["Mixes", "Archive", "Yesterday"]),
            playlist(3, "/one/collection.xml", &["Mixes", "Other set"]),
            playlist(4, "/two/collection.xml", &["Mixes", "Different source"]),
        ];
        let native = [vec!["Mixes".into(), "Empty".into()]];
        let path = ["Mixes".into()];
        let root = folder_items(&native, &playlists, None, &[]);
        assert_eq!(root.folders, BTreeSet::from(["Mixes"]));
        assert!(root.playlists.is_empty());
        let mixes = folder_items(&native, &playlists, None, &path);
        assert_eq!(mixes.folders, BTreeSet::from(["Archive", "Empty"]));
        assert_eq!(
            mixes
                .playlists
                .iter()
                .map(|(list, _)| list.id)
                .collect::<Vec<_>>(),
            [1]
        );
        let imported = folder_items(&native, &playlists, Some("/one/collection.xml"), &path);
        assert!(imported.folders.is_empty());
        assert_eq!(
            imported
                .playlists
                .iter()
                .map(|(list, _)| list.id)
                .collect::<Vec<_>>(),
            [3]
        );
    }
}
