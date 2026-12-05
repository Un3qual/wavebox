use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use beat_grid::neural::BeatModel;
use gpui::{Context, PathPromptOptions, div, prelude::*, rgb};

use crate::catalog::{AnalysisLocked, catalog_metadata_rows, check_analysis_lock};
use crate::{
    MusicalKey, TrackPreparation, catalog_playlist_tracks, catalog_track_preparation,
    detect_audio_key, save_detected_key,
};

use super::PreviewDeck;
use crate::desktop::{LINE, MUTED, TrackId, header_button, track_analysis::analyze_track};

enum Analysis {
    Grid(Option<PathBuf>),
    Key,
}

pub(super) enum AnalysisScope {
    Playlists(Vec<i64>),
    Imported(Vec<i64>),
}

impl AnalysisScope {
    pub(super) fn playlists(ids: impl IntoIterator<Item = i64>) -> Self {
        Self::Playlists(ids.into_iter().collect())
    }

    pub(super) fn imported(tracks: Vec<i64>) -> Self {
        Self::Imported(tracks)
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Playlists(ids) | Self::Imported(ids) => ids.is_empty(),
        }
    }
}

#[derive(Default)]
struct PreparedWork {
    work: Vec<(i64, PathBuf)>,
    existing: usize,
    locked: usize,
    unavailable: usize,
}

fn prepare_work(
    path: &Path,
    scope: &AnalysisScope,
    keys: bool,
) -> crate::catalog::Result<PreparedWork> {
    let mut prepared = PreparedWork::default();
    let mut seen = HashSet::new();
    let mut accept = |track: crate::CatalogTrack| {
        if !seen.insert(track.id) {
            return;
        }
        if track.analysis_locked {
            prepared.locked += 1;
        } else if if keys {
            track.key_code.is_some()
        } else {
            track.bpm.is_some()
        } {
            prepared.existing += 1;
        } else if let Some(path) = track
            .local_path
            .map(PathBuf::from)
            .filter(|path| path.is_file())
        {
            prepared.work.push((track.id, path));
        } else {
            prepared.unavailable += 1;
        }
    };
    match scope {
        AnalysisScope::Playlists(playlists) => {
            for &playlist in playlists {
                catalog_playlist_tracks(path, playlist)?
                    .into_iter()
                    .for_each(&mut accept);
            }
        }
        AnalysisScope::Imported(ids) => {
            let mut rows: HashMap<_, _> = catalog_metadata_rows(path, ids)?
                .into_iter()
                .map(|track| (track.id, track))
                .collect();
            ids.iter().filter_map(|id| rows.remove(id)).for_each(accept);
        }
    }
    Ok(prepared)
}

enum Analyzed {
    Grid(TrackPreparation, bool),
    Key(MusicalKey),
}

#[derive(Default)]
pub(in crate::desktop) struct BatchAnalysis {
    open: bool,
    cancel: Option<Arc<AtomicBool>>,
    status: Option<String>,
    imported: VecDeque<(Analysis, Arc<AnalysisScope>)>,
}

impl BatchAnalysis {
    pub fn visible(&self, in_playlist: bool) -> bool {
        self.open && (in_playlist || self.cancel.is_some())
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn toggle_analysis_panel(&mut self, cx: &mut Context<Self>) {
        self.library.analysis.open = !self.library.analysis.open;
        cx.notify();
    }

    pub(in crate::desktop) fn analysis_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.library.analysis.cancel.is_some();
        div()
            .flex()
            .items_center()
            .flex_none()
            .px_3()
            .gap_2()
            .h_9()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(
                        self.library
                            .analysis
                            .status
                            .clone()
                            .unwrap_or_else(|| "Analyze tracks in this playlist".into()),
                    ),
            )
            .when(!running, |row| {
                row.child(header_button("batch-fast-analysis", "Fast BPM").on_click(
                    cx.listener(|deck, _, _, cx| deck.analyze_playlist(Analysis::Grid(None), cx)),
                ))
                .child(header_button("batch-key-analysis", "Key").on_click(
                    cx.listener(|deck, _, _, cx| deck.analyze_playlist(Analysis::Key, cx)),
                ))
                .child(
                    header_button("batch-model-analysis", "BPM + downbeats…")
                        .on_click(cx.listener(|deck, _, _, cx| deck.choose_beat_model(cx))),
                )
            })
            .when(running, |row| {
                row.child(
                    header_button("cancel-batch-analysis", "Cancel").on_click(cx.listener(
                        |deck, _, _, cx| {
                            if let Some(cancel) = &deck.library.analysis.cancel {
                                cancel.store(true, Ordering::Relaxed);
                                deck.library.analysis.imported.clear();
                                deck.library.analysis.status = Some("Stopping analysis…".into());
                                cx.notify();
                            }
                        },
                    )),
                )
            })
            .child(
                header_button("close-analysis-panel", "Close")
                    .on_click(cx.listener(|deck, _, _, cx| deck.toggle_analysis_panel(cx))),
            )
    }

    fn choose_beat_model(&mut self, cx: &mut Context<Self>) {
        if self.library.busy || self.library.analysis.cancel.is_some() {
            return;
        }
        self.library.busy = true;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the Beat This model folder".into()),
        });
        cx.spawn(async move |view, cx| {
            let selected = chooser.await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match selected {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            deck.analyze_playlist(Analysis::Grid(Some(path)), cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        deck.library.analysis.status =
                            Some(format!("Could not choose models: {error}"))
                    }
                    Err(error) => {
                        deck.library.analysis.status =
                            Some(format!("Could not choose models: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn analyze_imported(&mut self, scope: AnalysisScope, cx: &mut Context<Self>) {
        let (bpm, key) = self.preferences.analyze_on_import();
        if !(bpm || key) || scope.is_empty() {
            return;
        }
        let scope = Arc::new(scope);
        let analysis = &mut self.library.analysis;
        analysis.open = true;
        if bpm {
            analysis
                .imported
                .push_back((Analysis::Grid(None), scope.clone()));
        }
        if key {
            analysis.imported.push_back((Analysis::Key, scope));
        }
        self.start_import_analysis(cx);
    }

    fn start_import_analysis(&mut self, cx: &mut Context<Self>) {
        if self.library.analysis.cancel.is_none()
            && let Some((job, scope)) = self.library.analysis.imported.pop_front()
        {
            let title = match job {
                Analysis::Grid(_) => "On import · BPM",
                Analysis::Key => "On import · Key",
            };
            self.start_analysis(job, scope, title.into(), cx);
        }
    }

    fn analyze_playlist(&mut self, analysis: Analysis, cx: &mut Context<Self>) {
        let Some(playlist) = self
            .library
            .playlist_id()
            .filter(|_| !self.library.busy && self.library.analysis.cancel.is_none())
        else {
            return;
        };
        self.start_analysis(
            analysis,
            Arc::new(AnalysisScope::playlists([playlist])),
            self.playlist.clone(),
            cx,
        );
    }

    fn start_analysis(
        &mut self,
        analysis: Analysis,
        scope: Arc<AnalysisScope>,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let keys = matches!(analysis, Analysis::Key);
        let model_path = match analysis {
            Analysis::Grid(path) => path,
            Analysis::Key => None,
        };
        let catalog = Arc::new(self.library.path.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        self.library.analysis.cancel = Some(cancel.clone());
        self.library.analysis.status = Some(format!("{title} · Preparing analysis…"));
        cx.spawn(async move |view, cx| {
            let prepare_catalog = catalog.clone();
            let prepare_cancel = cancel.clone();
            let prepared = cx.background_executor().spawn(async move {
                let prepared = prepare_work(&prepare_catalog, &scope, keys)?;
                let model = match model_path.filter(|_| !prepared.work.is_empty()) {
                    Some(path) => Some(Box::new(BeatModel::load(&path, prepare_cancel).map_err(|e| format!("{e:#}"))?)),
                    None => None,
                };
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((prepared, model))
            }).await;
            let status = match prepared {
                Ok((PreparedWork { work, existing, mut locked, unavailable }, mut model)) => {
                    let total = work.len();
                    let mut saved = 0;
                    let mut failed = 0;
                    let mut uncertain = 0;
                    let mut review = 0;
                    let mut first_error = None;
                    for (i, (id, path)) in work.into_iter().enumerate() {
                        if cancel.load(Ordering::Relaxed) { break; }
                        if view.update(cx, |deck, cx| {
                            deck.library.analysis.status = Some(format!("{title} · Analyzing {} of {total}…", i + 1));
                            cx.notify();
                        }).is_err() { return; }
                        let catalog = catalog.clone();
                        let worker_cancel = cancel.clone();
                        let (next_model, result) = cx.background_executor().spawn(async move {
                            let result = if keys {
                                (|| {
                                    check_analysis_lock(catalog_track_preparation(&catalog, id)?.analysis_locked)?;
                                    let before = std::fs::metadata(&path)?;
                                    let key = detect_audio_key(&path, &worker_cancel)?;
                                    if worker_cancel.load(Ordering::Relaxed) { return Err("Analysis cancelled".into()); }
                                    let after = std::fs::metadata(&path)?;
                                    if before.len() != after.len() || before.modified()? != after.modified()? { return Err("Audio changed during key analysis".into()); }
                                    key.map(|key| save_detected_key(&catalog, id, &path, key).map(Analyzed::Key))
                                        .transpose()
                                })()
                            } else {
                                analyze_track(&catalog, id, &path, model.as_deref_mut(), &worker_cancel)
                                    .map(|(preparation, bar_aligned)| Some(Analyzed::Grid(preparation, bar_aligned)))
                            };
                            (model, result)
                        }).await;
                        model = next_model;
                        match result {
                            Ok(Some(result)) => {
                                saved += 1;
                                if view.update(cx, |deck, cx| {
                                    match result {
                                        Analyzed::Key(key) => deck.show_saved_key(TrackId::Catalog(id), key),
                                        Analyzed::Grid(preparation, bar_aligned) => {
                                            review += usize::from(!bar_aligned);
                                            deck.show_analyzed_grid(id, preparation, cx);
                                            if deck.loaded.as_ref().is_some_and(|track| track.track.id == TrackId::Catalog(id)) {
                                                deck.reset_anchor(cx);
                                            }
                                        }
                                    }
                                    cx.notify();
                                }).is_err() { return; }
                            }
                            Ok(None) => uncertain += 1,
                            Err(_) if cancel.load(Ordering::Relaxed) => break,
                            Err(error) if error.is::<AnalysisLocked>() => locked += 1,
                            Err(error) => { failed += 1; first_error.get_or_insert_with(|| error.to_string()); }
                        }
                    }
                    let prefix = if cancel.load(Ordering::Relaxed) { "Stopped · " } else { "" };
                    let result = if keys { "keys" } else { "grids" };
                    let mut status = format!("{prefix}{saved} {result} saved · {existing} existing · {locked} locked · {unavailable} unavailable · {failed} failed");
                    if uncertain != 0 { status.push_str(&format!(" · {uncertain} uncertain")); }
                    if review != 0 { status.push_str(&format!(" · {review} review beat 1")); }
                    if saved == 0 && let Some(error) = first_error { status.push_str(&format!(" · {error}")); }
                    status
                }
                Err(_) if cancel.load(Ordering::Relaxed) => "Analysis cancelled".into(),
                Err(error) => format!("Could not start analysis: {error}"),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.library.analysis.cancel = None;
                deck.library.analysis.status = Some(format!("{status} · {title}"));
                deck.start_import_analysis(cx);
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn show_saved_key(&mut self, id: TrackId, key: MusicalKey) {
        let mut key_changed = false;
        for track in &mut self.browser.tracks {
            if track.id == id && track.key != Some(key) {
                track.key = Some(key);
                key_changed = true;
            }
        }
        if let Some(loaded) = self.loaded.as_mut().filter(|loaded| loaded.track.id == id) {
            loaded.track.key = Some(key);
        }
        self.performance.refresh_key(id, key);
        if key_changed {
            self.browser
                .refresh_metadata(crate::desktop::SortColumn::Key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        GridAnchor, PreparationEdit, add_local_audio, create_native_playlist,
        save_track_preparation,
    };

    #[test]
    fn collection_folder_import_indexes_supported_audio_for_analysis_without_a_playlist()
    -> crate::catalog::Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let folder = directory.path().join("drop");
        std::fs::create_dir_all(folder.join("nested"))?;
        let file = folder.join("nested/Track.wav");
        let mut writer = hound::WavWriter::create(
            &file,
            hound::WavSpec {
                channels: 1,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        writer.write_sample(1_i16)?;
        writer.finalize()?;
        std::fs::write(folder.join("ignore.txt"), "not audio")?;
        let (ids, skipped) = crate::catalog::import_audio_sources(&catalog, &[folder])?;
        assert_eq!((ids.len(), skipped), (1, 1));
        assert!(crate::catalog_playlists(&catalog)?.is_empty());
        let work = prepare_work(&catalog, &AnalysisScope::imported(ids.clone()), true)?;
        assert_eq!(work.work, [(ids[0], file.canonicalize()?)]);
        Ok(())
    }

    #[test]
    fn import_analysis_skips_existing_jobs_locks_and_preexisting_playlist_members()
    -> crate::catalog::Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let playlist = create_native_playlist(&catalog, "Imports")?;
        let mut paths = Vec::new();
        for name in ["existing", "new", "locked"] {
            let path = directory.path().join(format!("{name}.wav"));
            let mut writer = hound::WavWriter::create(
                &path,
                hound::WavSpec {
                    channels: 1,
                    sample_rate: 44_100,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )?;
            writer.write_sample(1_i16)?;
            writer.finalize()?;
            paths.push(path);
        }
        add_local_audio(&catalog, playlist, &paths)?;
        let tracks = catalog_playlist_tracks(&catalog, playlist)?;
        let new_id = tracks[1].id;
        let locked_id = tracks[2].id;
        save_track_preparation(
            &catalog,
            new_id,
            PreparationEdit::Grid {
                before: &[],
                after: &[GridAnchor {
                    start_us: 0,
                    bpm: 120.0,
                    beat: 1,
                    meter: "4/4".into(),
                }],
            },
        )?;
        save_track_preparation(
            &catalog,
            locked_id,
            PreparationEdit::AnalysisLock {
                before: false,
                after: true,
            },
        )?;
        let scope = AnalysisScope::imported(vec![new_id, locked_id, new_id]);
        let bpm = prepare_work(&catalog, &scope, false)?;
        assert_eq!((bpm.work.len(), bpm.existing, bpm.locked), (0, 1, 1));
        let key = prepare_work(&catalog, &scope, true)?;
        assert_eq!(
            key.work.into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
            [new_id]
        );
        assert_eq!(key.locked, 1);
        Ok(())
    }
}
