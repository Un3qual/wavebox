use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use gpui::{Context, PathPromptOptions, div, prelude::*, px, rgb, uniform_list};

use crate::{
    BackedUpUsbAdoption, CatalogExportSelection, CatalogSyncChangeKind, UsbAdoptionPreview,
    UsbMySettingsProfile, UsbPlayerSetting, UsbPlaylistInventory, UsbTempoRange,
    export_catalog_tree, export_catalog_tree_with_settings, preview_catalog_tree_sync,
    preview_usb_adoption, recover_managed_export, sync_catalog_playlist,
};

use super::{PreviewDeck, volumes::DriveId};
use crate::desktop::{LINE, MUTED, SELECTED, header_button};

pub(in crate::desktop) enum AdoptionReview {
    Inspected(UsbAdoptionPreview),
    BackedUp(BackedUpUsbAdoption),
}

fn sync_action(kind: CatalogSyncChangeKind) -> &'static str {
    match kind {
        CatalogSyncChangeKind::Add => "Add",
        CatalogSyncChangeKind::Update => "Update",
        CatalogSyncChangeKind::Remove => "Remove",
    }
}

pub(super) async fn resolve_drive<E: std::fmt::Display>(
    selected: Option<&DriveId>,
    chooser: Option<
        impl Future<Output = std::result::Result<gpui::Result<Option<Vec<PathBuf>>>, E>>,
    >,
) -> Result<Option<PathBuf>, String> {
    if let Some(selected) = selected {
        return Ok(Some(selected.root.clone()));
    }
    let Some(chooser) = chooser else {
        return Ok(None);
    };
    Ok(chooser
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?
        .and_then(|paths| paths.into_iter().next()))
}

enum UsbCheck {
    Cancelled,
    Ready(Box<crate::CatalogSyncPlan>),
    Blocked(Vec<String>),
    Recovered,
}

impl PreviewDeck {
    pub(super) fn choose_restore_usb(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.message = None;
        self.library.exported = None;
        let pick_folder = |prompt: &'static str| PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        };
        let chooser = cx.prompt_for_paths(pick_folder("Choose a Wavebox USB backup"));
        cx.spawn(async move |view, cx| {
            let result = async {
                let Some(backup) = chooser
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?
                    .and_then(|paths| paths.into_iter().next())
                else {
                    return Ok(false);
                };
                let drive_chooser = view
                    .update(cx, |_, cx| {
                        cx.prompt_for_paths(pick_folder("Restore backup to a spare USB drive"))
                    })
                    .map_err(|error| error.to_string())?;
                let Some(drive) = drive_chooser
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?
                    .and_then(|paths| paths.into_iter().next())
                else {
                    return Ok(false);
                };
                let _ = view.update(cx, |deck, cx| {
                    deck.library.message = Some("Verifying and restoring the USB backup…".into());
                    cx.notify();
                });
                cx.background_executor()
                    .spawn(async move {
                        crate::restore_usb_backup(&backup, &drive)
                            .map_err(|error| error.to_string())
                    })
                    .await?;
                Ok::<_, String>(true)
            }
            .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = match result {
                    Ok(true) => Some("USB backup restored and verified".into()),
                    Ok(false) => None,
                    Err(error) => Some(format!("USB restore failed. {error}")),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn toggle_usb_options(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.usb_check_issues.clear();
        self.library.usb_options = !self.library.usb_options;
        if self.library.usb_options {
            if self.library.devices.selected.is_none() {
                self.library.usb_selected = self.default_usb_selection();
            }
            self.refresh_devices(cx);
        }
        cx.notify();
    }

    fn toggle_usb_selection(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.sync_plan = None;
        if ids.iter().all(|id| self.library.usb_selected.contains(id)) {
            self.library.usb_selected.retain(|id| !ids.contains(id));
        } else {
            self.library.usb_selected.extend(ids);
        }
        self.remember_usb_selection();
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
            .playlists
            .iter()
            .filter(|playlist| self.library.usb_selected.contains(&playlist.id))
            .map(|playlist| CatalogExportSelection::Playlist(playlist.id))
            .collect()
    }

    pub(super) fn usb_options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(self.mounted_devices(cx))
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
                                if !deck.library.busy {
                                    deck.library.usb_sync_mode = false;
                                    deck.library.sync_plan = None;
                                    cx.notify();
                                }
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
                                if !deck.library.busy {
                                    deck.library.usb_sync_mode = true;
                                    cx.notify();
                                }
                            })),
                    ),
            );
        if self.library.usb_edit_settings {
            return panel.child(self.usb_settings_controls(cx));
        }
        panel
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("{} selected", self.library.usb_selected.len())),
            )
            .child(self.usb_choices(cx))
            .child(self.usb_settings_controls(cx))
            .when_some(
                self.library
                    .devices
                    .drive()
                    .filter(|_| self.library.usb_sync_mode),
                |panel, drive| {
                    if let Some(layout) = drive.sync_layout() {
                        let id = drive.id.clone();
                        panel.child(
                            header_button("preview-mounted-usb-sync", "Preview sync")
                                .h_7()
                                .px_1()
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.choose_sync_drive(Some(layout), Some(id.clone()), cx)
                                })),
                        )
                    } else {
                        panel.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("Sync requires writable FAT, exFAT or HFS+."),
                        )
                    }
                },
            )
            .when(
                !self.library.usb_sync_mode || self.library.devices.drive().is_none(),
                |panel| {
                    panel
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
                                        .on_click(cx.listener(|deck, _, _, cx| {
                                            deck.select_usb_destination(false, cx)
                                        })),
                                )
                                .child(header_button("usb-hfs", "HFS+").h_7().px_1().on_click(
                                    cx.listener(|deck, _, _, cx| {
                                        deck.select_usb_destination(true, cx)
                                    }),
                                )),
                        )
                },
            )
            .child(
                header_button("adopt-rekordbox-usb", "Adopt Rekordbox USB…")
                    .h_7()
                    .px_1()
                    .on_click(cx.listener(|deck, _, _, cx| deck.choose_adoption_usb(cx))),
            )
            .child(
                header_button("restore-usb-backup", "Restore USB backup…")
                    .h_7()
                    .px_1()
                    .on_click(cx.listener(|deck, _, _, cx| deck.choose_restore_usb(cx))),
            )
            .when(
                self.library.usb_sync_mode && self.library.devices.drive().is_none(),
                |panel| {
                    panel.child(
                        header_button("recover-usb", "Recover USB…")
                            .h_7()
                            .px_1()
                            .on_click(
                                cx.listener(|deck, _, _, cx| {
                                    deck.choose_sync_drive(None, None, cx)
                                }),
                            ),
                    )
                },
            )
    }

    fn usb_settings_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let profile = self.library.usb_settings.as_ref();
        let label = profile.map_or_else(
            || "Add My Settings…".to_owned(),
            |profile| format!("My Settings ({})", profile.file_count()),
        );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        header_button("usb-my-settings", label)
                            .h_7()
                            .px_1()
                            .text_xs()
                            .on_click(cx.listener(|deck, _, _, cx| deck.choose_usb_settings(cx))),
                    )
                    .when(profile.is_some(), |row| {
                        row.child(
                            header_button(
                                "edit-usb-my-settings",
                                if self.library.usb_edit_settings {
                                    "Done"
                                } else {
                                    "Edit"
                                },
                            )
                            .h_7()
                            .px_1()
                            .text_xs()
                            .when(self.library.usb_edit_settings, |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.library.usb_edit_settings = !deck.library.usb_edit_settings;
                                cx.notify();
                            })),
                        )
                        .child(
                            header_button("clear-usb-my-settings", "Clear")
                                .h_7()
                                .px_1()
                                .text_xs()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    if !deck.library.busy {
                                        deck.library.usb_settings = None;
                                        deck.library.usb_edit_settings = false;
                                        deck.library.sync_plan = None;
                                        deck.library.message = None;
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            .when_some(
                profile.filter(|_| self.library.usb_edit_settings),
                |panel, profile| panel.child(self.usb_settings_editor(profile, cx)),
            )
    }

    fn usb_settings_editor(
        &self,
        profile: &UsbMySettingsProfile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use UsbPlayerSetting::*;
        let fields: [(&str, &[(&str, UsbPlayerSetting)]); 5] = [
            (
                "Auto Cue",
                &[("Off", AutoCue(false)), ("On", AutoCue(true))],
            ),
            (
                "Quantize",
                &[("Off", Quantize(false)), ("On", Quantize(true))],
            ),
            (
                "Master Tempo",
                &[("Off", MasterTempo(false)), ("On", MasterTempo(true))],
            ),
            (
                "Jog Mode",
                &[("CDJ", VinylMode(false)), ("Vinyl", VinylMode(true))],
            ),
            (
                "Tempo Range",
                &[
                    ("±6%", TempoRange(UsbTempoRange::SixPercent)),
                    ("±10%", TempoRange(UsbTempoRange::TenPercent)),
                    ("±16%", TempoRange(UsbTempoRange::SixteenPercent)),
                    ("Wide", TempoRange(UsbTempoRange::Wide)),
                ],
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(
                fields
                    .into_iter()
                    .enumerate()
                    .map(|(field, (label, choices))| {
                        let recognized = choices
                            .iter()
                            .any(|(_, setting)| profile.player_setting_is(*setting));
                        div()
                            .id(("usb-player-setting", field))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(76.0))
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .when(choices.len() > 2 || !recognized, |label| label.w_full())
                                    .child(if recognized {
                                        label.to_owned()
                                    } else {
                                        format!("{label} · Unknown")
                                    }),
                            )
                            .children(choices.iter().enumerate().map(
                                |(choice, &(label, setting))| {
                                    header_button(("usb-setting-choice", choice), label)
                                        .h_6()
                                        .px_1()
                                        .text_xs()
                                        .when(profile.player_setting_is(setting), |button| {
                                            button.bg(rgb(SELECTED))
                                        })
                                        .on_click(cx.listener(move |deck, _, _, cx| {
                                            if !deck.library.busy
                                                && let Some(profile) =
                                                    &mut deck.library.usb_settings
                                            {
                                                profile.set_player_setting(setting);
                                                deck.library.sync_plan = None;
                                                cx.notify();
                                            }
                                        }))
                                },
                            ))
                    }),
            )
    }

    fn select_usb_destination(&mut self, hfs_plus: bool, cx: &mut Context<Self>) {
        if self.library.usb_sync_mode {
            self.choose_sync_drive(Some(hfs_plus), None, cx);
        } else {
            self.choose_usb_folder(hfs_plus, cx);
        }
    }

    fn choose_usb_settings(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.message = None;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a My Settings folder or source USB drive".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(mut paths))) => match paths.pop() {
                    Some(path) => cx
                        .background_executor()
                        .spawn(async move { UsbMySettingsProfile::load(&path).map(Some) })
                        .await
                        .map_err(|error| error.to_string()),
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(Some(profile)) => {
                        deck.library.usb_settings = Some(profile);
                        deck.library.usb_edit_settings = false;
                        deck.library.sync_plan = None;
                        deck.library.message =
                            Some("My Settings will be included in the next package or sync".into());
                    }
                    Ok(None) => {}
                    Err(error) => {
                        deck.library.message = Some(format!("Could not load My Settings. {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn sync_preview(
        &self,
        plan: &crate::CatalogSyncPlan,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let changes = plan.changes();
        let player_edits = plan.has_player_edits();
        let rows = plan.playlist_changes().len() + plan.audio_changes().len();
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
                        "Audio · {} add · {} update · {} remove · {} reuse · {:.1} MiB to copy",
                        changes.added, changes.changed, changes.removed, changes.unchanged,
                        changes.bytes_to_copy as f64 / 1_048_576.0
                    )))
                    .when(plan.settings_file_count() > 0, |summary| {
                        summary.child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                            "Install {} selected My Settings files",
                            plan.settings_file_count()
                        )))
                    })
                    .when_some(plan.free_bytes(), |summary, free| {
                        summary.child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                            "{:.1} MiB available before staging library and analysis files",
                            free as f64 / 1_048_576.0
                        )))
                    })
                    .child(div().text_xs().child(format!(
                        "Rebuild both libraries with {} playlists and their metadata, cues, and analysis",
                        plan.playlist_count()
                    )))
                    .when(rows > 0, |summary| {
                        summary.child(uniform_list(
                            "usb-sync-changes",
                            rows,
                            cx.processor(|deck, range: std::ops::Range<usize>, _, _| {
                                let Some(plan) = &deck.library.sync_plan else {
                                    return Vec::new();
                                };
                                let playlists = plan.playlist_changes();
                                range.filter_map(|index| {
                                    let (action, kind, name, path) = if let Some(change) = playlists.get(index) {
                                        (sync_action(change.kind), "playlist", adoption_playlist_label(&change.playlist), None)
                                    } else {
                                        let change = plan.audio_changes().get(index - playlists.len())?;
                                        (sync_action(change.kind), "audio", change.title.clone().unwrap_or_else(|| "Audio file".into()), Some(change.path.display().to_string()))
                                    };
                                    Some(div()
                                        .h_8()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .justify_center()
                                        .text_xs()
                                        .child(div().truncate().child(format!("{action} {kind} · {name}")))
                                        .when_some(path, |row, path| row.child(div().truncate().text_color(rgb(MUTED)).child(path))))
                                }).collect()
                            }),
                        ).h(px(32.0 * rows.min(4) as f32)))
                    })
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

    pub(in crate::desktop) fn usb_check_issues(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().text_sm().child("USB sync is blocked"))
                    .child(
                        header_button("dismiss-usb-check", "Close").on_click(cx.listener(
                            |deck, _, _, cx| {
                                deck.library.usb_check_issues.clear();
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .id("usb-check-issues")
                    .overflow_y_scroll()
                    .max_h(px(128.0))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .children(
                        self.library
                            .usb_check_issues
                            .iter()
                            .cloned()
                            .map(|issue| div().child(issue)),
                    ),
            )
    }

    pub(super) fn choose_sync_drive(
        &mut self,
        hfs_plus: Option<bool>,
        selected: Option<DriveId>,
        cx: &mut Context<Self>,
    ) {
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
        let settings = self.library.usb_settings.clone();
        self.library.busy = true;
        self.library.sync_plan = None;
        self.library.usb_check_issues.clear();
        self.library.usb_adoption = None;
        self.library.exported = None;
        self.library.message = None;
        let chooser = selected.is_none().then(|| {
            cx.prompt_for_paths(PathPromptOptions {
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
            })
        });
        cx.spawn(async move |view, cx| {
            let result = async {
                let Some(root) = resolve_drive(selected.as_ref(), chooser).await? else {
                    return Ok(UsbCheck::Cancelled);
                };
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
                        if let Some(selected) = selected {
                            selected
                                .check_mounted()
                                .map_err(|error| error.to_string())?;
                        }
                        if let Some(hfs_plus) = hfs_plus {
                            let result = match settings.as_ref() {
                                Some(profile) => crate::preview_catalog_tree_sync_with_settings(
                                    &catalog, &selection, &root, hfs_plus, profile,
                                ),
                                None => {
                                    preview_catalog_tree_sync(&catalog, &selection, &root, hfs_plus)
                                }
                            };
                            match result {
                                Ok(plan) => Ok(UsbCheck::Ready(Box::new(plan))),
                                Err(error) => match error.downcast_ref::<crate::UsbMediaIssues>() {
                                    Some(issues) => {
                                        Ok(UsbCheck::Blocked(issues.messages().to_vec()))
                                    }
                                    None => Err(error.to_string()),
                                },
                            }
                        } else {
                            recover_managed_export(&root)
                                .map(|()| UsbCheck::Recovered)
                                .map_err(|error| error.to_string())
                        }
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = None;
                match result {
                    Ok(UsbCheck::Ready(plan)) => deck.library.sync_plan = Some(*plan),
                    Ok(UsbCheck::Blocked(issues)) => deck.library.usb_check_issues = issues,
                    Ok(UsbCheck::Recovered) => {
                        deck.library.message = Some("USB recovery check finished".into());
                        deck.refresh_devices(cx);
                    }
                    Ok(UsbCheck::Cancelled) => {}
                    Err(error) => deck.library.message = Some(format!("USB check failed. {error}")),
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
                    Ok(()) => format!(
                        "Both USB libraries synced and verified at {}",
                        target.display()
                    ),
                    Err(error) => format!("USB sync failed. {error}"),
                });
                deck.refresh_devices(cx);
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
        self.library.usb_check_issues.clear();
        self.library.usb_adoption = None;
        self.library.exported = None;
        self.library.message = None;
        let catalog = self.library.path.clone();
        let settings = self.library.usb_settings.clone();
        let include_settings = settings.is_some();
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
                                match settings.as_ref() {
                                    Some(profile) => export_catalog_tree_with_settings(
                                        &catalog, &selection, &parent, hfs_plus, profile,
                                    ),
                                    None => {
                                        export_catalog_tree(&catalog, &selection, &parent, hfs_plus)
                                    }
                                }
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
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = match result {
                    Ok(Some(exported)) => {
                        deck.library.exported = Some(exported);
                        let folder = if hfs_plus {
                            "the hidden .PIONEER folder"
                        } else {
                            "PIONEER"
                        };
                        let prefix = if include_settings {
                            "My Settings included. "
                        } else {
                            ""
                        };
                        Some(format!(
                            "{prefix}Copy Contents and {folder} to the USB root."
                        ))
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

fn adoption_playlist_label(playlist: &UsbPlaylistInventory) -> String {
    format!(
        "{} · {} tracks",
        playlist.path.join(" / "),
        playlist.track_count
    )
}

impl PreviewDeck {
    pub(in crate::desktop) fn usb_adoption_panel(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel = div()
            .flex_none()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .flex()
            .flex_col()
            .gap_1();
        let Some(review) = self.library.usb_adoption.as_ref() else {
            return panel;
        };
        let (target, libraries, replacement, changes, backup) = match review {
            AdoptionReview::Inspected(review) => (
                review.destination(),
                review.libraries(),
                review.replacement(),
                review.changes(),
                None,
            ),
            AdoptionReview::BackedUp(review) => (
                review.destination(),
                review.libraries(),
                review.replacement(),
                review.changes(),
                Some(review.backup_path()),
            ),
        };
        let mut inventory = div()
            .id("usb-adoption-inventory")
            .max_h(px(128.0))
            .overflow_y_scroll()
            .text_xs();
        for library in libraries {
            inventory = inventory
                .child(div().text_color(rgb(MUTED)).child(format!(
                    "On USB · {} · {} playlists · {} tracks",
                    library.format.label(),
                    library.playlists.len(),
                    library.track_count,
                )))
                .children(
                    library
                        .playlists
                        .iter()
                        .map(|playlist| div().pl_2().child(adoption_playlist_label(playlist))),
                );
        }
        inventory = inventory
            .child(div().mt_1().text_color(rgb(MUTED)).child(format!(
                "Device Library + OneLibrary replacement · {} playlists · {} audio files · {:.1} MiB to copy",
                replacement.len(),
                changes.added,
                changes.bytes_to_copy as f64 / 1_048_576.0,
            )))
            .children(
                replacement
                    .iter()
                    .map(|playlist| div().pl_2().child(adoption_playlist_label(playlist))),
            );
        panel
            .child(div().text_sm().child(format!("Adopt USB · {}", target.display())))
            .child(div().text_xs().child(
                "Adoption replaces the active libraries, including old playlists, history and player edits. The backup keeps those files and the original Contents. Existing audio and other root files stay on the USB.",
            ))
            .child(inventory)
            .when_some(backup, |panel, path| {
                panel.child(div().text_xs().child(format!("Verified backup at {}", path.display())))
            })
            .child(
                div().flex().gap_2()
                    .child(header_button("cancel-usb-adoption", "Cancel").on_click(cx.listener(
                        |deck, _, _, cx| {
                            if !deck.library.busy {
                                deck.library.usb_adoption = None;
                                cx.notify();
                            }
                        },
                    )))
                    .when_some(backup.map(Path::to_owned), |row, path| {
                        row.child(header_button("reveal-adoption-backup", "Show backup")
                            .on_click(move |_, _, cx| cx.reveal_path(&path)))
                    })
                    .child(
                        header_button(
                            "continue-usb-adoption",
                            if backup.is_some() { "Replace libraries and adopt" } else { "Choose backup folder…" },
                        )
                        .on_click(cx.listener(move |deck, _, _, cx| {
                            if matches!(deck.library.usb_adoption, Some(AdoptionReview::BackedUp(_))) {
                                deck.apply_usb_adoption(cx);
                            } else {
                                deck.choose_adoption_backup(cx);
                            }
                        })),
                    ),
            )
    }

    fn choose_adoption_usb(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let selection = self.usb_selection();
        if selection.is_empty() {
            self.library.message =
                Some("Select a playlist or folder to sync on the adopted USB".into());
            cx.notify();
            return;
        }
        let catalog = self.library.path.clone();
        self.library.busy = true;
        self.library.usb_options = false;
        self.library.sync_plan = None;
        self.library.usb_check_issues.clear();
        self.library.usb_adoption = None;
        self.library.exported = None;
        self.library.message = None;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a Rekordbox USB root to inspect".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(root) => {
                        let _ = view.update(cx, |deck, cx| {
                            deck.library.message =
                                Some("Inspecting the existing USB libraries…".into());
                            cx.notify();
                        });
                        cx.background_executor()
                            .spawn(async move {
                                preview_usb_adoption(&catalog, &selection, &root)
                                    .map(Some)
                                    .map_err(|error| error.to_string())
                            })
                            .await
                    }
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = None;
                match result {
                    Ok(review) => deck.library.usb_adoption = review.map(AdoptionReview::Inspected),
                    Err(error) => {
                        deck.library.usb_options = true;
                        deck.library.message = Some(format!("USB adoption check failed: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_adoption_backup(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.message = None;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a backup folder outside the Rekordbox USB".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(parent) => {
                        let review = view
                            .update(cx, |deck, cx| {
                                deck.library.message =
                                    Some("Copying and verifying the USB backup…".into());
                                cx.notify();
                                deck.library.usb_adoption.take()
                            })
                            .ok()
                            .flatten();
                        if let Some(AdoptionReview::Inspected(review)) = review {
                            cx.background_executor()
                                .spawn(async move {
                                    review
                                        .back_up(&parent)
                                        .map(Some)
                                        .map_err(|error| error.to_string())
                                })
                                .await
                        } else {
                            Ok(None)
                        }
                    }
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = None;
                match result {
                    Ok(Some(review)) => {
                        deck.library.usb_adoption = Some(AdoptionReview::BackedUp(review))
                    }
                    Ok(None) => {}
                    Err(error) => {
                        deck.library.usb_options = true;
                        deck.library.message = Some(format!("USB backup failed: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_usb_adoption(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let Some(AdoptionReview::BackedUp(review)) = self.library.usb_adoption.take() else {
            return;
        };
        let target = review.destination().to_owned();
        let backup = review.backup_path().to_owned();
        self.library.busy = true;
        self.library.message = Some("Verifying backup and adopting the USB…".into());
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { review.apply() })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = Some(match result {
                    Ok(()) => format!(
                        "Adopted {}. Original libraries and Contents backed up at {}",
                        target.display(),
                        backup.display()
                    ),
                    Err(error) => {
                        deck.library.usb_options = true;
                        deck.library.usb_sync_mode = true;
                        format!("USB adoption failed: {error}")
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
