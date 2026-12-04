use std::path::PathBuf;

use gpui::{Context, PathPromptOptions, ScrollStrategy, div, prelude::*};

use crate::{
    PlaylistMove, add_local_audio, catalog_playlist_tracks, catalog_playlists,
    create_native_playlist, move_playlist_entry,
};

use super::{PreviewDeck, TrackRow, playlist_label, prepare_catalog};
use crate::desktop::{Icon, header_button, icon_button};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Change {
    id: i64,
    message: Option<String>,
    select: Option<usize>,
}

impl PreviewDeck {
    fn native_playlist(&self) -> Option<i64> {
        let id = self.library.active?;
        self.library
            .playlists
            .iter()
            .any(|playlist| playlist.id == id && playlist.is_native())
            .then_some(id)
    }

    pub(in crate::desktop) fn has_native_playlist(&self) -> bool {
        self.native_playlist().is_some()
    }

    pub(super) fn start_playlist_name(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.busy {
            return;
        }
        self.library.naming = true;
        self.library
            .name
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        window.focus(&self.library.name.read(cx).focus);
        cx.notify();
    }

    pub(super) fn playlist_name_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .pb_2()
            .flex()
            .flex_col()
            .gap_1()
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
                                deck.library.naming = false;
                                window.focus(&deck.table_focus);
                                cx.notify();
                            })),
                    )
                    .child(
                        header_button("create-playlist", "Create")
                            .h_7()
                            .px_1()
                            .on_click(cx.listener(|deck, _, _, cx| deck.create_playlist(cx))),
                    ),
            )
    }

    pub(in crate::desktop) fn create_playlist(&mut self, cx: &mut Context<Self>) {
        if !self.library.naming || self.library.name.read(cx).composing() {
            return;
        }
        let name = self.library.name.read(cx).text.clone();
        self.change_playlist(cx, move |catalog| {
            prepare_catalog(&catalog)?;
            let id = create_native_playlist(&catalog, &name)?;
            Ok(Change {
                id,
                message: None,
                select: None,
            })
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
            .child(
                icon_button("add-local-audio", Icon::Plus, "Add audio files or folders")
                    .on_click(cx.listener(|deck, _, _, cx| deck.choose_local_audio(cx))),
            )
            .when_some(self.browser.selected, |row, position| {
                row.when(position > 0, |row| {
                    row.child(
                        icon_button("move-track-up", Icon::Up, "Move track up").on_click(
                            cx.listener(|deck, _, _, cx| deck.move_track(PlaylistMove::Up, cx)),
                        ),
                    )
                })
                .when(position + 1 < self.browser.tracks.len(), |row| {
                    row.child(
                        icon_button("move-track-down", Icon::Down, "Move track down").on_click(
                            cx.listener(|deck, _, _, cx| deck.move_track(PlaylistMove::Down, cx)),
                        ),
                    )
                })
            })
    }

    fn choose_local_audio(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let Some(id) = self.native_playlist() else {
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
                deck.change_playlist(cx, move |catalog| {
                    let report = add_local_audio(&catalog, id, &paths)?;
                    let mut message = format!("Added {} tracks", report.added);
                    if report.skipped != 0 {
                        message.push_str(&format!(" · {} skipped", report.skipped));
                    }
                    Ok(Change {
                        id,
                        message: Some(message),
                        select: None,
                    })
                });
                deck.library.message = Some("Adding audio…".into());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn move_track(&mut self, direction: PlaylistMove, cx: &mut Context<Self>) {
        let (Some(id), Some(position)) = (self.native_playlist(), self.browser.selected) else {
            return;
        };
        self.change_playlist(cx, move |catalog| {
            let select = move_playlist_entry(&catalog, id, position, direction)?;
            Ok(Change {
                id,
                message: None,
                select: Some(select),
            })
        });
    }

    fn change_playlist(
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
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let change = edit(catalog.clone())?;
                    let rows = catalog_playlist_tracks(&catalog, change.id)?;
                    let playlists = catalog_playlists(&catalog)?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>((change, rows, playlists))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok((change, rows, playlists)) => {
                        let label = playlists
                            .iter()
                            .find(|playlist| playlist.id == change.id)
                            .map_or_else(String::new, |playlist| playlist_label(&playlist.path));
                        deck.library.active = Some(change.id);
                        deck.library.playlists = playlists;
                        deck.library.message = change.message;
                        deck.library.naming = false;
                        deck.replace_tracks(
                            label,
                            rows.into_iter().map(TrackRow::from).collect(),
                            cx,
                        );
                        if let Some(index) = change.select
                            && let Ok(visible) = deck.browser.matches.binary_search(&index)
                        {
                            deck.browser.selected = Some(index);
                            deck.scroll.scroll_to_item(visible, ScrollStrategy::Center);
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
