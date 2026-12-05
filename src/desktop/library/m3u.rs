use std::path::Path;

use gpui::{Context, PathPromptOptions, div, prelude::*, rgb};

use crate::{M3uIssueKind, export_m3u_playlist, import_m3u_playlist, import_pls_playlist};

use super::{LINE, MUTED, PreviewDeck, analysis::AnalysisScope, local::Change, prepare_catalog};

impl PreviewDeck {
    pub(super) fn choose_import_playlist_file(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.busy = true;
        self.library.message = None;
        self.library.m3u_issues.clear();
        let catalog = self.library.path.clone();
        let folder = self.library.organizer.selected_folder.clone();
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an M3U, M3U8, or PLS playlist".into()),
        });
        cx.spawn(async move |view, cx| {
            let result: crate::catalog::Result<_> = match chooser.await {
                Ok(Ok(Some(mut paths))) => match paths.pop() {
                    Some(source) => cx
                        .background_executor()
                        .spawn(async move {
                            prepare_catalog(&catalog)?;
                            if source
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("pls"))
                            {
                                import_pls_playlist(&source, &catalog, &folder)
                            } else {
                                import_m3u_playlist(&source, &catalog, &folder)
                            }
                        })
                        .await
                        .map(Some),
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string().into()),
                Err(error) => Err(error.to_string().into()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(Some(report)) => {
                        let skipped = report.issues.len();
                        deck.library.m3u_issues = report.issues;
                        if let Some(id) = report.playlist_id {
                            let mut change = Change::open(id);
                            change.import_analysis = Some(AnalysisScope::playlists([id]));
                            let mut message =
                                format!("Imported {} playlist entries", report.entries);
                            if skipped != 0 {
                                message.push_str(&format!(" · {skipped} skipped"));
                            }
                            change.message = Some(message);
                            deck.change_playlist(cx, move |_| Ok(change));
                        } else {
                            deck.library.message =
                                Some("The playlist has no playable local entries".into());
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        deck.library.message =
                            Some(format!("Could not import playlist file: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn choose_export_m3u(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let Some(playlist) = self.library.active_playlist() else {
            return;
        };
        let id = playlist.id;
        let name = playlist.path.last().map_or("Collection", String::as_str);
        let name = name
            .chars()
            .map(|ch| match ch {
                '/' | '\\' | ':' => '-',
                _ => ch,
            })
            .collect::<String>();
        let suggested = format!("{name}.m3u8");
        let catalog = self.library.path.clone();
        let folder = catalog
            .parent()
            .filter(|path| path.is_dir())
            .unwrap_or_else(|| Path::new("."));
        let chooser = cx.prompt_for_new_path(folder, Some(&suggested));
        self.library.busy = true;
        self.library.message = None;
        self.library.m3u_issues.clear();
        self.library.exported = None;
        cx.spawn(async move |view, cx| {
            let result: crate::catalog::Result<_> = match chooser.await {
                Ok(Ok(Some(mut destination))) => {
                    if destination.extension().is_none() {
                        destination.set_extension("m3u8");
                    }
                    cx.background_executor()
                        .spawn(async move {
                            let report = export_m3u_playlist(&catalog, id, &destination)?;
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
                        deck.library.m3u_issues = report.issues;
                        if report.written {
                            deck.library.exported = Some(destination);
                            deck.library.message =
                                Some(format!("Exported {} playlist entries", report.entries));
                        } else {
                            deck.library.message = Some(
                                "Resolve the listed media issues to export this playlist".into(),
                            );
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        deck.library.message =
                            Some(format!("Could not export playlist file: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn m3u_issue_rows(&self) -> impl Iterator<Item = gpui::Div> + '_ {
        self.library.m3u_issues.iter().map(|issue| {
            let reason = match issue.kind {
                M3uIssueKind::Missing => "File missing",
                M3uIssueKind::Unsupported => "Unsupported media",
                M3uIssueKind::NonLocal => "Nonlocal media",
                M3uIssueKind::Unreadable => "File unreadable",
            };
            div()
                .py_1()
                .px_2()
                .text_xs()
                .border_b_1()
                .border_color(rgb(LINE))
                .child(format!("{} · {reason}", issue.entry))
                .child(
                    div()
                        .id(("m3u-issue-path", issue.entry))
                        .overflow_x_scroll()
                        .text_color(rgb(MUTED))
                        .child(issue.location.clone()),
                )
        })
    }
}
