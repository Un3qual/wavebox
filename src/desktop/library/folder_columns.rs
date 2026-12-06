use std::collections::BTreeSet;

use gpui::{Context, ScrollHandle, SharedString, div, prelude::*, px, rgb};

use super::{PlaylistItem, PlaylistTree, PreviewDeck, library_row};
use crate::{
    CatalogPlaylist,
    desktop::{ACCENT, LINE, MUTED, SELECTED, TrackPane, WELL, header_button},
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
        self.reveal_depth(self.path.len());
    }

    fn reveal_depth(&self, depth: usize) {
        self.scroll.scroll_to_item(depth + 1);
    }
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
                deck.library.folder_columns.open = !deck.library.folder_columns.open;
                let browser = &deck.library.folder_columns;
                if browser.open {
                    browser.reveal_depth(deck.column_path(TrackPane::Main, browser).len());
                }
                cx.notify();
            }))
    }

    pub(in crate::desktop) fn render_folder_columns(
        &self,
        tree: &PlaylistTree<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.playlist_columns(tree, TrackPane::Main, cx)
            .h(px(122.0))
            .flex_none()
            .border_b_1()
            .border_color(rgb(LINE))
    }

    fn column_path<'a>(&'a self, pane: TrackPane, location: &'a FolderColumns) -> &'a [String] {
        if pane == TrackPane::Main && location.source.is_none() {
            &self.library.organizer.selected_folder
        } else {
            &location.path
        }
    }

    fn navigate_column(
        &mut self,
        pane: TrackPane,
        new_source: Option<&Option<String>>,
        path: &[String],
        cx: &mut Context<Self>,
    ) {
        let location = match pane {
            TrackPane::Main => &mut self.library.folder_columns,
            TrackPane::Split => &mut self.library.split.folders,
        };
        if let Some(source) = new_source {
            location.source.clone_from(source);
        }
        let destination = if pane == TrackPane::Main && location.source.is_none() {
            &mut self.library.organizer.selected_folder
        } else {
            &mut location.path
        };
        destination.clear();
        destination.extend_from_slice(path);
        location.reveal_depth(path.len());
        cx.notify();
    }

    pub(super) fn playlist_columns(
        &self,
        tree: &PlaylistTree<'_>,
        pane: TrackPane,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (id, location, width) = match pane {
            TrackPane::Main => (
                "playlist-folder-columns",
                &self.library.folder_columns,
                px(148.0),
            ),
            TrackPane::Split => (
                "split-folder-columns",
                &self.library.split.folders,
                px(crate::desktop::SECONDARY_PANE_MIN_WIDTH / 2.0),
            ),
        };
        let source = location.source.as_deref();
        let path = self.column_path(pane, location);
        div()
            .id(id)
            .w_full()
            .flex()
            .overflow_x_scroll()
            .track_scroll(&location.scroll)
            .bg(rgb(WELL))
            .child(
                column("playlist-folder-sources", width).children(
                    std::iter::once(None)
                        .chain(tree.sources.iter().copied().map(Some))
                        .enumerate()
                        .map(|(index, item)| {
                            let active = source == item;
                            let label = item.map_or("Wavebox", |source| tree.source_label(source));
                            let choice = item.map(str::to_owned);
                            library_row(("folder-column-source", index), label.to_owned().into())
                                .child(div().flex_none().text_color(rgb(MUTED)).child("›"))
                                .when(active, |row| row.bg(rgb(SELECTED)).text_color(rgb(ACCENT)))
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.navigate_column(pane, Some(&choice), &[], cx);
                                }))
                        }),
                ),
            )
            .children((0..=path.len()).map(|depth| {
                let children = tree
                    .children(&path[..depth])
                    .filter(|(item_source, _)| *item_source == source);
                let folders: BTreeSet<_> = children
                    .clone()
                    .filter_map(|(_, item)| match item {
                        PlaylistItem::Folder(folder) => folder.last().map(String::as_str),
                        _ => None,
                    })
                    .collect();
                let playlists = children.filter_map(|(_, item)| match item {
                    PlaylistItem::Playlist(playlist) => Some(playlist),
                    _ => None,
                });
                let empty = folders.is_empty() && playlists.clone().next().is_none();
                column(
                    SharedString::from(format!(
                        "playlist-folder-column:{source:?}:{:?}",
                        &path[..depth]
                    )),
                    width,
                )
                .when(empty, |column| {
                    column.child(
                        div()
                            .p_2()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Empty folder"),
                    )
                })
                .children(folders.into_iter().enumerate().map(|(index, name)| {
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
                            deck.navigate_column(pane, None, &child, cx);
                        }))
                }))
                .children(playlists.map(|playlist| {
                    self.catalog_playlist_row(
                        "folder-column-playlist",
                        playlist,
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(playlist.path.last().cloned().unwrap_or_default()),
                        pane,
                        cx,
                    )
                }))
            }))
    }
}

fn column(id: impl Into<gpui::ElementId>, width: gpui::Pixels) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(width)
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
            playlist(5, "/one/collection.xml", &[]),
            playlist(6, "/empty/collection.xml", &[]),
        ];
        let native = [vec!["Mixes".into(), "Empty".into()]];
        let path = ["Mixes".into()];
        let tree = PlaylistTree::new(&native, &playlists);
        assert!(!tree.sources.contains("/empty/collection.xml"));
        assert_eq!(
            tree.source_label("/one/collection.xml"),
            "one/collection.xml"
        );
        assert_eq!(
            tree.source_label("/two/collection.xml"),
            "two/collection.xml"
        );

        let children = |source, path| {
            tree.children(path)
                .filter(move |(item_source, _)| *item_source == source)
                .map(|(_, item)| item.path().last().unwrap().as_str())
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(children(None, &[]), BTreeSet::from(["Mixes"]));
        assert_eq!(
            children(Some("/one/collection.xml"), &[]),
            BTreeSet::from(["Mixes"])
        );
        assert_eq!(
            children(None, &path),
            BTreeSet::from(["Archive", "Empty", "Tonight"])
        );
        assert_eq!(
            children(Some("/one/collection.xml"), &path),
            BTreeSet::from(["Other set"])
        );
        assert_eq!(
            children(Some("/two/collection.xml"), &path),
            BTreeSet::from(["Different source"])
        );
    }
}
