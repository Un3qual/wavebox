use std::collections::{HashMap, HashSet};

use gpui::{Context, PathPromptOptions, div, prelude::*, px, rgb};

use crate::{
    CatalogExportSelection, export_catalog_tree, preview_catalog_tree_sync, recover_managed_export,
    sync_catalog_playlist,
};

use super::PreviewDeck;
use crate::desktop::{LINE, MUTED, SELECTED, header_button};

impl PreviewDeck {
    pub(in crate::desktop) fn toggle_usb_options(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.usb_options = !self.library.usb_options;
        if self.library.usb_options {
            self.library.usb_selected = self
                .library
                .playlist_id()
                .into_iter()
                .filter(|id| {
                    self.library
                        .playlists
                        .iter()
                        .any(|playlist| playlist.id == *id && !playlist.is_collection())
                })
                .collect();
        }
        cx.notify();
    }

    fn toggle_usb_selection(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        if ids.iter().all(|id| self.library.usb_selected.contains(id)) {
            self.library.usb_selected.retain(|id| !ids.contains(id));
        } else {
            self.library.usb_selected.extend(ids);
        }
        cx.notify();
    }

    fn usb_choices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut folders = HashMap::<(&str, &[String]), Vec<i64>>::new();
        for playlist in &self.library.playlists {
            for depth in 1..playlist.path.len() {
                folders
                    .entry((&playlist.source, &playlist.path[..depth]))
                    .or_default()
                    .push(playlist.id);
            }
        }
        let mut rows = div()
            .id("usb-playlist-picker")
            .max_h(px(104.0))
            .overflow_y_scroll();
        let mut seen_folders = HashSet::new();
        for playlist in self
            .library
            .playlists
            .iter()
            .filter(|playlist| !playlist.is_collection())
        {
            for depth in 1..playlist.path.len() {
                let folder = (&*playlist.source, &playlist.path[..depth]);
                if seen_folders.insert(folder) {
                    let ids = folders[&folder].clone();
                    let label = format!("▸ {}", playlist.path[depth - 1]);
                    rows = rows.child(self.usb_choice_row(
                        ("usb-folder", seen_folders.len()),
                        label,
                        depth - 1,
                        ids,
                        cx,
                    ));
                }
            }
            if let Some(name) = playlist.path.last() {
                rows = rows.child(self.usb_choice_row(
                    ("usb-playlist", playlist.id as usize),
                    name.clone(),
                    playlist.path.len() - 1,
                    vec![playlist.id],
                    cx,
                ));
            }
        }
        rows
    }

    fn usb_choice_row(
        &self,
        id: (&'static str, usize),
        label: String,
        depth: usize,
        ids: Vec<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let checked = ids
            .iter()
            .filter(|id| self.library.usb_selected.contains(id))
            .count();
        let mark = if checked == ids.len() {
            "✓"
        } else if checked != 0 {
            "−"
        } else {
            "□"
        };
        div()
            .id(id)
            .h_6()
            .pl(px(4.0 + depth.min(5) as f32 * 8.0))
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .text_xs()
            .rounded_sm()
            .hover(|row| row.bg(rgb(SELECTED)))
            .child(div().w_3().flex_none().child(mark))
            .child(div().min_w_0().truncate().child(label))
            .on_click(cx.listener(move |deck, _, _, cx| deck.toggle_usb_selection(&ids, cx)))
    }

    fn usb_selection(&self) -> Vec<CatalogExportSelection> {
        self.library
            .usb_selected
            .iter()
            .copied()
            .map(CatalogExportSelection::Playlist)
            .collect()
    }

    pub(super) fn usb_options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        header_button("usb-mode-package", "Package")
                            .h_7()
                            .px_1()
                            .when(!self.library.usb_sync_mode, |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.library.usb_sync_mode = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        header_button("usb-mode-sync", "Sync")
                            .h_7()
                            .px_1()
                            .when(self.library.usb_sync_mode, |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.library.usb_sync_mode = true;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("{} selected", self.library.usb_selected.len())),
            )
            .child(self.usb_choices(cx))
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("USB filesystem"),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        header_button("usb-fat", "FAT / exFAT")
                            .h_7()
                            .px_1()
                            .on_click(
                                cx.listener(|deck, _, _, cx| {
                                    deck.select_usb_destination(false, cx)
                                }),
                            ),
                    )
                    .child(header_button("usb-hfs", "HFS+").h_7().px_1().on_click(
                        cx.listener(|deck, _, _, cx| deck.select_usb_destination(true, cx)),
                    )),
            )
            .when(self.library.usb_sync_mode, |panel| {
                panel.child(
                    header_button("recover-usb", "Recover USB…")
                        .h_7()
                        .px_1()
                        .on_click(cx.listener(|deck, _, _, cx| deck.choose_sync_drive(None, cx))),
                )
            })
    }

    fn select_usb_destination(&mut self, hfs_plus: bool, cx: &mut Context<Self>) {
        if self.library.usb_sync_mode {
            self.choose_sync_drive(Some(hfs_plus), cx);
        } else {
            self.choose_usb_folder(hfs_plus, cx);
        }
    }

    pub(in crate::desktop) fn sync_preview(
        &self,
        plan: &crate::CatalogSyncPlan,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let changes = plan.changes();
        let player_edits = plan.has_player_edits();
        div()
            .flex()
            .items_center()
            .flex_none()
            .gap_2()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .text_sm()
                    .child(div().truncate().child(format!(
                        "{} → {}",
                        plan.playlist_name(),
                        plan.destination().display()
                    )))
                    .child(div().text_xs().text_color(rgb(MUTED)).truncate().child(format!(
                        "{} added · {} changed · {} removed · {} unchanged · {:.1} MiB to copy",
                        changes.added, changes.changed, changes.removed, changes.unchanged,
                        changes.bytes_to_copy as f64 / 1_048_576.0
                    )))
                    .when(player_edits, |summary| {
                        summary.child(div().text_xs().child(
                            "Player edits are in the catalog. Resync rebuilds both libraries and clears device history.",
                        ))
                    }),
            )
            .child(header_button("cancel-usb-sync", "Cancel").on_click(cx.listener(
                |deck, _, _, cx| {
                    deck.library.sync_plan = None;
                    cx.notify();
                },
            )))
            .child(
                header_button(
                    "apply-usb-sync",
                    if player_edits {
                        "Resync both libraries"
                    } else {
                        "Sync both libraries"
                    },
                )
                .on_click(cx.listener(|deck, _, _, cx| deck.apply_usb_sync(cx))),
            )
    }

    fn choose_sync_drive(&mut self, hfs_plus: Option<bool>, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let selection = self.usb_selection();
        if hfs_plus.is_some() && selection.is_empty() {
            self.library.message = Some("Select a playlist or folder to sync".into());
            cx.notify();
            return;
        }
        let catalog = self.library.path.clone();
        self.library.busy = true;
        self.library.usb_options = false;
        self.library.sync_plan = None;
        self.library.exported = None;
        self.library.message = None;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if hfs_plus.is_some() {
                    "Choose the USB root to preview sync"
                } else {
                    "Choose the Wavebox-managed USB root to recover"
                }
                .into(),
            ),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(root) => {
                        let _ = view.update(cx, |deck, cx| {
                            deck.library.message = Some(
                                if hfs_plus.is_some() {
                                    "Comparing selected playlists and USB…"
                                } else {
                                    "Checking the recovery journal…"
                                }
                                .into(),
                            );
                            cx.notify();
                        });
                        cx.background_executor()
                            .spawn(async move {
                                if let Some(hfs_plus) = hfs_plus {
                                    preview_catalog_tree_sync(&catalog, &selection, &root, hfs_plus)
                                        .map(|plan| (Some(plan), None))
                                        .map_err(|error| error.to_string())
                                } else {
                                    recover_managed_export(&root)
                                        .map(|()| {
                                            (None, Some("USB recovery check finished".to_owned()))
                                        })
                                        .map_err(|error| error.to_string())
                                }
                            })
                            .await
                    }
                    None => Ok((None, None)),
                },
                Ok(Ok(None)) => Ok((None, None)),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok((plan, message)) => {
                        deck.library.sync_plan = plan;
                        deck.library.message = message;
                    }
                    Err(error) => deck.library.message = Some(format!("USB check failed: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_usb_sync(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let Some(plan) = self.library.sync_plan.take() else {
            return;
        };
        let target = plan.destination().to_owned();
        self.library.busy = true;
        self.library.message = Some("Syncing both USB libraries…".into());
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { sync_catalog_playlist(plan) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = Some(match result {
                    Ok(()) => format!("Both USB libraries synced at {}", target.display()),
                    Err(error) => format!("USB sync failed: {error}"),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_usb_folder(&mut self, hfs_plus: bool, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let selection = self.usb_selection();
        if selection.is_empty() {
            self.library.message = Some("Select a playlist or folder to export".into());
            cx.notify();
            return;
        }
        self.library.busy = true;
        self.library.usb_options = false;
        self.library.sync_plan = None;
        self.library.exported = None;
        self.library.message = None;
        let catalog = self.library.path.clone();
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose where to save the USB export folder".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(parent) => {
                        let _ = view.update(cx, |deck, cx| {
                            deck.library.message = Some("Building USB export…".into());
                            cx.notify();
                        });
                        cx.background_executor()
                            .spawn(async move {
                                export_catalog_tree(&catalog, &selection, &parent, hfs_plus)
                                    .map(Some)
                            })
                            .await
                    }
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string().into()),
                Err(error) => Err(error.to_string().into()),
            };
            let _ =
                view.update(cx, |deck, cx| {
                    deck.library.busy = false;
                    deck.library.message =
                        match result {
                            Ok(Some(exported)) => {
                                deck.library.exported = Some(exported);
                                Some(if hfs_plus {
                            "Copy Contents and the hidden .PIONEER folder to the USB root."
                        } else {
                            "Copy Contents and PIONEER to the USB root."
                        }.into())
                            }
                            Ok(None) => None,
                            Err(error) => Some(format!("USB export failed: {error}")),
                        };
                    cx.notify();
                });
        })
        .detach();
        cx.notify();
    }
}
