use std::path::{Path, PathBuf};

use gpui::{Context, div, prelude::*, px, rgb, uniform_list};

use crate::{
    MissingMediaTrack, RekordboxMigrationAction, catalog_missing_media,
    export_rekordbox_collection, import_apple_music_xml, import_rekordbox_collection,
    import_rekordbox_database, relink_missing_media,
};

use super::{Change, PlaylistWrite, PreviewDeck, analysis::AnalysisScope, dialog, prepare_catalog};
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
        self.library.message = None;
        let chooser = dialog::open(
            cx,
            dialog::Open::File,
            "Choose an exported Apple Music or iTunes XML file",
        );
        self.library_task(
            async move |_, _| chooser.await,
            |deck, result, cx| match result {
                Ok(Some(path)) => deck.import_collection_as(path, ImportKind::AppleMusic, cx),
                Ok(None) => {}
                Err(error) => {
                    deck.library.message = Some(format!("Could not open Apple Music XML: {error}"))
                }
            },
            cx,
        );
    }

    pub(super) fn import_collection(&mut self, source: PathBuf, cx: &mut Context<Self>) {
        self.import_collection_as(source, ImportKind::Rekordbox, cx);
    }

    fn import_collection_as(&mut self, source: PathBuf, kind: ImportKind, cx: &mut Context<Self>) {
        if matches!(kind, ImportKind::AppleMusic) && !self.can_import_apple_music() {
            return;
        }
        self.write_playlist(PlaylistWrite::ImportCollection, cx, move |catalog| {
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
            let warnings = report
                .warnings
                .iter()
                .filter(|warning| !matches!(warning.kind, "missing_media" | "unavailable_media"))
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
            let mut change = Change::open(report.collection_id);
            change.message = Some(message);
            change.open_single_member =
                matches!(kind, ImportKind::AppleMusic) && report.playlists == 1;
            change.import_analysis = Some(AnalysisScope::playlists([report.collection_id]));
            change.rekordbox_report =
                (!report.rekordbox.items.is_empty()).then_some(report.rekordbox);
            Ok(change)
        });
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
        let chooser = dialog::save(cx, &catalog, "Wavebox Collection.xml");
        self.library.message = None;
        self.library.exported = None;
        self.library_task(
            async move |view, cx| {
                let Some(destination) = chooser.await? else {
                    return Ok(None);
                };
                let _ = view.update(cx, |deck, cx| {
                    deck.library.message = Some("Exporting collection…".into());
                    cx.notify();
                });
                cx.background_executor()
                    .spawn(async move {
                        export_rekordbox_collection(&catalog, &destination)
                            .map(|report| Some((destination, report)))
                            .map_err(|error| error.to_string())
                    })
                    .await
            },
            |deck, result, _| match result {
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
            },
            cx,
        );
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
        let catalog = self.library.path.clone();
        let chooser = dialog::open(
            cx,
            dialog::Open::Folder,
            "Choose the root folder containing your moved audio",
        );
        self.library_task(
            async move |view, cx| -> crate::catalog::Result<_> {
                let Some(directory) = chooser.await? else {
                    return Ok(None);
                };
                let _ = view.update(cx, |deck, cx| {
                    deck.library.message = Some("Finding missing audio…".into());
                    cx.notify();
                });
                cx.background_executor()
                    .spawn(async move {
                        let report = relink_missing_media(&catalog, playlist, &directory)?;
                        let remaining = catalog_missing_media(&catalog, playlist)?;
                        Ok(Some((report, remaining)))
                    })
                    .await
            },
            move |deck, result, cx| match result {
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
            },
            cx,
        );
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
