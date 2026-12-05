use std::path::{Path, PathBuf};

use gpui::{Context, PathPromptOptions, div, prelude::*, px, rgb, uniform_list};

use crate::{
    MissingMediaTrack, RekordboxMigrationAction, catalog_missing_media, catalog_playlists,
    export_rekordbox_collection, import_apple_music_xml, import_rekordbox_collection,
    import_rekordbox_database, relink_missing_media,
};

use super::{PreviewDeck, analysis::AnalysisScope, prepare_catalog};
use crate::desktop::{LINE, MUTED, header_button};

pub(super) fn is_rekordbox_database(path: &Path) -> bool {
    path.is_dir()
        || path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("db") || ext.eq_ignore_ascii_case("zip"))
}

#[derive(Clone, Copy)]
enum ImportKind {
    Rekordbox,
    AppleMusic,
}

impl PreviewDeck {
    fn can_import_apple_music(&self) -> bool {
        !self.performance.active && !self.editor.saving && !self.metadata.is_open()
    }

    pub(super) fn choose_apple_music_xml(&mut self, cx: &mut Context<Self>) {
        if self.library.busy || !self.can_import_apple_music() {
            return;
        }
        self.library.busy = true;
        self.library.message = None;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an exported Apple Music or iTunes XML file".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = chooser.await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(Ok(Some(mut paths))) => {
                        if let Some(path) = paths.pop() {
                            deck.import_collection_as(path, ImportKind::AppleMusic, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        deck.library.message =
                            Some(format!("Could not open Apple Music XML: {error}"));
                    }
                    Err(error) => {
                        deck.library.message =
                            Some(format!("Could not open Apple Music XML: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn import_collection(&mut self, source: PathBuf, cx: &mut Context<Self>) {
        self.import_collection_as(source, ImportKind::Rekordbox, cx);
    }

    fn import_collection_as(&mut self, source: PathBuf, kind: ImportKind, cx: &mut Context<Self>) {
        if self.library.busy
            || (matches!(kind, ImportKind::AppleMusic) && !self.can_import_apple_music())
        {
            return;
        }
        self.library.busy = true;
        self.library.message = Some("Importing collection…".into());
        self.library.rekordbox_report = None;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    prepare_catalog(&catalog)?;
                    let mut skips = String::new();
                    let report = match kind {
                        ImportKind::Rekordbox if is_rekordbox_database(&source) => {
                            import_rekordbox_database(&source, &catalog)?
                        }
                        ImportKind::Rekordbox => import_rekordbox_collection(&source, &catalog)?,
                        ImportKind::AppleMusic => {
                            let report = import_apple_music_xml(&source, &catalog)?;
                            for (count, label) in [
                                (report.nonlocal_tracks, "nonlocal tracks skipped"),
                                (report.unsupported_tracks, "unsupported tracks skipped"),
                                (report.skipped_entries, "playlist entries skipped"),
                            ] {
                                if count != 0 {
                                    skips.push_str(&format!(" · {count} {label}"));
                                }
                            }
                            report.collection
                        }
                    };
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                        report,
                        catalog_playlists(&catalog)?,
                        skips,
                    ))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok((report, playlists, skips)) => {
                        let mut selected = report.collection_id;
                        if matches!(kind, ImportKind::AppleMusic)
                            && report.playlists == 1
                            && let Some(collection) =
                                playlists.iter().find(|playlist| playlist.id == selected)
                            && let Some(playlist) = playlists.iter().find(|playlist| {
                                playlist.source == collection.source && !playlist.is_collection()
                            })
                        {
                            selected = playlist.id;
                        }
                        deck.library.playlists = playlists;
                        deck.open_playlist(selected, cx);
                        deck.analyze_imported(AnalysisScope::playlists([report.collection_id]), cx);
                        let warnings = report
                            .warnings
                            .iter()
                            .filter(|warning| {
                                !matches!(warning.kind, "missing_media" | "unavailable_media")
                            })
                            .count();
                        let mut message = format!(
                            "Imported {} tracks · {} playlists · {} unavailable",
                            report.tracks, report.playlists, report.missing
                        );
                        if warnings != 0 || report.omitted_warnings != 0 {
                            message.push_str(&format!(
                                " · {warnings} other warnings · {} omitted",
                                report.omitted_warnings
                            ));
                        }
                        message.push_str(&skips);
                        deck.library.message = Some(message);
                        deck.library.rekordbox_report =
                            (!report.rekordbox.items.is_empty()).then_some(report.rekordbox);
                    }
                    Err(error) => {
                        deck.library.message = Some(format!("Collection import failed: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn rekordbox_migration_panel(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div().when_some(self.library.rekordbox_report.as_ref(), |panel, report| {
            panel
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .child("Rekordbox import details"),
                        )
                        .child(
                            header_button("close-rekordbox-report", "Close")
                                .h_6()
                                .text_xs()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    deck.library.rekordbox_report = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                    "{} editable smart playlists · {} saved copies · {} history items skipped",
                    report.smart_playlists_translated,
                    report.smart_playlists_snapshotted,
                    report.history_items_skipped
                )))
                .child(
                    div()
                        .id("rekordbox-migration-items")
                        .overflow_y_scroll()
                        .max_h(px(114.0))
                        .children(report.items.iter().map(|item| {
                            use RekordboxMigrationAction::*;
                            let outcome = match item.action {
                                SmartPlaylistTranslated => format!(
                                    "{} editable rules",
                                    item.rule_count.unwrap_or_default()
                                ),
                                SmartPlaylistSnapshot => {
                                    let rules = item.rule_count.map_or_else(
                                        || "dynamic rules skipped".into(),
                                        |rules| format!("{rules} rules skipped"),
                                    );
                                    format!("{} playlist entries kept · {rules}", item.entries)
                                }
                                SkippedHistoryFolder
                                | SkippedDisconnectedHistory
                                | SkippedHistoryType => {
                                    format!("History skipped · {} stored plays", item.entries)
                                }
                            };
                            div()
                                .flex()
                                .flex_col()
                                .py_1()
                                .text_xs()
                                .child(div().child(item.path.join(" › ")))
                                .child(
                                    div().text_color(rgb(MUTED)).child(format!(
                                        "{outcome} · Rekordbox ID {}",
                                        item.source_id
                                    )),
                                )
                                .when_some(item.reason.clone(), |line, reason| {
                                    line.child(div().text_color(rgb(MUTED)).child(reason))
                                })
                        })),
                )
                .when(report.omitted_items > 0, |panel| {
                    panel.child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                        "{} additional item details omitted",
                        report.omitted_items
                    )))
                })
        })
    }

    pub(super) fn choose_export_rekordbox_collection(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let catalog = self.library.path.clone();
        let folder = catalog
            .parent()
            .filter(|path| path.is_dir())
            .unwrap_or_else(|| Path::new("."));
        let chooser = cx.prompt_for_new_path(folder, Some("Wavebox Collection.xml"));
        self.library.busy = true;
        self.library.message = None;
        self.library.exported = None;
        cx.spawn(async move |view, cx| {
            let result: crate::catalog::Result<_> = match chooser.await {
                Ok(Ok(Some(mut destination))) => {
                    if destination.extension().is_none() {
                        destination.set_extension("xml");
                    }
                    let _ = view.update(cx, |deck, cx| {
                        deck.library.message = Some("Exporting collection…".into());
                        cx.notify();
                    });
                    cx.background_executor()
                        .spawn(async move {
                            let report = export_rekordbox_collection(&catalog, &destination)?;
                            Ok(Some((destination, report)))
                        })
                        .await
                }
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string().into()),
                Err(error) => Err(error.to_string().into()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(Some((destination, report))) => {
                        deck.library.exported = Some(destination);
                        let mut message = format!(
                            "Exported {} tracks · {} playlists",
                            report.tracks, report.playlists
                        );
                        for (count, label) in [
                            (report.missing_media, "missing files"),
                            (report.unavailable_media, "tracks without local links"),
                            (report.smart_playlists, "smart playlists saved as static"),
                            (report.renamed_playlists, "name conflicts resolved"),
                            (report.omitted_marks, "marks omitted"),
                            (report.omitted_grid_anchors, "grid anchors omitted"),
                            (report.omitted_cue_colors, "cue colors omitted"),
                            (
                                report.omitted_censor_regions,
                                "Active Censor regions omitted",
                            ),
                            (report.replaced_text_fields, "text values normalized"),
                        ] {
                            if count > 0 {
                                message.push_str(&format!(" · {count} {label}"));
                            }
                        }
                        deck.library.message = Some(message);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        deck.library.message = Some(format!("Collection export failed: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn show_missing_media(&mut self, cx: &mut Context<Self>) {
        let Some(playlist) = self.library.playlist_id().filter(|_| !self.library.busy) else {
            return;
        };
        let catalog = self.library.path.clone();
        self.library.busy = true;
        self.library.message = Some("Checking media locations…".into());
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { catalog_missing_media(&catalog, playlist) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = None;
                match result {
                    Ok(tracks) => deck.library.missing = Some(tracks),
                    Err(error) => {
                        deck.library.message = Some(format!("Could not check media: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_relink_folder(&mut self, cx: &mut Context<Self>) {
        let Some(playlist) = self.library.playlist_id().filter(|_| !self.library.busy) else {
            return;
        };
        self.library.busy = true;
        let catalog = self.library.path.clone();
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the root folder containing your moved audio".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(directory) => {
                        let _ = view.update(cx, |deck, cx| {
                            deck.library.message = Some("Finding missing audio…".into());
                            cx.notify();
                        });
                        cx.background_executor()
                            .spawn(async move {
                                let report = relink_missing_media(&catalog, playlist, &directory)?;
                                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(Some((
                                    report,
                                    catalog_missing_media(&catalog, playlist)?,
                                )))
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
                match result {
                    Ok(Some((report, remaining))) => {
                        deck.open_playlist(playlist, cx);
                        deck.library.missing = Some(remaining);
                        deck.library.message = Some(format!(
                            "Relinked {} · {} ambiguous · {} unmatched",
                            report.relinked, report.ambiguous, report.unmatched
                        ));
                    }
                    Ok(None) => {}
                    Err(error) => deck.library.message = Some(format!("Relink failed: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn missing_media_panel(
        &self,
        tracks: &[MissingMediaTrack],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(41.0))
                    .flex_none()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .flex_1()
                            .child(format!("Missing audio · {}", tracks.len())),
                    )
                    .when(!tracks.is_empty(), |row| {
                        row.child(
                            header_button("relink-folder", "Relink folder").on_click(
                                cx.listener(|deck, _, _, cx| deck.choose_relink_folder(cx)),
                            ),
                        )
                    })
                    .child(
                        header_button("close-missing", "Close").on_click(cx.listener(
                            |deck, _, _, cx| {
                                if !deck.library.busy {
                                    deck.library.missing = None;
                                    cx.notify();
                                }
                            },
                        )),
                    ),
            )
            .when(tracks.is_empty(), |panel| {
                panel.child(
                    div()
                        .flex_1()
                        .flex()
                        .justify_center()
                        .items_center()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("No missing audio"),
                )
            })
            .when(!tracks.is_empty(), |panel| {
                panel.child(
                    uniform_list(
                        "missing-media-list",
                        tracks.len(),
                        cx.processor(|deck, range: std::ops::Range<usize>, _, _| {
                            let Some(tracks) = &deck.library.missing else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|index| tracks.get(index))
                                .map(|track| {
                                    div()
                                        .h_11()
                                        .px_3()
                                        .flex()
                                        .flex_col()
                                        .justify_center()
                                        .text_sm()
                                        .border_b_1()
                                        .border_color(rgb(LINE))
                                        .child(
                                            div().truncate().child(
                                                track
                                                    .title
                                                    .as_deref()
                                                    .unwrap_or("Untitled track")
                                                    .to_owned(),
                                            ),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_xs()
                                                .text_color(rgb(MUTED))
                                                .child(
                                                    track
                                                        .local_path
                                                        .as_deref()
                                                        .unwrap_or(&track.location)
                                                        .to_owned(),
                                                ),
                                        )
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h_0()
                    .w_full(),
                )
            })
    }
}
