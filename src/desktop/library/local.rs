use std::{collections::HashSet, path::PathBuf};

use gpui::{
    Context, Div, ExternalPaths, IntoElement, PathPromptOptions, ScrollStrategy, Stateful, Window,
    div, prelude::*, px, rgb,
};

use crate::catalog::{
    PlaylistEntrySelection, PlaylistMove, SmartPlaylistRules, add_local_audio_with_ids,
    append_catalog_tracks, catalog_native_folders, catalog_playlists, create_native_folder,
    create_native_playlist_in, create_smart_playlist, import_audio_sources, move_playlist_entries,
    organize_native_playlist, remove_playlist_entries, save_setlist_playlist,
    save_smart_playlist_rules,
};

use super::{
    PreviewDeck, TrackSource, analysis::AnalysisScope, library_row, load_collection_rows,
    load_playlist_rows, playlist_label, prepare_catalog,
};
use crate::desktop::{Icon, LINE, MUTED, SELECTED, TrackId, header_button, icon_button};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Default)]
pub(in crate::desktop) struct Organizer {
    pub(in crate::desktop) folders: Vec<Vec<String>>,
    pub(super) selected_folder: Vec<String>,
    collapsed: HashSet<Vec<String>>,
    pub(in crate::desktop) open: bool,
    name_edit: Option<NameEdit>,
    pub(super) destination: Option<Destination>,
}

impl Organizer {
    pub(super) fn naming(&self) -> bool {
        self.name_edit.is_some()
    }

    pub(super) fn cancel_edit(&mut self) {
        self.name_edit = None;
        self.destination = None;
    }
}

#[derive(Clone)]
enum NameEdit {
    Playlist(Vec<String>),
    SetQueue,
    SmartPlaylist {
        folder: Vec<String>,
        rules: SmartPlaylistRules,
    },
    Folder(Vec<String>),
    Rename {
        playlist: i64,
        folder: Vec<String>,
    },
}

#[derive(Clone)]
pub(super) enum Destination {
    Copy {
        source: Option<i64>,
        tracks: Vec<i64>,
    },
    Move {
        playlist: i64,
        name: String,
    },
}

pub(super) struct Change {
    active: Option<i64>,
    pub(super) message: Option<String>,
    select: Vec<usize>,
    folder: Option<Vec<String>>,
    pub(super) import_analysis: Option<AnalysisScope>,
}

impl Change {
    pub(super) fn message(message: String) -> Self {
        Self {
            active: None,
            message: Some(message),
            select: Vec::new(),
            folder: None,
            import_analysis: None,
        }
    }

    pub(super) fn open(id: i64) -> Self {
        Self {
            active: Some(id),
            message: None,
            select: Vec::new(),
            folder: None,
            import_analysis: None,
        }
    }
}

impl PreviewDeck {
    fn active_native_playlist(&self) -> Option<&crate::CatalogPlaylist> {
        self.library
            .active_playlist()
            .filter(|playlist| playlist.is_native())
    }

    pub(super) fn manual_playlist(&self) -> Option<i64> {
        self.active_native_playlist()
            .filter(|playlist| playlist.smart_rules.is_none())
            .map(|playlist| playlist.id)
    }

    pub(in crate::desktop) fn has_native_playlist(&self) -> bool {
        self.active_native_playlist().is_some()
    }

    pub(super) fn start_playlist_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.library.organizer.selected_folder.clone();
        self.edit_name(NameEdit::Playlist(folder), String::new(), window, cx);
    }

    pub(super) fn start_queue_playlist_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_name(NameEdit::SetQueue, String::new(), window, cx);
    }

    pub(in crate::desktop) fn start_smart_playlist_name(
        &mut self,
        rules: SmartPlaylistRules,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.library.organizer.selected_folder.clone();
        self.edit_name(
            NameEdit::SmartPlaylist { folder, rules },
            String::new(),
            window,
            cx,
        );
    }

    pub(in crate::desktop) fn update_smart_playlist(
        &mut self,
        rules: SmartPlaylistRules,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.library.playlist_id() {
            self.change_playlist(cx, move |catalog| {
                save_smart_playlist_rules(&catalog, id, &rules)?;
                Ok(Change::open(id))
            });
        }
    }

    pub(super) fn start_folder_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.library.organizer.selected_folder.clone();
        self.edit_name(NameEdit::Folder(parent), String::new(), window, cx);
    }

    fn rename_playlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(playlist) = self.active_native_playlist()
            && let Some((name, folder)) = playlist.path.split_last()
        {
            self.edit_name(
                NameEdit::Rename {
                    playlist: playlist.id,
                    folder: folder.to_vec(),
                },
                name.clone(),
                window,
                cx,
            );
        }
    }

    fn edit_name(
        &mut self,
        edit: NameEdit,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.busy {
            return;
        }
        self.library.organizer.destination = None;
        self.library.organizer.name_edit = Some(edit);
        self.library.message = None;
        self.library
            .name
            .update(cx, |input, cx| input.set_text(text, cx));
        window.focus(&self.library.name.read(cx).focus);
        cx.notify();
    }

    pub(super) fn playlist_name_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match &self.library.organizer.name_edit {
            Some(NameEdit::Playlist(folder)) => creation_label("New playlist", folder),
            Some(NameEdit::SetQueue) => "Save set queue as playlist".into(),
            Some(NameEdit::SmartPlaylist { folder, .. }) => {
                creation_label("New smart playlist", folder)
            }
            Some(NameEdit::Folder(parent)) => creation_label("New folder", parent),
            Some(NameEdit::Rename { .. }) => "Rename playlist".into(),
            None => String::new(),
        };
        let submit = if matches!(
            self.library.organizer.name_edit,
            Some(NameEdit::Rename { .. } | NameEdit::SetQueue)
        ) {
            "Save"
        } else {
            "Create"
        };
        div()
            .px_2()
            .pb_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .truncate()
                    .child(title),
            )
            .child(self.library.name.clone())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .child(
                        header_button("cancel-playlist-name", "Cancel")
                            .h_7()
                            .px_1()
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.library.organizer.name_edit = None;
                                window.focus(&deck.table_focus);
                                cx.notify();
                            })),
                    )
                    .child(
                        header_button("create-playlist", submit)
                            .h_7()
                            .px_1()
                            .on_click(cx.listener(|deck, _, _, cx| deck.create_playlist(cx))),
                    ),
            )
    }

    pub(in crate::desktop) fn create_playlist(&mut self, cx: &mut Context<Self>) {
        if self.library.busy || self.library.name.read(cx).composing() {
            return;
        }
        let Some(edit) = self.library.organizer.name_edit.clone() else {
            return;
        };
        let name = self.library.name.read(cx).text.clone();
        let active = self.library.playlist_id();
        let queue_ids = matches!(edit, NameEdit::SetQueue).then(|| self.library.queue.track_ids());
        self.change_playlist(cx, move |catalog| {
            prepare_catalog(&catalog)?;
            match edit {
                NameEdit::Playlist(folder) => Ok(Change::open(create_native_playlist_in(
                    &catalog, &name, &folder,
                )?)),
                NameEdit::SetQueue => Ok(Change::open(save_setlist_playlist(
                    &catalog,
                    &name,
                    queue_ids.as_deref().unwrap_or_default(),
                )?)),
                NameEdit::SmartPlaylist { folder, rules } => Ok(Change::open(
                    create_smart_playlist(&catalog, &name, &folder, &rules)?,
                )),
                NameEdit::Rename { playlist, folder } => {
                    organize_native_playlist(&catalog, playlist, &name, &folder)?;
                    Ok(Change::open(playlist))
                }
                NameEdit::Folder(parent) => Ok(Change {
                    active,
                    folder: Some(create_native_folder(&catalog, &name, &parent)?),
                    message: None,
                    select: Vec::new(),
                    import_analysis: None,
                }),
            }
        });
    }

    pub(in crate::desktop) fn playlist_edit_buttons(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .gap_1()
            .when(self.manual_playlist().is_some(), |row| {
                row.child(
                    icon_button("add-local-audio", Icon::Plus, "Add audio files or folders")
                        .on_click(cx.listener(|deck, _, _, cx| deck.choose_local_audio(cx))),
                )
            })
            .child(
                icon_button("organize-playlist", Icon::Playlist, "Organize playlist")
                    .when(self.library.organizer.open, |button| {
                        button.bg(rgb(SELECTED))
                    })
                    .on_click(cx.listener(|deck, _, _, cx| {
                        if deck.library.busy {
                            return;
                        }
                        let open = !deck.library.organizer.open;
                        deck.library.organizer.open = open;
                        if !open {
                            deck.library.organizer.destination = None;
                        }
                        cx.notify();
                    })),
            )
    }

    pub(in crate::desktop) fn playlist_organizer(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.browser.selected_positions().count();
        let native = self.has_native_playlist();
        let can_copy = selected > 0
            && self.library.playlists.iter().any(|playlist| {
                playlist.is_native()
                    && playlist.smart_rules.is_none()
                    && Some(playlist.id) != self.library.playlist_id()
            });
        let editing_tracks = selected > 0 && self.manual_playlist().is_some();
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .h_9()
            .flex_none()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("{selected} selected")),
            )
            .when(native, |row| {
                row.child(
                    header_button("rename-playlist", "Rename")
                        .h_7()
                        .px_1()
                        .on_click(
                            cx.listener(|deck, _, window, cx| deck.rename_playlist(window, cx)),
                        ),
                )
                .child(
                    header_button("move-playlist", "Move…")
                        .h_7()
                        .px_1()
                        .on_click(cx.listener(|deck, _, _, cx| deck.choose_playlist_move(cx))),
                )
            })
            .when(can_copy, |row| {
                row.child(
                    header_button("copy-selected-tracks", "Copy to…")
                        .h_7()
                        .px_1()
                        .on_click(cx.listener(|deck, _, _, cx| deck.choose_track_copy(cx))),
                )
            })
            .when(self.library.playlist_id().is_some(), |row| {
                row.child(
                    header_button("export-m3u-playlist", "Export M3U…")
                        .h_7()
                        .px_1()
                        .on_click(cx.listener(|deck, _, _, cx| deck.choose_export_m3u(cx))),
                )
            })
            .when(editing_tracks, |row| {
                row.child(
                    header_button("remove-selected-tracks", "Remove")
                        .h_7()
                        .px_1()
                        .on_click(cx.listener(|deck, _, _, cx| deck.remove_tracks(cx))),
                )
                .child(
                    icon_button("move-track-up", Icon::Up, "Move selected tracks up")
                        .h_7()
                        .on_click(
                            cx.listener(|deck, _, _, cx| deck.move_tracks(PlaylistMove::Up, cx)),
                        ),
                )
                .child(
                    icon_button("move-track-down", Icon::Down, "Move selected tracks down")
                        .h_7()
                        .on_click(
                            cx.listener(|deck, _, _, cx| deck.move_tracks(PlaylistMove::Down, cx)),
                        ),
                )
            })
    }

    fn choose_playlist_move(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        if let Some(playlist) = self.active_native_playlist()
            && let Some(name) = playlist.path.last()
        {
            self.library.organizer.destination = Some(Destination::Move {
                playlist: playlist.id,
                name: name.clone(),
            });
            cx.notify();
        }
    }

    pub(super) fn can_copy_tracks(&self) -> bool {
        self.browser
            .selected_positions()
            .any(|index| matches!(self.browser.tracks[index].id, TrackId::Catalog(_)))
            && self.library.playlists.iter().any(|playlist| {
                playlist.is_native()
                    && playlist.smart_rules.is_none()
                    && Some(playlist.id) != self.library.playlist_id()
            })
    }

    pub(super) fn choose_track_copy(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let source = self.library.playlist_id();
        let tracks: Vec<_> = self
            .selected_entries()
            .into_iter()
            .map(|entry| entry.track_id)
            .collect();
        if tracks.is_empty() {
            return;
        }
        self.library.organizer.destination = Some(Destination::Copy { source, tracks });
        cx.notify();
    }

    pub(super) fn destination_rows(
        &self,
        destination: &Destination,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Stateful<gpui::Div>> {
        match destination {
            Destination::Move { playlist, name } => std::iter::once(Vec::new())
                .chain(self.library.organizer.folders.iter().cloned())
                .enumerate()
                .map(|(index, folder)| {
                    let title = if folder.is_empty() {
                        "Wavebox root".to_owned()
                    } else {
                        playlist_label(&folder)
                    };
                    let id = *playlist;
                    let name = name.clone();
                    library_row(("move-to-folder", index), title.into()).on_click(cx.listener(
                        move |deck, _, _, cx| {
                            let name = name.clone();
                            let folder = folder.clone();
                            deck.change_playlist(cx, move |catalog| {
                                organize_native_playlist(&catalog, id, &name, &folder)?;
                                Ok(Change {
                                    message: Some(format!("Moved {name}")),
                                    ..Change::open(id)
                                })
                            });
                        },
                    ))
                })
                .collect(),
            Destination::Copy { source, tracks } => self
                .library
                .playlists
                .iter()
                .filter(|playlist| {
                    playlist.is_native()
                        && playlist.smart_rules.is_none()
                        && Some(playlist.id) != *source
                })
                .map(|playlist| {
                    let target = playlist.id;
                    let tracks = tracks.clone();
                    let title = playlist_label(&playlist.path);
                    library_row(("copy-to-playlist", target as usize), title.clone().into())
                        .on_click(cx.listener(move |deck, _, _, cx| {
                            let tracks = tracks.clone();
                            let title = title.clone();
                            deck.change_playlist(cx, move |catalog| {
                                append_catalog_tracks(&catalog, target, &tracks)?;
                                Ok(Change::message(format!(
                                    "Copied {} tracks to {title}",
                                    tracks.len()
                                )))
                            });
                        }))
                })
                .collect(),
        }
    }

    pub(super) fn native_folder_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        enum Item<'a> {
            Folder(&'a [String]),
            Playlist(&'a crate::CatalogPlaylist),
        }
        let organizer = &self.library.organizer;
        let mut items = Vec::new();
        items.extend(
            organizer
                .folders
                .iter()
                .map(|path| (path.as_slice(), Item::Folder(path))),
        );
        items.extend(
            self.library
                .playlists
                .iter()
                .filter(|playlist| playlist.is_native())
                .map(|playlist| (playlist.path.as_slice(), Item::Playlist(playlist))),
        );
        if items.is_empty() {
            return Vec::new();
        }
        items.sort_by_key(|(path, _)| *path);
        let mut rows = vec![
            library_row(("native-root", 0), "Wavebox root".into())
                .text_color(rgb(MUTED))
                .on_click(cx.listener(|deck, _, _, cx| {
                    if !deck.library.busy {
                        deck.library.organizer.selected_folder.clear();
                        cx.notify();
                    }
                }))
                .into_any_element(),
        ];
        for (index, (path, item)) in items.into_iter().enumerate() {
            if (1..path.len()).any(|depth| organizer.collapsed.contains(&path[..depth])) {
                continue;
            }
            let Some(name) = path.last() else {
                continue;
            };
            let indent = px(8.0 + path.len().saturating_sub(1).min(5) as f32 * 9.0);
            let row = match item {
                Item::Folder(folder) => {
                    let collapsed = organizer.collapsed.contains(folder);
                    let selected = organizer.selected_folder == folder;
                    let folder = folder.to_vec();
                    let toggle = folder.clone();
                    div()
                        .id(("native-folder", index))
                        .flex()
                        .items_center()
                        .gap_1()
                        .h_7()
                        .pl(indent)
                        .pr_2()
                        .text_sm()
                        .rounded_sm()
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .text_color(rgb(if selected { super::ACCENT } else { MUTED }))
                        .when(selected, |row| row.bg(rgb(super::SURFACE)))
                        .cursor_pointer()
                        .child(
                            div()
                                .id("folder-chevron")
                                .w_4()
                                .flex_none()
                                .text_center()
                                .child(if collapsed { "▸" } else { "▾" })
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    cx.stop_propagation();
                                    if !deck.library.organizer.collapsed.remove(&toggle) {
                                        deck.library.organizer.collapsed.insert(toggle.clone());
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                        .child(self.pin_button(
                            super::navigation::Pin::Folder {
                                source: None,
                                path: folder.clone(),
                            },
                            cx,
                        ))
                        .on_click(cx.listener(move |deck, _, _, cx| {
                            if !deck.library.busy {
                                deck.library.organizer.selected_folder = folder.clone();
                                cx.notify();
                            }
                        }))
                }
                Item::Playlist(playlist) => {
                    let id = playlist.id;
                    let row = library_row(("native-playlist", id as usize), name.clone().into())
                        .pl(indent)
                        .child(self.pin_button(super::navigation::Pin::Playlist(id), cx))
                        .when(playlist.smart_rules.is_some(), |row| {
                            row.child(div().text_xs().text_color(rgb(MUTED)).child("Smart"))
                        })
                        .when(self.library.playlist_id() == Some(id), |row| {
                            row.bg(rgb(SELECTED)).text_color(rgb(super::ACCENT))
                        })
                        .on_click(cx.listener(move |deck, _, window, cx| {
                            deck.open_playlist(id, cx);
                            deck.table_focus.focus(window);
                        }));
                    if playlist.smart_rules.is_none() {
                        self.playlist_track_drop_target(row, id, cx)
                    } else {
                        row
                    }
                }
            };
            rows.push(row.into_any_element());
        }
        rows
    }

    fn selected_entries(&self) -> Vec<PlaylistEntrySelection> {
        self.browser
            .selected_positions()
            .filter_map(|position| match self.browser.tracks[position].id {
                TrackId::Catalog(track_id) => Some(PlaylistEntrySelection { position, track_id }),
                TrackId::Fixture(_) | TrackId::Sample(_) => None,
            })
            .collect()
    }

    pub(super) fn remove_tracks(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.manual_playlist() else {
            return;
        };
        let selections = self.selected_entries();
        if selections.is_empty() {
            return;
        }
        self.change_playlist(cx, move |catalog| {
            remove_playlist_entries(&catalog, id, &selections)?;
            Ok(Change {
                message: Some(format!("Removed {} playlist entries", selections.len())),
                ..Change::open(id)
            })
        });
    }

    pub(super) fn move_tracks(&mut self, direction: PlaylistMove, cx: &mut Context<Self>) {
        let Some(id) = self.manual_playlist() else {
            return;
        };
        let selections = self.selected_entries();
        if selections.is_empty() {
            return;
        }
        self.change_playlist(cx, move |catalog| {
            let select = move_playlist_entries(&catalog, id, &selections, direction)?;
            Ok(Change {
                select,
                ..Change::open(id)
            })
        });
    }

    pub(super) fn reorder_tracks(
        &mut self,
        id: i64,
        entries: Vec<PlaylistEntrySelection>,
        before: Option<PlaylistEntrySelection>,
        cx: &mut Context<Self>,
    ) {
        self.change_playlist(cx, move |catalog| {
            let select = crate::catalog::reorder_playlist_entries(&catalog, id, &entries, before)?;
            Ok(Change {
                select,
                ..Change::open(id)
            })
        });
    }

    fn choose_local_audio(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let Some(id) = self.manual_playlist() else {
            return;
        };
        self.library.busy = true;
        self.library.message = None;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Add audio files or folders".into()),
        });
        cx.spawn(async move |view, cx| {
            let chosen = chooser.await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                let paths = match chosen {
                    Ok(Ok(Some(paths))) => paths,
                    Ok(Ok(None)) => {
                        cx.notify();
                        return;
                    }
                    Ok(Err(error)) => {
                        deck.library.message = Some(format!("Could not choose audio: {error}"));
                        cx.notify();
                        return;
                    }
                    Err(error) => {
                        deck.library.message = Some(format!("Could not choose audio: {error}"));
                        cx.notify();
                        return;
                    }
                };
                deck.import_local_audio(id, paths, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn import_local_audio(
        &mut self,
        playlist: i64,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.manual_playlist() == Some(playlist) {
            self.import_local_paths(Some(playlist), paths, cx);
        }
    }

    pub(in crate::desktop) fn primary_audio_drop_target(
        &self,
        rows: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if let Some(playlist) = self.manual_playlist() {
            self.external_audio_drop_target(rows, Some(playlist), cx)
        } else if matches!(
            self.library.source,
            TrackSource::AllTracks | TrackSource::Fixture
        ) {
            self.external_audio_drop_target(rows, None, cx)
        } else {
            rows
        }
    }

    pub(super) fn external_audio_drop_target(
        &self,
        target: Stateful<Div>,
        playlist: Option<i64>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        target.when(!self.library.busy, |target| {
            target
                .drag_over::<ExternalPaths>(|style, _, _, _| {
                    style.bg(rgb(SELECTED)).border_color(rgb(super::ACCENT))
                })
                .on_drop(cx.listener(move |deck, paths: &ExternalPaths, _, cx| {
                    deck.import_local_paths(playlist, paths.paths().to_vec(), cx);
                }))
        })
    }

    fn import_local_paths(
        &mut self,
        playlist: Option<i64>,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.library.busy || paths.is_empty() {
            return;
        }
        let destination = match playlist {
            Some(id) => {
                let Some(target) = self.library.playlists.iter().find(|target| {
                    target.id == id && target.is_native() && target.smart_rules.is_none()
                }) else {
                    return;
                };
                playlist_label(&target.path)
            }
            None => "All Tracks".into(),
        };
        self.library.busy = true;
        self.library.message = Some("Adding audio…".into());
        self.library.exported = None;
        self.library.sync_plan = None;
        self.library.usb_check_issues.clear();
        let catalog = self.library.path.clone();
        let source = self.library.source;
        let smart = self
            .library
            .active_playlist()
            .is_some_and(|entry| entry.smart_rules.is_some());
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    prepare_catalog(&catalog)?;
                    let (ids, skipped) = if let Some(playlist) = playlist {
                        let (report, ids) = add_local_audio_with_ids(&catalog, playlist, &paths)?;
                        (ids, report.skipped)
                    } else {
                        import_audio_sources(&catalog, &paths)?
                    };
                    let rows = if ids.is_empty() {
                        Ok(None)
                    } else {
                        match source {
                            TrackSource::Playlist(id) if Some(id) == playlist || smart => {
                                load_playlist_rows(&catalog, id, smart).map(Some)
                            }
                            TrackSource::Playlist(_) => Ok(None),
                            _ => load_collection_rows(&catalog).map(Some),
                        }
                    };
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>((ids, skipped, rows))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok((ids, skipped, rows)) => {
                        let count = if playlist.is_some() {
                            ids.len()
                        } else {
                            ids.iter().collect::<HashSet<_>>().len()
                        };
                        let verb = if playlist.is_some() {
                            "Added"
                        } else {
                            "Indexed"
                        };
                        let unit = if count == 1 { "track" } else { "tracks" };
                        let mut message = format!("{verb} {count} {unit} · {destination}");
                        if skipped > 0 {
                            message.push_str(&format!(" · {skipped} skipped"));
                        }
                        match rows {
                            Ok(Some(rows)) if deck.library.source == source => {
                                if source == TrackSource::Fixture {
                                    deck.library.open(TrackSource::AllTracks);
                                    deck.replace_tracks("All Tracks".into(), rows, cx);
                                } else {
                                    deck.browser.replace_rows(rows);
                                    deck.refresh_collection_categories();
                                }
                            }
                            Ok(_) => {}
                            Err(error) => {
                                message.push_str(&format!(" · Could not refresh tracks: {error}"))
                            }
                        }
                        deck.library.message = Some(message);
                        if !ids.is_empty() {
                            deck.refresh_split_browser(cx);
                            deck.analyze_imported(AnalysisScope::imported(ids), cx);
                        }
                    }
                    Err(error) => {
                        deck.library.message = Some(format!("Audio import failed: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn change_playlist(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(PathBuf) -> Result<Change> + Send + 'static,
    ) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.message = None;
        self.library.exported = None;
        self.library.sync_plan = None;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let change = edit(catalog.clone())?;
                    let playlists = catalog_playlists(&catalog)?;
                    let rows = change
                        .active
                        .map(|id| {
                            let smart = playlists.iter().any(|playlist| {
                                playlist.id == id && playlist.smart_rules.is_some()
                            });
                            load_playlist_rows(&catalog, id, smart)
                        })
                        .transpose()?;
                    let folders = catalog_native_folders(&catalog)?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                        change, rows, playlists, folders,
                    ))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok((change, rows, playlists, folders)) => {
                        let playlist = playlists
                            .iter()
                            .find(|playlist| Some(playlist.id) == change.active);
                        let label = playlist
                            .map_or_else(String::new, |playlist| playlist_label(&playlist.path));
                        let folder = change.folder.or_else(|| {
                            let playlist = playlist.filter(|playlist| playlist.is_native())?;
                            Some(playlist.path.split_last()?.1.to_vec())
                        });
                        if let Some(folder) = folder {
                            for depth in 1..=folder.len() {
                                deck.library.organizer.collapsed.remove(&folder[..depth]);
                            }
                            deck.library.organizer.selected_folder = folder;
                        }
                        if let Some(id) = change.active {
                            deck.library.source = TrackSource::Playlist(id);
                        }
                        if let Some(playlist) = playlist {
                            deck.library.folder_columns.reveal(playlist);
                        }
                        deck.library.playlists = playlists;
                        deck.refresh_split_browser(cx);
                        deck.library.message = change.message;
                        deck.library.organizer.folders = folders;
                        deck.library.organizer.cancel_edit();
                        if let Some(rows) = rows {
                            deck.replace_tracks(label, rows, cx);
                            if !change.select.is_empty() {
                                deck.browser.select_positions(&change.select);
                                if let Some(visible) = deck.browser.selected_visible() {
                                    deck.scroll.scroll_to_item(visible, ScrollStrategy::Center);
                                }
                            }
                        }
                        if let Some(scope) = change.import_analysis {
                            deck.analyze_imported(scope, cx);
                        }
                    }
                    Err(error) => {
                        deck.library.message = Some(format!("Playlist change failed: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn creation_label(action: &str, parent: &[String]) -> String {
    if parent.is_empty() {
        action.to_owned()
    } else {
        format!("{action} in {}", playlist_label(parent))
    }
}
