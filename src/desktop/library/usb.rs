use gpui::{Context, PathPromptOptions, div, prelude::*, rgb};

use crate::{
    export_catalog_playlist, preview_catalog_sync, recover_managed_export, sync_catalog_playlist,
};

use super::PreviewDeck;
use crate::desktop::{LINE, MUTED, SELECTED, header_button};

impl PreviewDeck {
    pub(in crate::desktop) fn toggle_usb_options(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.usb_options = !self.library.usb_options;
        cx.notify();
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
        div().flex().items_center().flex_none().gap_2().px_3().py_1().border_t_1().border_color(rgb(LINE))
            .child(div().flex_1().min_w_0().flex().flex_col().text_sm()
                .child(div().truncate().child(format!("{} → {}", plan.playlist_name(), plan.destination().display())))
                .child(div().text_xs().text_color(rgb(MUTED)).truncate().child(format!("{} added · {} changed · {} removed · {} unchanged · {:.1} MiB to copy",
                    changes.added, changes.changed, changes.removed, changes.unchanged, changes.bytes_to_copy as f64 / 1_048_576.0))))
            .child(header_button("cancel-usb-sync", "Cancel").on_click(cx.listener(|deck, _, _, cx| { deck.library.sync_plan = None; cx.notify(); })))
            .child(header_button("apply-usb-sync", "Sync both libraries").on_click(cx.listener(|deck, _, _, cx| deck.apply_usb_sync(cx))))
    }

    fn choose_sync_drive(&mut self, hfs_plus: Option<bool>, cx: &mut Context<Self>) {
        let Some(id) = self.library.active.filter(|_| !self.library.busy) else {
            return;
        };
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
                                    "Comparing playlist and USB…"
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
                                    preview_catalog_sync(&catalog, id, &root, hfs_plus)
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
        let Some(id) = self.library.active else {
            return;
        };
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
                                export_catalog_playlist(&catalog, id, &parent, hfs_plus).map(Some)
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
