use std::sync::Arc;

use gpui::{Context, PathPromptOptions, div, prelude::*, px, rgb, uniform_list};

use crate::{
    DeviceReview, MarkKind, PositionMark, catalog_playlists, import_usb_device, inspect_usb_device,
};

use super::PreviewDeck;
use crate::desktop::{LINE, MUTED, SELECTED, clock, header_button};

struct Line {
    text: String,
    section: bool,
}

impl Line {
    fn section(text: String) -> Self {
        Self {
            text,
            section: true,
        }
    }
    fn text(text: String) -> Self {
        Self {
            text,
            section: false,
        }
    }
}

pub(in crate::desktop) struct DeviceView {
    review: Arc<DeviceReview>,
    lines: Vec<Line>,
    replacements: bool,
    can_import: bool,
    conflicts: usize,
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
        let mut conflicts = 0;
        let mut additions = 0;
        for cue_track in &review.cues {
            conflicts += cue_track.conflicts.len();
            additions += cue_track.additions.len();
            lines.push(Line::section(cue_track.title.clone()));
            lines.extend(
                cue_track
                    .additions
                    .iter()
                    .map(|mark| Line::text(format!("Add · {}", mark_label(mark)))),
            );
            lines.extend(
                cue_track
                    .conflicts
                    .iter()
                    .map(|mark| Line::text(format!("Slot conflict · {}", mark_label(mark)))),
            );
        }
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
            review: Arc::new(review),
            lines,
            replacements: false,
            can_import,
            conflicts,
        }
    }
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
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        let catalog = self.library.path.clone();
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the USB root to inspect".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => {
                        let _ = view.update(cx, |deck, cx| {
                            deck.library.message =
                                Some("Reading Device Library history and cues…".into());
                            cx.notify();
                        });
                        cx.background_executor()
                            .spawn(async move { inspect_usb_device(&path, &catalog).map(Some) })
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
                    Ok(Some(review)) => {
                        deck.library.message = None;
                        deck.library.missing = None;
                        deck.library.device_review = Some(DeviceView::new(review));
                    }
                    Ok(None) => {}
                    Err(error) => deck.library.message = Some(format!("USB read failed: {error}")),
                }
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
        self.library.busy = true;
        self.library.message = Some("Importing USB history and cues…".into());
        let review = device.review.clone();
        let replacements = device.replacements;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx.background_executor().spawn(async move {
                let report = import_usb_device(&review, replacements)?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((report, catalog_playlists(&catalog)?))
            }).await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok((report, playlists)) => {
                        deck.library.playlists = playlists;
                        for (id, prep) in report.updated_tracks { deck.show_saved_preparation(id, prep); }
                        deck.library.device_review = None;
                        if let Some(&id) = report.playlist_ids.first() { deck.open_playlist(id, cx); }
                        deck.library.message = Some(format!("{} plays imported · {} unmatched · {} marks added · {} replaced · {} skipped",
                            report.plays, report.unmatched_plays, report.added_marks, report.replaced_marks, report.skipped_conflicts));
                    }
                    Err(error) => deck.library.message = Some(format!("USB import failed: {error}")),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(in crate::desktop) fn device_review_panel(
        &self,
        device: &DeviceView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let review = &device.review;
        let label = review
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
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
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .child(format!("USB review · {label}")),
                            )
                            .child(div().truncate().text_xs().text_color(rgb(MUTED)).child(
                                format!(
                                    "{} USB tracks without a catalog match · {} analysis issues",
                                    review.unmatched_tracks, review.missing_analysis
                                ),
                            )),
                    )
                    .when(device.conflicts != 0, |row| {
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
                            header_button("import-usb-matches", "Import matches")
                                .text_xs()
                                .px_2()
                                .on_click(
                                    cx.listener(|deck, _, _, cx| deck.import_reviewed_device(cx)),
                                ),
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
                    cx.processor(|deck, range: std::ops::Range<usize>, _, _| {
                        let Some(device) = &deck.library.device_review else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|index| device.lines.get(index))
                            .map(|line| {
                                div()
                                    .h_7()
                                    .flex()
                                    .items_center()
                                    .px_3()
                                    .border_b_1()
                                    .border_color(rgb(LINE))
                                    .text_sm()
                                    .when(!line.section, |row| row.pl_6().text_color(rgb(MUTED)))
                                    .child(div().min_w_0().truncate().child(line.text.clone()))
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
