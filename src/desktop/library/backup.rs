use std::path::Path;

use gpui::{Context, PathPromptOptions, PromptLevel, Window};

use crate::copy_catalog;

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
            Some("Back up your collection and preparation, or restore a backup to a new catalog file. Audio stays in its current folders."),
            &["Back up…", "Restore…", "Cancel"],
            cx,
        );
        self.library.busy = true;
        self.library.message = None;
        self.library.exported = None;
        cx.spawn(async move |view, cx| {
            let result: crate::catalog::Result<_> = async {
                let (source, suggested, restoring) = match action.await? {
                    0 => (catalog.clone(), "Wavebox Backup.sqlite", false),
                    1 => {
                        let chooser = cx.update(|cx| {
                            cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: false,
                                prompt: Some("Choose a Wavebox catalog backup".into()),
                            })
                        })?;
                        let Some(source) =
                            chooser.await??.and_then(|paths| paths.into_iter().next())
                        else {
                            return Ok(None);
                        };
                        (source, "Wavebox Restored.sqlite", true)
                    }
                    _ => return Ok(None),
                };
                let folder = catalog
                    .parent()
                    .filter(|path| path.is_dir())
                    .unwrap_or_else(|| Path::new("."));
                let chooser = cx.update(|cx| cx.prompt_for_new_path(folder, Some(suggested)))?;
                let Some(mut destination) = chooser.await?? else {
                    return Ok(None);
                };
                if destination.extension().is_none() {
                    destination.set_extension("sqlite");
                }
                cx.background_executor()
                    .spawn(async move {
                        let copied = copy_catalog(&source, &destination)?;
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
