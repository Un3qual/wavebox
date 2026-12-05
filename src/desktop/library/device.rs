use std::{collections::HashSet, sync::Arc};

use gpui::{Context, PathPromptOptions, div, prelude::*, px, rgb, uniform_list};

use crate::{
    DeviceCueReview, DeviceReview, MarkKind, PositionMark, UsbDuplicateCleanup, UsbLibraryFormat,
    UsbPlaylistComparison, UsbPlaylistLink, UsbPlaylistReview, UsbPlaylists, browse_usb_playlists,
    catalog_playlists, import_usb_device, import_usb_playlist, import_usb_playlist_with_audio,
    inspect_usb_device, inspect_usb_device_format, preview_reconciled_usb_adoption,
    preview_usb_duplicate_cleanup, preview_usb_folder, preview_usb_playlist,
    preview_usb_reconciliation,
};

use super::{PreviewDeck, analysis::AnalysisScope, usb::AdoptionReview};
use crate::desktop::{LINE, MUTED, SELECTED, clock, header_button};

#[derive(Clone)]
enum UsbSelection {
    Playlist(usize),
    Folder(UsbLibraryFormat, Vec<String>),
    Reconcile(UsbLibraryFormat),
    Cleanup,
}

struct Line {
    text: String,
    section: bool,
    choice: Option<UsbSelection>,
}

impl Line {
    fn section(text: String) -> Self {
        Self {
            text,
            section: true,
            choice: None,
        }
    }
    fn text(text: String) -> Self {
        Self {
            text,
            section: false,
            choice: None,
        }
    }
}

pub(in crate::desktop) struct DeviceView {
    review: DeviceMode,
    lines: Vec<Line>,
    replacements: bool,
    can_import: bool,
    conflicts: usize,
}

enum DeviceMode {
    History(Arc<DeviceReview>),
    Browse(Arc<UsbPlaylists>),
    Playlist(Arc<UsbPlaylists>, Arc<UsbPlaylistReview>),
    Cleanup(Arc<UsbPlaylists>, Box<UsbDuplicateCleanup>),
}

impl DeviceMode {
    fn heading(&self) -> String {
        match self {
            Self::History(review) => format!(
                "{} review · {}",
                review.format.label(),
                device_name(&review.root),
            ),
            Self::Browse(browse) => format!("Import USB playlists · {}", device_name(&browse.root)),
            Self::Playlist(_, review) => review.path.join(" / "),
            Self::Cleanup(_, review) => format!(
                "Review duplicate playlists · {}",
                device_name(review.root())
            ),
        }
    }

    fn summary(&self) -> String {
        match self {
            Self::History(review) => format!(
                "{} USB tracks without a catalog match · {} analysis issues",
                review.unmatched_tracks, review.missing_analysis
            ),
            Self::Browse(_) => "Choose a playlist or folder to review".into(),
            Self::Cleanup(_, review) => format!(
                "{} paths with equivalent copies · Audio, history and preparation retained",
                review.groups().len()
            ),
            Self::Playlist(_, review) => {
                let (copies, bytes) = review.audio_to_copy();
                let transfer = if copies == 0 {
                    String::new()
                } else {
                    format!(
                        " · {copies} files to copy · {:.1} MiB",
                        bytes as f64 / 1_048_576.0
                    )
                };
                let folders = if review.is_folder {
                    format!(" · {} playlists", review.playlist_count())
                } else {
                    String::new()
                };
                let duplicates = if review.duplicate_playlists > 0 {
                    format!(" · {} identical skipped", review.duplicate_playlists)
                } else {
                    String::new()
                };
                let source = if review.is_reconciliation() {
                    format!("Both libraries · {} preferred", review.format.label())
                } else {
                    review.format.label().into()
                };
                format!(
                    "{}{folders}{duplicates} · {} entries{transfer} · {} analysis issues",
                    source,
                    review.entries().len(),
                    review.analysis_issues,
                )
            }
        }
    }
}

fn device_name(path: &std::path::Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

impl DeviceView {
    fn new(review: DeviceReview) -> Self {
        let mut lines = Vec::new();
        for history in &review.histories {
            lines.push(Line::section(format!(
                "{} · {} plays · {} matched",
                history.name,
                history.plays.len(),
                history.plays.iter().filter(|play| play.matched).count()
            )));
            lines.extend(history.plays.iter().enumerate().map(|(i, play)| {
                Line::text(format!(
                    "{}. {}{}",
                    i + 1,
                    play.title,
                    if play.matched {
                        ""
                    } else {
                        " · No catalog match"
                    }
                ))
            }));
        }
        if review.histories.is_empty() {
            lines.push(Line::section("No play histories on this USB".into()));
        }
        let (additions, conflicts) = append_cue_lines(&mut lines, &review.cues);
        for (title, marks) in &review.unmatched_cues {
            lines.push(Line::section(format!("{title} · No catalog match")));
            lines.extend(marks.iter().map(|mark| Line::text(mark_label(mark))));
        }
        let can_import = additions + conflicts > 0
            || review
                .histories
                .iter()
                .any(|history| history.plays.iter().any(|play| play.matched));
        Self {
            review: DeviceMode::History(Arc::new(review)),
            lines,
            replacements: false,
            can_import,
            conflicts,
        }
    }
    fn browse(browse: Arc<UsbPlaylists>) -> Self {
        let mut lines = Vec::new();
        if browse.has_both_formats() {
            lines.push(Line::section("Reconcile both libraries".into()));
            for format in [
                UsbLibraryFormat::DeviceLibrary,
                UsbLibraryFormat::OneLibrary,
            ] {
                let mut line = Line::text(format!("Reconcile · prefer {}", format.label()));
                line.choice = Some(UsbSelection::Reconcile(format));
                lines.push(line);
            }
            if browse
                .playlists()
                .iter()
                .any(|item| item.comparison == UsbPlaylistComparison::DuplicatePath)
            {
                let mut line = Line::text("Review duplicate cleanup…".into());
                line.choice = Some(UsbSelection::Cleanup);
                lines.push(line);
            }
        }
        let mut previous_format = None;
        let mut folders = HashSet::new();
        for (index, playlist) in browse.playlists().iter().enumerate() {
            if previous_format != Some(playlist.format) {
                lines.push(Line::section(playlist.format.label().into()));
                previous_format = Some(playlist.format);
                folders.clear();
            }
            for depth in 1..playlist.path.len() {
                let folder = &playlist.path[..depth];
                if folders.insert(folder.to_vec()) {
                    let mut line = Line::text(format!("Import folder · {}", folder.join(" / ")));
                    line.choice = Some(UsbSelection::Folder(playlist.format, folder.to_vec()));
                    lines.push(line);
                }
            }
            let title = playlist.path.join(" / ");
            let name = if title.trim().is_empty() {
                "Untitled playlist"
            } else {
                &title
            };
            let duplicate = index
                .checked_sub(1)
                .into_iter()
                .chain([index + 1])
                .any(|adjacent| {
                    browse.playlists().get(adjacent).is_some_and(|other| {
                        other.path == playlist.path && other.format == playlist.format
                    })
                });
            let name = if duplicate {
                format!("{name} · Playlist #{}", playlist.id)
            } else {
                name.to_owned()
            };
            let status = match playlist.comparison {
                UsbPlaylistComparison::Different => " · Different entries or order",
                UsbPlaylistComparison::OnlyHere => " · Only in this format",
                UsbPlaylistComparison::DuplicatePath => " · Duplicate playlist path",
                UsbPlaylistComparison::Unverifiable => " · Comparison unavailable",
                UsbPlaylistComparison::Same | UsbPlaylistComparison::SingleFormat => "",
            };
            let mut line = Line::text(format!("{name}{status}"));
            line.choice = Some(UsbSelection::Playlist(index));
            lines.push(line);
        }
        if lines.is_empty() {
            lines.push(Line::section("No playlists on this USB".into()));
        }
        Self {
            review: DeviceMode::Browse(browse),
            lines,
            replacements: false,
            can_import: false,
            conflicts: 0,
        }
    }

    fn playlist(browse: Arc<UsbPlaylists>, review: UsbPlaylistReview) -> Self {
        let can_import = review.can_import_with_audio();
        let mut lines = Vec::new();
        if review.is_reconciliation() {
            lines.push(Line::text(
                "Identical playlists are combined. Different versions keep both track orders under separate names.".into(),
            ));
            lines.push(Line::text(
                "Import these playlists to open a separate USB backup and publication preview."
                    .into(),
            ));
        }
        if !can_import {
            lines.push(Line::section("Link every entry before importing".into()));
            if review
                .entries()
                .iter()
                .any(|entry| entry.link == UsbPlaylistLink::AmbiguousCatalogMatch)
            {
                lines.push(Line::text(
                    "Resolve duplicate catalog matches, then review the playlist again.".into(),
                ));
            }
        }
        for (path, entries) in review.playlists() {
            let heading = if review.is_folder {
                path.join(" / ")
            } else {
                "Playlist entries".into()
            };
            lines.push(Line::section(heading));
            for (index, entry) in entries.iter().enumerate() {
                let status = match entry.link {
                    UsbPlaylistLink::Matched => "",
                    UsbPlaylistLink::NoCatalogMatch => " · Copy from USB",
                    UsbPlaylistLink::AmbiguousCatalogMatch => " · Multiple exact catalog matches",
                    UsbPlaylistLink::MissingAudio => " · USB audio unavailable",
                    UsbPlaylistLink::MissingDeviceTrack => " · USB track unavailable",
                    UsbPlaylistLink::UnsupportedAudio => " · Unsupported audio",
                    UsbPlaylistLink::ConflictingUsbAudio => {
                        " · Identical USB audio has conflicting preparation or metadata"
                    }
                };
                lines.push(Line::text(format!(
                    "{}. {}{status}",
                    index + 1,
                    entry.title
                )));
                if entry.link != UsbPlaylistLink::Matched
                    && let Some(path) = &entry.path
                {
                    lines.push(Line::text(path.display().to_string()));
                }
            }
        }
        if !review.cues.is_empty() || review.new_audio_marks().next().is_some() {
            lines.push(Line::section("Cues and loops".into()));
        }
        let (_, conflicts) = append_cue_lines(&mut lines, &review.cues);
        for (title, marks) in review.new_audio_marks() {
            lines.push(Line::section(title.to_owned()));
            lines.extend(
                marks
                    .iter()
                    .map(|mark| Line::text(format!("Add · {}", mark_label(mark)))),
            );
        }
        Self {
            review: DeviceMode::Playlist(browse, Arc::new(review)),
            lines,
            replacements: false,
            can_import,
            conflicts,
        }
    }

    fn cleanup(browse: Arc<UsbPlaylists>, review: UsbDuplicateCleanup) -> Self {
        let mut lines = Vec::new();
        for group in review.groups() {
            lines.push(Line::section(group.path.join(" / ")));
            for copy in &group.formats {
                lines.push(Line::text(format!(
                    "{} · Keep #{} · {} entries",
                    copy.format.label(),
                    copy.keep,
                    copy.entries
                )));
                lines.extend(copy.remove.iter().map(|id| {
                    Line::text(format!(
                        "{} · Remove duplicate #{}",
                        copy.format.label(),
                        id
                    ))
                }));
            }
        }
        if !review.unresolved().is_empty() {
            lines.push(Line::section("Other duplicate paths to reconcile".into()));
            lines.extend(
                review
                    .unresolved()
                    .iter()
                    .map(|path| Line::text(path.join(" / "))),
            );
        }
        if lines.is_empty() {
            lines.push(Line::text("No duplicate copies found".into()));
        }
        Self {
            review: DeviceMode::Cleanup(browse, Box::new(review)),
            lines,
            replacements: false,
            can_import: false,
            conflicts: 0,
        }
    }
}

fn append_cue_lines(lines: &mut Vec<Line>, cues: &[DeviceCueReview]) -> (usize, usize) {
    let mut additions = 0;
    let mut conflicts = 0;
    for cue_track in cues {
        additions += cue_track.additions.len();
        conflicts += cue_track.conflicts.len();
        lines.push(Line::section(cue_track.title.clone()));
        lines.extend(
            cue_track
                .additions
                .iter()
                .map(|mark| Line::text(format!("Add · {}", mark_label(mark)))),
        );
        for mark in &cue_track.conflicts {
            lines.push(Line::text(format!(
                "Slot conflict · USB {}",
                mark_label(mark)
            )));
            if let Some(current) = mark.slot.and_then(|slot| cue_track.existing_mark(slot)) {
                lines.push(Line::text(format!("Catalog {}", mark_label(current))));
            }
        }
    }
    (additions, conflicts)
}

fn mark_label(mark: &PositionMark) -> String {
    let info = if let Some(slot) = mark.slot {
        format!("Hot cue {}", (b'A' + slot as u8) as char)
    } else if mark.kind == MarkKind::Loop {
        "Saved loop".into()
    } else {
        "Memory cue".into()
    };
    let position = |us| {
        clock(
            std::time::Duration::from_micros(u64::try_from(us).unwrap_or_default()),
            true,
        )
    };
    let start = position(mark.start_us);
    let range = mark
        .end_us
        .map_or(start.clone(), |end| format!("{start}–{}", position(end)));
    if mark.name.is_empty() {
        format!("{info} · {range}")
    } else {
        format!("{info} · {mark} · {range}", mark = mark.name)
    }
}

impl PreviewDeck {
    pub(super) fn choose_inspect_device(&mut self, cx: &mut Context<Self>) {
        self.choose_usb_review(false, None, cx);
    }

    pub(super) fn choose_import_usb_playlist(&mut self, cx: &mut Context<Self>) {
        self.choose_usb_review(true, None, cx);
    }

    pub(super) fn review_usb_from_workspace(&mut self, browse: bool, cx: &mut Context<Self>) {
        self.choose_usb_review(browse, self.library.devices.selected.clone(), cx);
    }

    fn choose_usb_review(
        &mut self,
        browse_playlists: bool,
        selected: Option<super::volumes::DriveId>,
        cx: &mut Context<Self>,
    ) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.sync_plan = None;
        let catalog = self.library.path.clone();
        let chooser = selected.is_none().then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("Choose the USB root to inspect".into()),
            })
        });
        cx.spawn(async move |view, cx| {
            let result = async {
                let Some(path) = super::usb::resolve_drive(selected.as_ref(), chooser).await?
                else {
                    return Ok(None);
                };
                let _ = view.update(cx, |deck, cx| {
                    deck.library.message = Some(
                        if browse_playlists {
                            "Reading USB playlists…"
                        } else {
                            "Reading USB history and cues…"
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
                        let review = if browse_playlists {
                            browse_usb_playlists(&path)
                                .map(|browse| DeviceView::browse(Arc::new(browse)))
                        } else {
                            inspect_usb_device(&path, &catalog).map(DeviceView::new)
                        };
                        review.map(Some).map_err(|error| error.to_string())
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(Some(review)) => {
                        deck.library.message = None;
                        deck.library.missing = None;
                        deck.library.device_review = Some(review);
                    }
                    Ok(None) => {}
                    Err(error) => deck.library.message = Some(format!("USB read failed. {error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn review_usb_history_format(&mut self, format: UsbLibraryFormat, cx: &mut Context<Self>) {
        let Some(DeviceView {
            review: DeviceMode::History(review),
            ..
        }) = self
            .library
            .device_review
            .as_ref()
            .filter(|_| !self.library.busy)
        else {
            return;
        };
        let root = review.root.clone();
        let catalog = self.library.path.clone();
        self.library.busy = true;
        self.library.message = Some(format!("Reading {} history and cues…", format.label()));
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { inspect_usb_device_format(&root, &catalog, format) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(review) => {
                        deck.library.message = None;
                        deck.library.device_review = Some(DeviceView::new(review));
                    }
                    Err(error) => deck.library.message = Some(format!("USB read failed: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn review_usb_selection(&mut self, selection: UsbSelection, cx: &mut Context<Self>) {
        let Some(DeviceView {
            review: DeviceMode::Browse(browse),
            ..
        }) = self
            .library
            .device_review
            .as_ref()
            .filter(|_| !self.library.busy)
        else {
            return;
        };
        let browse = browse.clone();
        let catalog = self.library.path.clone();
        self.library.busy = true;
        self.library.message = Some(
            if matches!(selection, UsbSelection::Cleanup) {
                "Checking managed playlist copies…"
            } else {
                "Matching playlist audio and reviewing cues…"
            }
            .into(),
        );
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let reviewed = match selection {
                        UsbSelection::Playlist(index) => {
                            preview_usb_playlist(&browse, index, &catalog)
                        }
                        UsbSelection::Folder(format, path) => {
                            preview_usb_folder(&browse, format, &path, &catalog)
                        }
                        UsbSelection::Reconcile(format) => {
                            preview_usb_reconciliation(&browse, format, &catalog)
                        }
                        UsbSelection::Cleanup => {
                            let review = preview_usb_duplicate_cleanup(&browse.root)?;
                            return Ok(DeviceView::cleanup(browse, review));
                        }
                    }?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(DeviceView::playlist(
                        browse, reviewed,
                    ))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(reviewed) => {
                        deck.library.message = None;
                        deck.library.device_review = Some(reviewed);
                    }
                    Err(error) => {
                        deck.library.message = Some(format!("USB playlist review failed: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_usb_duplicate_cleanup(&mut self, cx: &mut Context<Self>) {
        if self.library.busy
            || !matches!(&self.library.device_review, Some(DeviceView {
            review: DeviceMode::Cleanup(_, review), ..
        }) if !review.groups().is_empty())
        {
            return;
        }
        let Some(DeviceView {
            review: DeviceMode::Cleanup(browse, review),
            ..
        }) = self.library.device_review.take()
        else {
            return;
        };
        self.library.busy = true;
        self.library.message = Some("Publishing duplicate playlist cleanup…".into());
        cx.spawn(async move |view, cx| {
            let root = browse.root.clone();
            let (result, refreshed) = cx
                .background_executor()
                .spawn(async move {
                    let result = review.apply();
                    let refreshed = browse_usb_playlists(&root)
                        .ok()
                        .map(|browse| DeviceView::browse(Arc::new(browse)));
                    (result, refreshed)
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.device_review = refreshed;
                deck.library.message = Some(match result {
                    Ok(removed) => format!("Removed {removed} duplicate USB playlist copies"),
                    Err(error) => {
                        format!("USB duplicate cleanup failed. Review the USB again. {error}")
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn import_reviewed_device(&mut self, cx: &mut Context<Self>) {
        let Some(device) = self
            .library
            .device_review
            .as_ref()
            .filter(|device| device.can_import && !self.library.busy)
        else {
            return;
        };
        let review = match &device.review {
            DeviceMode::History(review) => DeviceMode::History(review.clone()),
            DeviceMode::Playlist(browse, review) => {
                DeviceMode::Playlist(browse.clone(), review.clone())
            }
            DeviceMode::Browse(_) | DeviceMode::Cleanup(..) => return,
        };
        let playlist = matches!(review, DeviceMode::Playlist(..));
        let chooser = match &review {
            DeviceMode::Playlist(_, review) if review.audio_to_copy().0 > 0 => {
                Some(cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Copy USB audio into this folder".into()),
                }))
            }
            _ => None,
        };

        self.library.busy = true;
        self.library.message = Some(
            if playlist {
                "Importing USB playlist…"
            } else {
                "Importing USB history and cues…"
            }
            .into(),
        );
        let replacements = device.replacements;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = async {
                let folder = if let Some(chooser) = chooser {
                    let choice = chooser
                        .await
                        .map_err(|error| error.to_string())?
                        .map_err(|error| error.to_string())?;
                    let Some(folder) = choice.and_then(|paths| paths.into_iter().next()) else {
                        return Ok(None);
                    };
                    Some(folder)
                } else {
                    None
                };
                cx.background_executor()
                    .spawn(async move {
                        let report = match &review {
                            DeviceMode::History(review) => import_usb_device(review, replacements),
                            DeviceMode::Playlist(_, review) => match folder.as_deref() {
                                Some(folder) => {
                                    import_usb_playlist_with_audio(review, replacements, folder)
                                }
                                None => import_usb_playlist(review, replacements),
                            },
                            DeviceMode::Browse(_) | DeviceMode::Cleanup(..) => {
                                return Err("Choose a USB playlist".into());
                            }
                        }?;
                        let adoption = match &review {
                            DeviceMode::Playlist(_, review) if review.is_reconciliation() => {
                                Some(preview_reconciled_usb_adoption(review, &report))
                            }
                            _ => None,
                        };
                        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(Some((
                            report,
                            catalog_playlists(&catalog)?,
                            adoption,
                        )))
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(Some((report, playlists, adoption))) => {
                        deck.library.playlists = playlists;
                        for (id, prep) in report.updated_tracks {
                            deck.show_saved_preparation(id, prep, cx);
                        }
                        deck.library.device_review = None;
                        if let Some(&id) = report.playlist_ids.first() {
                            deck.open_playlist(id, cx);
                        }
                        if playlist {
                            deck.analyze_imported(
                                AnalysisScope::playlists(report.playlist_ids.iter().copied()),
                                cx,
                            );
                        }
                        let entries = if playlist {
                            format!(
                                "{} entries imported across {} playlists",
                                report.plays,
                                report.playlist_ids.len(),
                            )
                        } else {
                            format!(
                                "{} plays imported · {} unmatched",
                                report.plays, report.unmatched_plays
                            )
                        };
                        deck.library.message = Some(format!(
                            "{entries} · {} marks added · {} replaced · {} skipped",
                            report.added_marks, report.replaced_marks, report.skipped_conflicts
                        ));
                        match adoption {
                            Some(Ok(preview)) => {
                                deck.library.usb_adoption =
                                    Some(AdoptionReview::Inspected(preview));
                            }
                            Some(Err(error)) => {
                                deck.library.usb_adoption = None;
                                deck.library.message = Some(format!(
                                    "{entries} · USB publication preview failed: {error}"
                                ));
                            }
                            None => {}
                        }
                    }
                    Ok(None) => deck.library.message = None,
                    Err(error) => {
                        deck.library.message = Some(format!("USB import failed: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn device_review_panel(
        &self,
        device: &DeviceView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let playlist = matches!(device.review, DeviceMode::Playlist(..));
        let cleanup = matches!(device.review, DeviceMode::Cleanup(..));
        let can_clean =
            matches!(&device.review, DeviceMode::Cleanup(_, review) if !review.groups().is_empty());
        let folder = matches!(&device.review, DeviceMode::Playlist(_, review) if review.is_folder);
        let reconcile =
            matches!(&device.review, DeviceMode::Playlist(_, review) if review.is_reconciliation());
        let alternate_format = match &device.review {
            DeviceMode::History(review) => review.alternate_format,
            _ => None,
        };
        let needs_audio = matches!(&device.review, DeviceMode::Playlist(_, review) if review.audio_to_copy().0 > 0);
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
                    .gap_1()
                    .px_3()
                    .h(px(43.0))
                    .flex_none()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_sm().child(device.review.heading()))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(device.review.summary()),
                            ),
                    )
                    .when_some(alternate_format, |row, format| {
                        row.child(
                            header_button("choose-usb-history-format", format.label())
                                .text_xs()
                                .px_2()
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.review_usb_history_format(format, cx);
                                })),
                        )
                    })
                    .when(device.can_import && device.conflicts != 0, |row| {
                        row.child(
                            header_button("usb-replace-cues", "Replace slot conflicts")
                                .text_xs()
                                .px_2()
                                .when(device.replacements, |button| button.bg(rgb(SELECTED)))
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    if !deck.library.busy
                                        && let Some(device) = &mut deck.library.device_review
                                    {
                                        device.replacements = !device.replacements;
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(device.can_import, |row| {
                        row.child(
                            header_button(
                                "import-usb-matches",
                                if needs_audio {
                                    "Copy audio and import…"
                                } else if reconcile {
                                    "Import and preview sync"
                                } else if folder {
                                    "Import folder"
                                } else if playlist {
                                    "Import playlist"
                                } else {
                                    "Import matches"
                                },
                            )
                            .text_xs()
                            .px_2()
                            .on_click(
                                cx.listener(|deck, _, _, cx| deck.import_reviewed_device(cx)),
                            ),
                        )
                    })
                    .when(can_clean, |row| {
                        row.child(
                            header_button("apply-usb-duplicate-cleanup", "Remove reviewed copies")
                                .text_xs()
                                .px_2()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    deck.apply_usb_duplicate_cleanup(cx)
                                })),
                        )
                    })
                    .when(playlist || cleanup, |row| {
                        row.child(
                            header_button("back-to-usb-playlists", "Back")
                                .text_xs()
                                .px_2()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    if !deck.library.busy
                                        && let Some(DeviceView {
                                            review:
                                                DeviceMode::Playlist(browse, _)
                                                | DeviceMode::Cleanup(browse, _),
                                            ..
                                        }) = &deck.library.device_review
                                    {
                                        deck.library.device_review =
                                            Some(DeviceView::browse(browse.clone()));
                                        deck.library.message = None;
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        header_button("close-usb-review", "Close")
                            .text_xs()
                            .px_2()
                            .on_click(cx.listener(|deck, _, _, cx| {
                                if !deck.library.busy {
                                    deck.library.device_review = None;
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                uniform_list(
                    "device-review-lines",
                    device.lines.len(),
                    cx.processor(|deck, range: std::ops::Range<usize>, _, cx| {
                        let Some(device) = &deck.library.device_review else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|index| device.lines.get(index).map(|line| (index, line)))
                            .map(|(index, line)| {
                                div()
                                    .id(("usb-review-row", index))
                                    .h_7()
                                    .flex()
                                    .items_center()
                                    .px_3()
                                    .border_b_1()
                                    .border_color(rgb(LINE))
                                    .text_sm()
                                    .when(!line.section, |row| row.pl_6().text_color(rgb(MUTED)))
                                    .child(div().min_w_0().truncate().child(line.text.clone()))
                                    .when_some(line.choice.clone(), |row, choice| {
                                        row.cursor_pointer()
                                            .hover(|row| row.bg(rgb(SELECTED)))
                                            .on_click(cx.listener(move |deck, _, _, cx| {
                                                deck.review_usb_selection(choice.clone(), cx)
                                            }))
                                    })
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
    }
}
