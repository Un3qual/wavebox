use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use gpui::{Context, IntoElement, PathPromptOptions, Task, div, prelude::*, px, rgb, uniform_list};

use super::{PreviewDeck, library_row};
use crate::{
    catalog::has_audio_extension,
    desktop::{LINE, MUTED, SELECTED, WARNING, header_button},
};

#[derive(Default)]
pub(in crate::desktop) struct FileBrowser {
    pub(super) open: bool,
    directory: Option<PathBuf>,
    rows: Vec<Entry>,
    selection: BTreeSet<PathBuf>,
    pending: Option<Task<()>>,
    choosing: bool,
    error: Option<String>,
}

struct Entry {
    path: PathBuf,
    name: String,
    directory: bool,
}

fn read_directory(directory: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(directory)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = item.path();
        let kind = item.file_type()?;
        if kind.is_dir() || (kind.is_file() && has_audio_extension(&path)) {
            entries.push(Entry {
                path,
                name,
                directory: kind.is_dir(),
            });
        }
    }
    entries.sort_by_cached_key(|entry| {
        (
            !entry.directory,
            entry.name.to_lowercase(),
            entry.name.clone(),
        )
    });
    Ok(entries)
}

impl PreviewDeck {
    pub(in crate::desktop) fn local_files_visible(&self) -> bool {
        self.library.files.open && !self.performance.active
    }

    pub(super) fn local_files_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        library_row(("local-files", 0), "Local Files".into())
            .when(self.local_files_visible(), |row| row.bg(rgb(SELECTED)))
            .on_click(cx.listener(|deck, _, window, cx| {
                deck.library.files.open = !deck.library.files.open;
                if deck.library.files.open {
                    deck.library.split.close();
                    deck.table_focus.focus(window);
                    if deck.library.files.directory.is_none() {
                        deck.choose_local_directory(cx);
                    }
                }
                cx.notify();
            }))
    }

    fn choose_local_directory(&mut self, cx: &mut Context<Self>) {
        if self.library.files.choosing {
            return;
        }
        self.library.files.choosing = true;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Browse a folder for audio".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = picker.await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.files.choosing = false;
                if !deck.library.files.open {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            deck.open_local_directory(path, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        deck.library.files.error =
                            Some(format!("Could not choose folder: {error}"));
                    }
                    Err(error) => {
                        deck.library.files.error =
                            Some(format!("Could not choose folder: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_local_directory(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let files = &mut self.library.files;
        files.directory = Some(path.clone());
        files.rows.clear();
        files.selection.clear();
        files.error = None;
        files.pending = Some(cx.spawn(async move |view, cx| {
            let directory = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { read_directory(&directory) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let files = &mut deck.library.files;
                if files.directory.as_ref() == Some(&path) {
                    files.pending = None;
                    match result {
                        Ok(rows) => files.rows = rows,
                        Err(error) => files.error = Some(format!("Could not read folder: {error}")),
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(in crate::desktop) fn render_local_files(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let files = &self.library.files;
        let parent = files
            .directory
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let current = files
            .directory
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        let selection = files.selection.len();
        let target = self
            .manual_playlist()
            .filter(|_| !self.library.busy && selection > 0);
        div()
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
                    .gap_2()
                    .px_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child("Local Files"),
                    )
                    .child(
                        header_button("choose-local-directory", "Choose Folder…")
                            .h_6()
                            .text_xs()
                            .on_click(
                                cx.listener(|deck, _, _, cx| deck.choose_local_directory(cx)),
                            ),
                    )
                    .child(
                        header_button("close-local-files", "Close")
                            .h_6()
                            .px_1()
                            .text_xs()
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.library.files.open = false;
                                deck.table_focus.focus(window);
                                cx.notify();
                            })),
                    ),
            )
            .when_some(current, |pane, current| {
                pane.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .h_6()
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .text_xs()
                        .when_some(parent, |row, parent| {
                            row.child(
                                header_button("parent-local-directory", "↑")
                                    .h_5()
                                    .px_1()
                                    .text_xs()
                                    .tooltip(|_, cx| {
                                        cx.new(|_| {
                                            crate::desktop::style::ControlHint(
                                                "Go to parent folder",
                                            )
                                        })
                                        .into()
                                    })
                                    .on_click(cx.listener(move |deck, _, _, cx| {
                                        deck.open_local_directory(parent.clone(), cx)
                                    })),
                            )
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(MUTED))
                                .child(current),
                        ),
                )
            })
            .when(files.rows.is_empty(), |pane| {
                pane.child(
                    div()
                        .flex_1()
                        .p_3()
                        .text_sm()
                        .text_color(rgb(if files.error.is_some() {
                            WARNING
                        } else {
                            MUTED
                        }))
                        .child(files.error.clone().unwrap_or_else(|| {
                            if files.pending.is_some() {
                                "Reading folder…".into()
                            } else if files.directory.is_none() {
                                "Choose an audio folder".into()
                            } else {
                                "No audio files or folders".into()
                            }
                        })),
                )
            })
            .when(!files.rows.is_empty(), |pane| {
                pane.child(
                    uniform_list(
                        "local-files-list",
                        files.rows.len(),
                        cx.processor(|deck, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|index| deck.render_local_file(index, cx))
                                .collect()
                        }),
                    )
                    .w_full()
                    .flex_1()
                    .min_h_0(),
                )
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .h_8()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(if selection == 0 {
                                "Select audio files".into()
                            } else if self.manual_playlist().is_none() {
                                "Open a manual playlist to add files".into()
                            } else {
                                format!("{selection} selected")
                            }),
                    )
                    .child(
                        header_button("add-browsed-audio", "Add to Playlist")
                            .h_6()
                            .px_1()
                            .text_xs()
                            .when(target.is_none(), |button| button.text_color(rgb(MUTED)))
                            .when_some(target, |button, target| {
                                button.on_click(cx.listener(move |deck, _, _, cx| {
                                    if deck.manual_playlist() == Some(target) {
                                        let files = &deck.library.files;
                                        let paths = files
                                            .rows
                                            .iter()
                                            .filter(|entry| files.selection.contains(&entry.path))
                                            .map(|entry| entry.path.clone())
                                            .collect();
                                        deck.import_local_audio(target, paths, cx);
                                    }
                                }))
                            }),
                    ),
            )
    }

    fn render_local_file(&self, index: usize, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let entry = &self.library.files.rows[index];
        let path = entry.path.clone();
        let directory = entry.directory;
        let title = if directory {
            format!("{} ›", entry.name)
        } else {
            entry.name.clone()
        };
        library_row(("local-file", index), title.into())
            .w_full()
            .when(self.library.files.selection.contains(&path), |row| {
                row.bg(rgb(SELECTED))
            })
            .on_click(cx.listener(move |deck, event: &gpui::ClickEvent, _, cx| {
                if directory {
                    deck.open_local_directory(path.clone(), cx);
                } else {
                    let selection = &mut deck.library.files.selection;
                    if event.modifiers().secondary() {
                        if !selection.remove(&path) {
                            selection.insert(path.clone());
                        }
                    } else {
                        selection.clear();
                        selection.insert(path.clone());
                    }
                    cx.notify();
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_lists_only_child_folders_and_supported_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("Z set"))?;
        for name in ["B.WAV", "a.m4a", "notes.txt", ".hidden.mp3"] {
            fs::write(dir.path().join(name), [])?;
        }
        let entries = read_directory(dir.path())?;
        let names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["Z set", "a.m4a", "B.WAV"]);
        Ok(())
    }
}
