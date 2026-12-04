use std::path::{Path, PathBuf};

use gpui::{Context, PathPromptOptions, SharedString, div, prelude::*, px, rgb};

use crate::{
    CatalogPlaylist, catalog_playlist_tracks, catalog_playlists, import_rekordbox_playlist,
    rekordbox_playlist_paths,
};

use super::{ACCENT, LINE, MUTED, PreviewDeck, SURFACE, TrackRow};

#[derive(Default)]
pub(super) struct Library {
    pub path: PathBuf,
    pub playlists: Vec<CatalogPlaylist>,
    pub message: Option<String>,
    pub busy: bool,
    pub panel: Option<Panel>,
}

pub(super) enum Panel {
    Playlists,
    Import {
        source: PathBuf,
        paths: Vec<Vec<String>>,
    },
}

pub(super) fn default_catalog_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data = if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library/Application Support"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".local/share")))
    };
    data.unwrap_or_else(|| PathBuf::from("."))
        .join("Wavebox/catalog.sqlite")
}

fn playlist_label(path: &[String]) -> String {
    path.join(" › ")
}

fn prepare_catalog(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

impl PreviewDeck {
    pub(super) fn choose_xml(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.message = None;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose Rekordbox XML".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(mut paths))) => match paths.pop() {
                    Some(source) => cx
                        .background_executor()
                        .spawn(async move {
                            rekordbox_playlist_paths(&source).map(|paths| (source, paths))
                        })
                        .await
                        .map(Some),
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string().into()),
                Err(error) => Err(error.to_string().into()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(Some((source, paths))) if !paths.is_empty() => {
                        deck.library.panel = Some(Panel::Import { source, paths });
                    }
                    Ok(Some(_)) => {
                        deck.library.message = Some("The XML contains no playlists".into())
                    }
                    Ok(None) => {}
                    Err(error) => {
                        deck.library.message = Some(format!("Could not open XML: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn import_selected(&mut self, source: PathBuf, path: Vec<String>, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.message = Some("Importing playlist…".into());
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx.background_executor().spawn(async move {
                prepare_catalog(&catalog)?;
                let report = import_rekordbox_playlist(&source, &catalog, &path)?;
                let reopened = catalog_playlist_tracks(&catalog, report.playlist_id)
                    .and_then(|tracks| {
                        let rows = tracks.into_iter().map(TrackRow::from).collect();
                        catalog_playlists(&catalog).map(|playlists| (rows, playlists))
                    });
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((report, reopened))
            }).await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok((report, Ok((tracks, playlists)))) => {
                        deck.library.panel = None;
                        deck.library.playlists = playlists;
                        let warnings = report.warnings.len();
                        deck.library.message = (warnings > 0).then(|| {
                            let media = report.warnings.iter().filter(|warning| {
                                matches!(warning.kind, "missing_media" | "unavailable_media")
                            }).count();
                            let unsupported = warnings - media;
                            match (media, unsupported) {
                                (0, _) => format!("{unsupported} unsupported position marks"),
                                (_, 0) => format!("{media} unavailable tracks"),
                                (_, _) => format!("{media} unavailable tracks · {unsupported} unsupported position marks"),
                            }
                        });
                        deck.replace_tracks(playlist_label(&report.path), tracks, cx);
                    }
                    Ok((_, Err(error))) => deck.library.message = Some(format!("Playlist saved. Could not reopen the catalog: {error}")),
                    Err(error) => deck.library.message = Some(format!("Import failed: {error}")),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn open_playlist(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let Some(playlist) = self
            .library
            .playlists
            .iter()
            .find(|playlist| playlist.id == id)
        else {
            return;
        };
        let label = playlist_label(&playlist.path);
        match catalog_playlist_tracks(&self.library.path, id) {
            Ok(tracks) => {
                self.library.panel = None;
                self.library.message = None;
                self.replace_tracks(label, tracks.into_iter().map(TrackRow::from).collect(), cx);
            }
            Err(error) => self.library.message = Some(format!("Could not read playlist: {error}")),
        }
        cx.notify();
    }

    pub(super) fn library_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut content = div()
            .id("library-options")
            .overflow_y_scroll()
            .max_h(px(193.0));
        let label = match &self.library.panel {
            Some(Panel::Import { source, paths }) => {
                content = content.children(paths.iter().enumerate().map(|(index, path)| {
                    let source = source.clone();
                    let path = path.clone();
                    library_row(("xml-playlist", index), playlist_label(&path).into()).on_click(
                        cx.listener(move |deck, _, _, cx| {
                            deck.import_selected(source.clone(), path.clone(), cx);
                        }),
                    )
                }));
                "Choose a playlist to import"
            }
            Some(Panel::Playlists) => {
                content = content.children(self.library.playlists.iter().map(|playlist| {
                    let id = playlist.id;
                    let mut row = library_row(
                        ("saved-playlist", id as usize),
                        playlist_label(&playlist.path).into(),
                    );
                    if let Some(source) = Path::new(&playlist.source).file_name() {
                        row = row.child(
                            div()
                                .text_color(rgb(MUTED))
                                .text_xs()
                                .child(source.to_string_lossy().into_owned()),
                        );
                    }
                    row.on_click(cx.listener(move |deck, _, _, cx| deck.open_playlist(id, cx)))
                }));
                "Saved playlists"
            }
            None => return div(),
        };
        div()
            .px_7()
            .pt_3()
            .pb_4()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(div().mb_2().text_sm().text_color(rgb(ACCENT)).child(label))
            .child(content)
    }
}

fn library_row(id: (&'static str, usize), title: SharedString) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .h_8()
        .border_b_1()
        .border_color(rgb(LINE))
        .cursor_pointer()
        .hover(|row| row.bg(rgb(SURFACE)))
        .child(div().min_w_0().truncate().child(title))
}
