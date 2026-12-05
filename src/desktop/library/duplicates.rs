use gpui::{Context, Div, Stateful, div, prelude::*, px, rgb};

use crate::{
    CatalogDuplicateReview, DuplicateTrack, catalog::catalog_metadata_rows,
    catalog_duplicate_tracks, catalog_track_preparation, catalog_tracks, merge_catalog_duplicates,
};

use super::{PreviewDeck, TrackRow, TrackSource, load_playlist_rows};
use crate::desktop::{
    ACCENT, Icon, LINE, MUTED, SELECTED, TrackId, WARNING, header_button, icon_label,
};

pub(in crate::desktop) struct DuplicateReview {
    scan: CatalogDuplicateReview,
    index: usize,
    keep: Option<i64>,
    error: Option<String>,
    merged: usize,
}

impl PreviewDeck {
    pub(super) fn duplicate_review_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().px_2().child(
            icon_label("scan-duplicates", Icon::Search, "Find duplicates…")
                .w_full()
                .px_1()
                .h_7()
                .text_xs()
                .when(self.library.duplicates.is_some(), |button| {
                    button.bg(rgb(SELECTED))
                })
                .on_click(cx.listener(|deck, _, _, cx| deck.scan_duplicate_tracks(cx))),
        )
    }

    fn scan_duplicate_tracks(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.duplicates = None;
        self.library.message = Some("Checking for duplicate audio…".into());
        self.library.missing = None;
        self.library.device_review = None;
        self.library.usb_adoption = None;
        self.library.sync_plan = None;
        self.library.exported = None;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { catalog_duplicate_tracks(&catalog) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = None;
                match result {
                    Ok(scan) => {
                        deck.library.duplicates = Some(DuplicateReview {
                            scan,
                            index: 0,
                            keep: None,
                            error: None,
                            merged: 0,
                        })
                    }
                    Err(error) => {
                        deck.library.message = Some(format!("Duplicate scan failed: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn merge_reviewed_duplicates(&mut self, cx: &mut Context<Self>) {
        if self.library.busy || self.editor.saving || self.load.is_some() {
            return;
        }
        let Some(review) = &self.library.duplicates else {
            return;
        };
        let Some(keep) = review.keep.filter(|_| review.error.is_none()) else {
            return;
        };
        let index = review.index;
        let Some(group) = review
            .scan
            .groups
            .get(index)
            .filter(|group| group.conflict().is_none())
            .cloned()
        else {
            return;
        };
        let ids = group
            .tracks()
            .iter()
            .map(|track| TrackId::Catalog(track.id))
            .collect::<Vec<_>>();
        let catalog = self.library.path.clone();
        let source = self.library.source;
        let smart = self
            .library
            .active_playlist()
            .is_some_and(|playlist| playlist.smart_rules.is_some());
        self.library.busy = true;
        self.library.message = Some("Rechecking audio and merging catalog tracks…".into());
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let report = merge_catalog_duplicates(&catalog, &group, keep)?;
                    let rows = match source {
                        TrackSource::Fixture => Ok(None),
                        TrackSource::AllTracks | TrackSource::Related => catalog_tracks(&catalog)
                            .map(|tracks| Some(tracks.into_iter().map(TrackRow::from).collect())),
                        TrackSource::Playlist(id) => {
                            load_playlist_rows(&catalog, id, smart).map(Some)
                        }
                    };
                    let current = catalog_metadata_rows(&catalog, &[keep]).and_then(|tracks| {
                        let row = tracks
                            .into_iter()
                            .next()
                            .ok_or("The kept track is missing")?;
                        Ok((
                            TrackRow::from(row),
                            catalog_track_preparation(&catalog, keep)?,
                        ))
                    });
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>((report, rows, current))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = None;
                match result {
                    Ok((report, rows, current)) => {
                        for track_id in &ids {
                            if let TrackId::Catalog(id) = *track_id {
                                deck.invalidate_sampler_censor(id, None);
                            }
                        }
                        if let Some(review) = &mut deck.library.duplicates {
                            review.scan.groups.remove(index);
                            review.index = index.min(review.scan.groups.len().saturating_sub(1));
                            review.keep = None;
                            review.merged += report.merged;
                        }
                        deck.library.message = Some(format!(
                            "Merged {} track{} · updated {} playlist entries",
                            report.merged,
                            if report.merged == 1 { "" } else { "s" },
                            report.playlist_entries,
                        ));
                        match rows {
                            Ok(Some(rows)) => {
                                if let Some(related) = &mut deck.library.related {
                                    related.remap_reference(&ids, keep);
                                }
                                deck.replace_tracks(deck.playlist.clone(), rows, cx);
                            }
                            Ok(None) => {}
                            Err(error) => {
                                deck.library.message = Some(format!(
                                    "Merge saved. Could not reload the current tracks: {error}"
                                ))
                            }
                        }
                        if let Some(loaded) = deck
                            .loaded
                            .as_mut()
                            .filter(|loaded| ids.contains(&loaded.track.id))
                        {
                            match current {
                                Ok((row, preparation)) => {
                                    loaded.track = row;
                                    deck.show_saved_preparation(keep, preparation, cx);
                                    deck.reset_editor(None, cx);
                                }
                                Err(error) => {
                                    deck.library.message = Some(format!(
                                        "Merge saved. Could not reload the kept track: {error}"
                                    ))
                                }
                            }
                        }
                        deck.reload_censored_sampler(cx);
                    }
                    Err(error) => {
                        if let Some(review) = &mut deck.library.duplicates {
                            review.error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn duplicate_review_panel(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel = div().flex().flex_col().flex_1().min_w_0().min_h_0();
        let Some(review) = &self.library.duplicates else {
            return panel;
        };
        let total = review.scan.groups.len();
        let busy = self.library.busy;
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(41.0))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(div().flex_1().child("Exact duplicates"))
            .child(
                header_button("rescan-duplicates", "Scan again")
                    .on_click(cx.listener(|deck, _, _, cx| deck.scan_duplicate_tracks(cx))),
            )
            .child(
                header_button("close-duplicates", "Close").on_click(cx.listener(
                    |deck, _, _, cx| {
                        if !deck.library.busy {
                            deck.library.duplicates = None;
                            cx.notify();
                        }
                    },
                )),
            );
        let panel =
            panel
                .child(header)
                .when(review.scan.unavailable > 0, |panel| {
                    panel.child(div().px_3().pt_2().text_xs().text_color(rgb(MUTED)).child(
                        format!("{} tracks had unavailable audio", review.scan.unavailable,),
                    ))
                });
        let Some(group) = review.scan.groups.get(review.index) else {
            return panel.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if review.merged == 0 {
                        "No byte-identical tracks found".to_owned()
                    } else {
                        format!("Review complete · {} tracks merged", review.merged)
                    }),
            );
        };
        let selected = review.keep;
        let can_merge = selected.is_some()
            && group.conflict().is_none()
            && review.error.is_none()
            && !busy
            && !self.editor.saving
            && self.load.is_none();
        let message = review.error.as_deref().or(group.conflict());
        let group_bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .h_9()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(div().flex_1().text_sm().child(format!(
                "Group {} of {total} · {} tracks",
                review.index + 1,
                group.tracks().len()
            )))
            .when(review.index > 0, |bar| {
                bar.child(
                    header_button("previous-duplicate-group", "Previous")
                        .on_click(cx.listener(|deck, _, _, cx| deck.move_duplicate_group(-1, cx))),
                )
            })
            .when(review.index + 1 < total, |bar| {
                bar.child(
                    header_button("next-duplicate-group", "Next")
                        .on_click(cx.listener(|deck, _, _, cx| deck.move_duplicate_group(1, cx))),
                )
            });
        panel.child(group_bar)
            .child(div().id("duplicate-candidates").flex_1().min_h_0().overflow_y_scroll().children(
                group.tracks().iter().map(|track| self.duplicate_candidate(track, selected == Some(track.id), cx)),
            ))
            .child(div().flex().flex_none().items_center().gap_3().px_3().py_2().border_t_1().border_color(rgb(LINE))
                .child(div().flex_1().min_w_0().text_sm().text_color(rgb(if message.is_some() { WARNING } else { MUTED })).child(
                    message.map_or_else(|| "Choose the track to keep. The merge updates playlists and preparation. Audio files stay in place.".to_owned(), str::to_owned),
                ))
                .child(header_button("apply-duplicate-merge", "Merge into selected track")
                    .when(!can_merge, |button| button.opacity(0.45).cursor_default())
                    .on_click(cx.listener(|deck, _, _, cx| deck.merge_reviewed_duplicates(cx))),
                ),
            )
    }

    fn move_duplicate_group(&mut self, offset: isize, cx: &mut Context<Self>) {
        if !self.library.busy
            && let Some(review) = &mut self.library.duplicates
            && let Some(index) = review
                .index
                .checked_add_signed(offset)
                .filter(|index| *index < review.scan.groups.len())
        {
            review.index = index;
            review.keep = None;
            review.error = None;
            cx.notify();
        }
    }

    fn duplicate_candidate(
        &self,
        track: &DuplicateTrack,
        keep: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = track.id;
        let title = track
            .title
            .clone()
            .or_else(|| {
                track
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Untitled track".into());
        let label = match &track.artist {
            Some(artist) => format!("{title} · {artist}"),
            None => title,
        };
        let source = if track.source == "wavebox:local" {
            "Wavebox".to_owned()
        } else {
            format!("{} · Track {}", track.source, track.external_key)
        };
        let key = track
            .key_code
            .and_then(crate::MusicalKey::from_code)
            .map_or_else(String::new, |key| format!(" · Key {key}"));
        div()
            .id(("duplicate-candidate", id as usize))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .when(keep, |row| row.bg(rgb(SELECTED)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .text_sm()
                    .child(label)
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(track.path.display().to_string()),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child(source))
                    .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                        "Playlist entries {} · Cues {} · Loops {} · Grid anchors {}{key}",
                        track.playlist_entries, track.cues, track.loops, track.grid_anchors,
                    ))),
            )
            .child(
                header_button(
                    "keep-duplicate-candidate",
                    if keep {
                        "Selected to keep"
                    } else {
                        "Keep this track"
                    },
                )
                .when(keep, |button| button.text_color(rgb(ACCENT)))
                .on_click(cx.listener(move |deck, _, _, cx| {
                    if !deck.library.busy
                        && let Some(review) = &mut deck.library.duplicates
                    {
                        review.keep = Some(id);
                        cx.notify();
                    }
                })),
            )
    }
}
