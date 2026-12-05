use std::{
    cmp::Reverse,
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use gpui::{Context, IntoElement, PathPromptOptions, Task, div, prelude::*, px, rgb};

use super::{Result, SETLIST_FILE, SavedSet, catalog_location, open_setlist, read_setlist};
use crate::desktop::{LINE, MUTED, PreviewDeck, SELECTED, WARNING, WELL, clock, header_button};

struct RecordingSummary {
    folder: PathBuf,
    duration_ms: u64,
    plays: usize,
    modified: Option<SystemTime>,
}

#[derive(Default)]
struct ScanResult {
    recordings: Vec<RecordingSummary>,
    unavailable: usize,
    index_error: Option<String>,
}

#[derive(Default)]
pub(super) struct RecordingBrowser {
    pub(super) open: bool,
    scan: Option<Task<()>>,
    generation: usize,
    results: ScanResult,
    session_folders: BTreeSet<PathBuf>,
    folder_error: Option<String>,
    scan_error: Option<String>,
}

fn known_folders(catalog: &Path) -> Result<BTreeSet<PathBuf>> {
    match fs::read(catalog.with_added_extension("recordings.json")) {
        Ok(content) => Ok(serde_json::from_slice(&content)?),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error.into()),
    }
}

fn remember_folder(catalog: &Path, folder: &Path) -> Result<()> {
    let mut folders = known_folders(catalog)?;
    if !folders.insert(folder.canonicalize()?) {
        return Ok(());
    }
    let path = catalog.with_added_extension("recordings.json");
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(staged.as_file_mut(), &folders)?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}

fn summarize(folder: PathBuf, catalog: &Path) -> Option<RecordingSummary> {
    let setlist_path = folder.join(SETLIST_FILE);
    let metadata = fs::symlink_metadata(&setlist_path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let wav_path = folder.join("Mix.wav");
    if !fs::symlink_metadata(&wav_path).ok()?.is_file() {
        return None;
    }
    let wav = hound::WavReader::open(wav_path).ok()?;
    if wav.duration() == 0 {
        return None;
    }
    let saved = read_setlist(&setlist_path, catalog).ok()?;
    Some(RecordingSummary {
        folder,
        duration_ms: saved.setlist.duration_ms,
        plays: saved.setlist.tracks.len(),
        modified: metadata.modified().ok(),
    })
}

fn scan_recordings(
    catalog: &Path,
    session_folders: impl IntoIterator<Item = PathBuf>,
) -> Result<ScanResult> {
    let (mut folders, index_error) = match known_folders(catalog) {
        Ok(folders) => (folders, None),
        Err(error) => (
            BTreeSet::new(),
            Some(format!("Could not read saved recording folders: {error}")),
        ),
    };
    folders.extend(session_folders);
    let catalog = catalog_location(catalog)?;
    let mut candidates = BTreeSet::new();
    let mut unavailable = 0;
    for folder in folders {
        let Ok(folder) = folder.canonicalize() else {
            unavailable += 1;
            continue;
        };
        let Ok(entries) = fs::read_dir(&folder) else {
            unavailable += 1;
            continue;
        };
        candidates.insert(folder);
        candidates.extend(
            entries
                .flatten()
                .filter_map(|entry| entry.file_type().ok()?.is_dir().then(|| entry.path())),
        );
    }
    let mut recordings = candidates
        .into_iter()
        .filter_map(|folder| summarize(folder, &catalog))
        .collect::<Vec<_>>();
    recordings.sort_by_key(|recording| Reverse(recording.modified));
    Ok(ScanResult {
        recordings,
        unavailable,
        index_error,
    })
}

impl PreviewDeck {
    pub(super) fn remember_recording_folder(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let browser = &mut self.recording.browser;
        browser.session_folders.insert(folder.to_owned());
        browser.folder_error = remember_folder(&self.library.path, folder)
            .err()
            .map(|error| format!("Could not remember recording folder: {error}"));
        if browser.open {
            self.refresh_recording_browser(cx);
        }
    }

    fn refresh_recording_browser(&mut self, cx: &mut Context<Self>) {
        let browser = &mut self.recording.browser;
        browser.generation = browser.generation.wrapping_add(1);
        let generation = browser.generation;
        let catalog = self.library.path.clone();
        let folders = browser.session_folders.clone();
        browser.scan = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { scan_recordings(&catalog, folders) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let browser = &mut deck.recording.browser;
                if browser.generation != generation {
                    return;
                }
                browser.scan = None;
                match result {
                    Ok(results) => {
                        browser.results = results;
                        browser.scan_error = None;
                    }
                    Err(error) => {
                        browser.scan_error = Some(format!("Could not browse recordings: {error}"));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn choose_recordings_folder(&mut self, cx: &mut Context<Self>) {
        if self.recording.pending {
            return;
        }
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a recording or a folder of set recordings".into()),
        });
        self.recording.pending = true;
        cx.spawn(async move |view, cx| {
            let selection = match chooser.await {
                Ok(Ok(paths)) => Ok(paths.and_then(|paths| paths.into_iter().next())),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.recording.pending = false;
                match selection {
                    Ok(Some(folder)) => deck.remember_recording_folder(&folder, cx),
                    Ok(None) => {}
                    Err(error) => {
                        deck.recording.browser.folder_error =
                            Some(format!("Could not choose recording folder: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn browse_open_setlist(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.recording.in_use() {
            return;
        }
        self.recording.pending = true;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { open_setlist(&folder.join(SETLIST_FILE), &catalog) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.recording.pending = false;
                match result {
                    Ok(saved) => deck.show_saved_recording(saved),
                    Err(error) => {
                        deck.recording.message = Some(format!("Could not open setlist: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn show_saved_recording(&mut self, saved: SavedSet) {
        self.recording.saved = Some(saved);
        self.recording.message = Some("Setlist opened".into());
    }

    pub(super) fn recording_browser_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        header_button("recording-browser", "Recordings")
            .when(self.recording.browser.open, |button| {
                button.bg(rgb(SELECTED))
            })
            .on_click(cx.listener(|deck, _, _, cx| {
                deck.recording.browser.open = !deck.recording.browser.open;
                if deck.recording.browser.open {
                    deck.refresh_recording_browser(cx);
                }
                cx.notify();
            }))
    }

    pub(super) fn render_recording_browser(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let browser = &self.recording.browser;
        let listing_status = if browser.scan.is_some() {
            Some("Looking for recordings…".to_owned())
        } else if browser.results.unavailable > 0 {
            Some(format!(
                "Unavailable recording folders · {}",
                browser.results.unavailable
            ))
        } else if browser.results.recordings.is_empty() {
            Some(
                "No recordings found for this catalog. Add a recording folder to browse it.".into(),
            )
        } else {
            None
        };
        let rows = browser
            .results
            .recordings
            .iter()
            .enumerate()
            .map(|(index, recording)| {
                let folder = recording.folder.clone();
                let reveal = folder.clone();
                let title = folder.file_name().map_or_else(
                    || "Recorded set".to_owned(),
                    |name| name.to_string_lossy().into_owned(),
                );
                let subtitle = format!(
                    "{} · {} plays",
                    clock(Duration::from_millis(recording.duration_ms), false),
                    recording.plays,
                );
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(div().text_color(rgb(MUTED)).child(subtitle))
                    .child(
                        header_button(("recording-open", index), "Open Setlist")
                            .h_6()
                            .px_2()
                            .text_xs()
                            .when(self.recording.in_use(), |button| button.opacity(0.45))
                            .when(!self.recording.in_use(), |button| {
                                button.on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.browse_open_setlist(folder.clone(), cx)
                                }))
                            }),
                    )
                    .child(
                        header_button(("recording-files", index), "Show Files")
                            .h_6()
                            .px_2()
                            .text_xs()
                            .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                    )
            });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .text_xs()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        header_button("recordings-add-folder", "Add Folder…")
                            .h_6()
                            .px_2()
                            .text_xs()
                            .when(self.recording.pending, |button| button.opacity(0.45))
                            .when(!self.recording.pending, |button| {
                                button.on_click(
                                    cx.listener(|deck, _, _, cx| deck.choose_recordings_folder(cx)),
                                )
                            }),
                    )
                    .child(
                        header_button("recordings-refresh", "Refresh")
                            .h_6()
                            .px_2()
                            .text_xs()
                            .on_click(
                                cx.listener(|deck, _, _, cx| deck.refresh_recording_browser(cx)),
                            ),
                    )
                    .when_some(listing_status, |row, status| {
                        row.child(div().truncate().text_color(rgb(MUTED)).child(status))
                    }),
            )
            .children(
                [
                    browser
                        .folder_error
                        .as_ref()
                        .or(browser.results.index_error.as_ref()),
                    browser.scan_error.as_ref(),
                ]
                .into_iter()
                .flatten()
                .map(|error| {
                    div()
                        .truncate()
                        .text_color(rgb(WARNING))
                        .child(error.clone())
                }),
            )
            .when(!browser.results.recordings.is_empty(), |panel| {
                panel.child(
                    div()
                        .id("set-recordings")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .max_h(px(146.0))
                        .overflow_y_scroll()
                        .children(rows),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::desktop::recording::{Setlist, save_setlist};

    fn make_export(folder: &Path, catalog: &Path) {
        std::fs::create_dir_all(folder).unwrap();
        save_setlist(
            folder,
            &Setlist {
                version: 1,
                catalog: catalog.to_owned(),
                duration_ms: 90_000,
                tracks: Vec::new(),
            },
        )
        .unwrap();
        let mut wav = hound::WavWriter::create(
            folder.join("Mix.wav"),
            hound::WavSpec {
                channels: 2,
                sample_rate: 8_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        wav.write_sample(0.0_f32).unwrap();
        wav.write_sample(0.0_f32).unwrap();
        wav.finalize().unwrap();
    }

    #[test]
    fn recording_browser_lists_renamed_exports_for_this_catalog_once() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let catalog = root.join("catalog.sqlite");
        let other = root.join("other.sqlite");
        let own = root.join("Afterparty");
        make_export(&own, &catalog);
        make_export(&root.join("Other catalog"), &other);
        let incomplete = root.join("Incomplete set");
        make_export(&incomplete, &catalog);
        std::fs::remove_file(incomplete.join("Mix.wav")).unwrap();

        remember_folder(&catalog, &root).unwrap();
        remember_folder(&catalog, &own).unwrap();
        remember_folder(&catalog, &root).unwrap();
        let results = scan_recordings(&catalog, []).unwrap();
        assert_eq!(results.recordings.len(), 1);
        assert_eq!(results.recordings[0].folder, own);
        assert_eq!(results.recordings[0].duration_ms, 90_000);
        assert_eq!(results.unavailable, 0);
    }

    #[test]
    fn recording_browser_preserves_missing_folders_for_later_reconnection() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let catalog = root.join("catalog.sqlite");
        let removable = root.join("External Sets");
        std::fs::create_dir(&removable).unwrap();
        let export = removable.join("Opening Night");
        make_export(&export, &catalog);
        remember_folder(&catalog, &removable).unwrap();
        let moved = root.join("Offline");
        std::fs::rename(&removable, &moved).unwrap();
        let results = scan_recordings(&catalog, []).unwrap();
        assert!(results.recordings.is_empty());
        assert_eq!(results.unavailable, 1);
        std::fs::rename(&moved, &removable).unwrap();
        assert_eq!(
            scan_recordings(&catalog, []).unwrap().recordings[0].folder,
            export
        );
    }
}
