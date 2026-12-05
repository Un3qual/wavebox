mod browser;

use std::{
    fs::File,
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
    time::Duration,
};

use gpui::{Context, IntoElement, PathPromptOptions, div, prelude::*, rgb};
use serde::{Deserialize, Serialize};

use super::{
    LINE, MUTED, PreviewDeck, Side, TrackId, TrackRow,
    audio::{
        RecordingStream,
        recording::{Block, Progress, capture},
    },
    clock, header_button,
};
use crate::{catalog::save_setlist_playlist, catalog_playlists};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SETLIST_FILE: &str = "Setlist.json";

#[derive(Serialize, Deserialize)]
struct Setlist {
    version: u8,
    catalog: PathBuf,
    duration_ms: u64,
    tracks: Vec<SetTrack>,
}

#[derive(Serialize, Deserialize)]
struct SetTrack {
    at_ms: u64,
    time: String,
    deck: char,
    track_id: Option<i64>,
    title: String,
    artist: Option<String>,
}

struct SavedSet {
    folder: PathBuf,
    setlist: Setlist,
    interrupted: bool,
    setlist_error: Option<String>,
    playlist: Option<i64>,
}

struct Session {
    progress: Arc<Progress>,
    input: Option<RecordingStream>,
    rate: u32,
    finish: Option<Sender<Vec<SetTrack>>>,
    result: Receiver<Result<SavedSet>>,
    tracks: Vec<SetTrack>,
    seen: [Option<TrackId>; Side::ALL.len()],
    clock_second: u64,
}

impl Session {
    fn stop(&mut self) {
        if let Some(finish) = self.finish.take() {
            let _ = finish.send(std::mem::take(&mut self.tracks));
            self.progress.stop();
            self.input = None;
        }
    }

    fn observe_tracks(
        &mut self,
        tracks: [Option<&TrackRow>; Side::ALL.len()],
        elapsed: Duration,
    ) -> bool {
        let mut changed = false;
        for (index, track) in tracks.into_iter().enumerate() {
            let Some(track) = track.filter(|track| self.seen[index] != Some(track.id)) else {
                continue;
            };
            self.seen[index] = Some(track.id);
            self.tracks.push(SetTrack {
                at_ms: elapsed.as_millis() as u64,
                time: clock(elapsed, true),
                deck: char::from(b'A' + index as u8),
                track_id: match track.id {
                    TrackId::Catalog(id) => Some(id),
                    TrackId::Fixture(_) | TrackId::Sample(_) => None,
                },
                title: track.title.clone(),
                artist: track.artist.clone(),
            });
            changed = true;
        }
        changed
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

fn write_set(
    parent: &Path,
    catalog: PathBuf,
    rate: u32,
    blocks: Receiver<Block>,
    tracks: Receiver<Vec<SetTrack>>,
    progress: &Progress,
) -> Result<SavedSet> {
    let folder = tempfile::Builder::new()
        .prefix("Wavebox Set ")
        .tempdir_in(parent)?;
    let audio = folder.path().join("Mix.wav");
    let mut wav = hound::WavWriter::create(
        &audio,
        hound::WavSpec {
            channels: 2,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )?;
    let mut frames = 0;
    for block in blocks {
        for &sample in block.samples() {
            wav.write_sample(if sample.is_finite() { sample } else { 0.0 })?;
        }
        frames += block.samples().len() as u64 / 2;
    }
    if frames == 0 {
        return Err("No audio frames were captured".into());
    }
    wav.finalize()?;
    let duration_ms = frames * 1000 / u64::from(rate);
    let mut tracks = tracks.recv()?;
    tracks.retain(|track| track.at_ms <= duration_ms);
    let setlist = Setlist {
        version: 1,
        catalog,
        duration_ms,
        tracks,
    };
    let setlist_error = save_setlist(folder.path(), &setlist)
        .err()
        .map(|error| error.to_string());
    Ok(SavedSet {
        folder: folder.keep(),
        setlist,
        interrupted: progress.interrupted(),
        setlist_error,
        playlist: None,
    })
}

fn save_setlist(folder: &Path, setlist: &Setlist) -> Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
    let mut writer = BufWriter::new(temporary.as_file_mut());
    serde_json::to_writer_pretty(&mut writer, setlist)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    drop(writer);
    temporary.persist_noclobber(folder.join(SETLIST_FILE))?;
    Ok(())
}

fn catalog_location(path: &Path) -> Result<PathBuf> {
    if path.try_exists()? {
        Ok(path.canonicalize()?)
    } else {
        Ok(std::path::absolute(path)?)
    }
}

fn open_setlist(path: &Path, catalog: &Path) -> Result<SavedSet> {
    read_setlist(path, &catalog_location(catalog)?)
}

fn read_setlist(path: &Path, catalog: &Path) -> Result<SavedSet> {
    let file = File::open(path)?;
    if file.metadata()?.len() > 8 * 1024 * 1024 {
        return Err("The Wavebox setlist exceeds 8 MiB".into());
    }
    let setlist: Setlist = serde_json::from_reader(BufReader::new(file))?;
    if setlist.version != 1 || setlist.catalog != catalog {
        return Err("Open this setlist with the Wavebox catalog used to record it".into());
    }
    let folder = path
        .parent()
        .ok_or("Setlist folder unavailable")?
        .to_owned();
    Ok(SavedSet {
        folder,
        setlist,
        interrupted: false,
        setlist_error: None,
        playlist: None,
    })
}

#[derive(Default)]
pub(super) struct Recording {
    browser: browser::RecordingBrowser,
    active: Option<Session>,
    saved: Option<SavedSet>,
    pending: bool,
    close_after_save: bool,
    message: Option<String>,
}

impl Recording {
    pub fn in_use(&self) -> bool {
        self.pending || self.active.is_some()
    }

    pub fn track_loaded(&mut self, deck: usize) {
        if let Some(active) = &mut self.active {
            active.seen[deck] = None;
        }
    }
}

impl PreviewDeck {
    fn choose_recording_folder(&mut self, cx: &mut Context<Self>) {
        if self.recording.active.is_some()
            || self.recording.pending
            || self.output.recording_unavailable_reason().is_some()
        {
            return;
        }
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose where to save the set".into()),
        });
        self.recording.pending = true;
        cx.spawn(async move |view, cx| {
            let chosen = match chooser.await {
                Ok(Ok(paths)) => Ok(paths.and_then(|paths| paths.into_iter().next())),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.recording.pending = false;
                match chosen {
                    Ok(Some(folder)) if deck.performance.active => {
                        if let Err(error) = deck.begin_recording(folder) {
                            deck.recording.message = Some(format!("Could not record: {error}"));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        deck.recording.message = Some(format!("Could not choose a folder: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn begin_recording(&mut self, parent: PathBuf) -> Result<()> {
        let catalog = catalog_location(&self.library.path)?;
        let source = self.output.recording_source()?;
        let rate = source.rate();
        let (capture, progress, blocks) = capture();
        let input = source.start(capture)?;
        let (finish, tracks) = channel();
        let (send, result) = channel();
        let writer_progress = progress.clone();
        let writer = std::thread::Builder::new()
            .name("wavebox-wav-writer".into())
            .spawn(move || {
                let _ = send.send(write_set(
                    &parent,
                    catalog,
                    rate,
                    blocks,
                    tracks,
                    &writer_progress,
                ));
            });
        if let Err(error) = writer {
            progress.stop();
            return Err(error.into());
        }
        self.recording.active = Some(Session {
            progress,
            input,
            rate,
            finish: Some(finish),
            result,
            tracks: Vec::new(),
            seen: [None; Side::ALL.len()],
            clock_second: 0,
        });
        self.recording.message = None;
        Ok(())
    }

    pub(super) fn stop_recording(&mut self) {
        if let Some(active) = &mut self.recording.active {
            active.stop();
        }
    }

    pub(super) fn close_recording(&mut self, cx: &mut Context<Self>) -> bool {
        if self.recording.active.is_none() {
            true
        } else {
            self.recording.close_after_save = true;
            self.stop_recording();
            cx.notify();
            false
        }
    }

    pub(super) fn tick_recording(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(active) = &mut self.recording.active else {
            return false;
        };
        let result = match active.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => Some(Err("Recording writer stopped".into())),
            Err(TryRecvError::Empty) => None,
        };
        if let Some(result) = result {
            self.recording.active = None;
            let close = std::mem::take(&mut self.recording.close_after_save);
            match result {
                Ok(saved) => {
                    let message = if let Some(error) = &saved.setlist_error {
                        format!("Audio saved · setlist file could not be saved: {error}")
                    } else if saved.interrupted {
                        "Recording ended early · captured audio saved".into()
                    } else {
                        "Recording saved".into()
                    };
                    let can_close = saved.setlist_error.is_none();
                    self.recording.message = Some(message);
                    if let Some(parent) = saved.folder.parent() {
                        self.remember_recording_folder(parent, cx);
                    }
                    self.recording.saved = Some(saved);
                    if close && can_close {
                        cx.quit();
                    }
                }
                Err(error) => {
                    self.recording.message = Some(format!("Recording could not be saved: {error}"))
                }
            }
            if !self.performance.active {
                self.library.message = self.recording.message.clone();
            }
            return true;
        }
        if active.finish.is_none() {
            return false;
        }
        if let Some(error) = active.input.as_ref().and_then(RecordingStream::take_error) {
            active.input = None;
            active.stop();
            self.recording.message = Some(format!("Recording input failed: {error}"));
            return true;
        }
        if active.progress.ended() {
            active.stop();
            return true;
        }
        let elapsed = active.progress.elapsed(active.rate);
        let second = elapsed.as_secs();
        let tracks = self.performance.recording_tracks(active.input.is_some());
        let changed = active.observe_tracks(tracks, elapsed) || second != active.clock_second;
        active.clock_second = second;
        changed
    }

    fn choose_setlist(&mut self, cx: &mut Context<Self>) {
        if self.recording.pending || self.recording.active.is_some() {
            return;
        }
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open a Wavebox Setlist.json".into()),
        });
        self.recording.pending = true;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => {
                        cx.background_executor()
                            .spawn(async move { open_setlist(&path, &catalog).map(Some) })
                            .await
                    }
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string().into()),
                Err(error) => Err(error.to_string().into()),
            };
            let _ = view.update(cx, |deck, cx| {
                deck.recording.pending = false;
                match result {
                    Ok(Some(saved)) => deck.show_saved_recording(saved),
                    Ok(None) => {}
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

    fn make_setlist_playlist(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = self
            .recording
            .saved
            .as_ref()
            .filter(|_| !self.recording.pending && !self.library.busy)
        else {
            return;
        };
        if let Some(playlist) = saved.playlist {
            self.open_playlist(playlist, cx);
            return;
        }
        let ids: Vec<_> = saved
            .setlist
            .tracks
            .iter()
            .filter_map(|track| track.track_id)
            .collect();
        let count = ids.len();
        let name = saved
            .folder
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Recorded Set")
            .to_owned();
        let catalog = self.library.path.clone();
        self.recording.pending = true;
        self.library.busy = true;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let id = save_setlist_playlist(&catalog, &name, &ids)?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                        id,
                        catalog_playlists(&catalog)?,
                    ))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.recording.pending = false;
                deck.library.busy = false;
                match result {
                    Ok((playlist, playlists)) => {
                        if let Some(saved) = &mut deck.recording.saved {
                            saved.playlist = Some(playlist);
                        }
                        deck.library.playlists = playlists;
                        deck.open_playlist(playlist, cx);
                        deck.recording.message =
                            Some(format!("Playlist created with {} plays", count));
                    }
                    Err(error) => {
                        deck.recording.message = Some(format!("Could not make playlist: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn recording_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(self.recording_bar(cx))
            .when(self.recording.browser.open, |panel| {
                panel.child(self.render_recording_browser(cx))
            })
    }

    fn recording_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div()
            .flex_none()
            .flex()
            .items_center()
            .h_8()
            .gap_2()
            .px_3()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_sm()
            .child(self.recording_browser_toggle(cx));
        if let Some(active) = &self.recording.active {
            if active.finish.is_some() {
                row = row.child(header_button("record-stop", "Stop Recording").on_click(
                    cx.listener(|deck, _, _, cx| {
                        deck.stop_recording();
                        cx.notify();
                    }),
                ));
                row.child(format!(
                    "{} · {} plays",
                    clock(active.progress.elapsed(active.rate), false),
                    active.tracks.len()
                ))
            } else {
                row.child("Saving set recording…")
            }
        } else {
            if self.performance.active && !self.recording.pending {
                row =
                    if let Some(reason) = self.output.recording_unavailable_reason() {
                        row.child(div().text_color(rgb(MUTED)).child(reason))
                    } else {
                        row.child(header_button("record-start", "Record…").on_click(
                            cx.listener(|deck, _, _, cx| deck.choose_recording_folder(cx)),
                        ))
                    };
                row = row.child(
                    header_button("setlist-open", "Open Setlist…")
                        .on_click(cx.listener(|deck, _, _, cx| deck.choose_setlist(cx))),
                );
            }
            if let Some(saved) = &self.recording.saved {
                let path = saved.folder.clone();
                row = row.child(
                    header_button("recording-show", "Show Files")
                        .on_click(move |_, _, cx| cx.reveal_path(&path)),
                );
                if !self.recording.pending
                    && saved
                        .setlist
                        .tracks
                        .iter()
                        .any(|track| track.track_id.is_some())
                {
                    let label = if saved.playlist.is_some() {
                        "Show Playlist"
                    } else {
                        "Make Playlist"
                    };
                    row = row
                        .child(header_button("recording-playlist", label).on_click(
                            cx.listener(|deck, _, _, cx| deck.make_setlist_playlist(cx)),
                        ));
                }
            }
            row.when_some(self.recording.message.as_ref(), |row, message| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(MUTED))
                        .child(message.clone()),
                )
            })
        }
    }

    pub(super) fn recording_visible(&self) -> bool {
        (self.performance.active && self.performance.show_recording_panel())
            || self.recording.active.is_some()
    }
}
