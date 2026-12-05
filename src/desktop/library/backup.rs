use std::path::Path;

use gpui::{Context, PathPromptOptions, PromptLevel, Window};

use crate::{backup_catalog_with_audio, copy_catalog, restore_catalog_with_audio};

use super::PreviewDeck;

impl PreviewDeck {
    pub(super) fn choose_catalog_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let catalog = self.library.path.clone();
        let action = window.prompt(
            PromptLevel::Info,
            "Catalog backup",
            Some("Save your collection and preparation with or without local audio, or restore a backup to a new catalog."),
            &["Back up…", "Back up with audio…", "Restore…", "Cancel"],
            cx,
        );
        self.library.busy = true;
        self.library.message = None;
        self.library.exported = None;
        cx.spawn(async move |view, cx| {
            let result: crate::catalog::Result<_> = async {
                let (source, restoring, with_audio) = match action.await? {
                    0 => (catalog.clone(), false, false),
                    1 => (catalog.clone(), false, true),
                    2 => {
                        let chooser = cx.update(|cx| {
                            cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: true,
                                multiple: false,
                                prompt: Some(
                                    "Choose a Wavebox catalog file or backup folder".into(),
                                ),
                            })
                        })?;
                        let Some(source) =
                            chooser.await??.and_then(|paths| paths.into_iter().next())
                        else {
                            return Ok(None);
                        };
                        let with_audio = source.is_dir();
                        (source, true, with_audio)
                    }
                    _ => return Ok(None),
                };
                let destination = if with_audio {
                    let chooser = cx.update(|cx| {
                        cx.prompt_for_paths(PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: Some("Choose a parent folder for the catalog and audio".into()),
                        })
                    })?;
                    chooser.await??.and_then(|paths| paths.into_iter().next())
                } else {
                    let folder = catalog
                        .parent()
                        .filter(|path| path.is_dir())
                        .unwrap_or_else(|| Path::new("."));
                    let name = if restoring {
                        "Wavebox Restored.sqlite"
                    } else {
                        "Wavebox Backup.sqlite"
                    };
                    let chooser = cx.update(|cx| cx.prompt_for_new_path(folder, Some(name)))?;
                    chooser.await??.map(|mut path| {
                        if path.extension().is_none() {
                            path.set_extension("sqlite");
                        }
                        path
                    })
                };
                let Some(destination) = destination else {
                    return Ok(None);
                };
                cx.background_executor()
                    .spawn(async move {
                        let copied = match (restoring, with_audio) {
                            (false, true) => backup_catalog_with_audio(&source, &destination)?,
                            (true, true) => restore_catalog_with_audio(&source, &destination)?,
                            (_, false) => copy_catalog(&source, &destination)?,
                        };
                        Ok(Some((copied, restoring)))
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(Some((path, restoring))) => {
                        deck.library.message = Some(if restoring {
                            format!(
                                "Catalog restored to {}. Open it with --catalog.",
                                path.display()
                            )
                        } else {
                            format!("Catalog backed up to {}", path.display())
                        });
                        deck.library.exported = Some(path);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        deck.library.message = Some(format!("Catalog copy failed: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
