mod audio;
mod library;

use std::{cell::Cell, path::PathBuf, process::ExitCode, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    App, Application, Bounds, Context, DispatchPhase, FocusHandle, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, Pixels, Task, TitlebarOptions, Window, WindowBounds,
    WindowOptions, actions, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use crate::{CatalogTrack, catalog_playlists, fixture::FIXTURE_TRACKS};
use audio::{PreviewAudio, Transport};
use library::{Library, Panel};

const BACKGROUND: u32 = 0x141719;
const SURFACE: u32 = 0x191e21;
const LINE: u32 = 0x2a3136;
const FOREGROUND: u32 = 0xf0f1ec;
const MUTED: u32 = 0xa2adb0;
const ACCENT: u32 = 0xbaf4a5;
const WARNING: u32 = 0xf0b69e;

actions!(preview, [TogglePlayback, Quit]);

/// Open the Wavebox preparation deck with the default catalog.
pub fn run_preview_deck() -> ExitCode {
    run_catalog_deck(library::default_catalog_path())
}

/// Open the preparation deck with a specific catalog.
pub fn run_catalog_deck(catalog: PathBuf) -> ExitCode {
    let result = Rc::new(Cell::new(ExitCode::SUCCESS));
    let exit = result.clone();
    Application::new().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("space", TogglePlayback, Some("PreviewDeck")),
            KeyBinding::new("cmd-q", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        let bounds = Bounds::centered(None, size(px(944.0), px(650.0)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(640.0), px(560.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Wavebox".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let deck = cx.new(|cx| PreviewDeck::new(catalog, cx));
                window.focus(&deck.read(cx).focus);
                deck
            },
        );
        if let Err(error) = window {
            eprintln!("Opening Wavebox failed: {error}");
            exit.set(ExitCode::FAILURE);
            cx.quit();
            return;
        }
        cx.on_window_closed(|cx| cx.quit()).detach();
        cx.activate(true);
    });
    result.get()
}

struct TrackRow {
    title: String,
    artist: Option<String>,
    album: Option<String>,
    bpm: Option<f64>,
    media: Media,
}

enum Media {
    Fixture(u16),
    Local(PathBuf),
    Unavailable {
        reason: &'static str,
        location: String,
    },
}

impl From<CatalogTrack> for TrackRow {
    fn from(track: CatalogTrack) -> Self {
        let path = track.local_path.map(PathBuf::from);
        let title = track
            .title
            .filter(|title| !title.trim().is_empty())
            .or_else(|| {
                path.as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Untitled track".to_owned());
        let media = match path {
            Some(path) if path.is_file() => Media::Local(path),
            Some(path) => Media::Unavailable {
                reason: "Missing file",
                location: path.display().to_string(),
            },
            None => Media::Unavailable {
                reason: "Unavailable location",
                location: track.location,
            },
        };
        Self {
            title,
            artist: track.artist,
            album: track.album,
            bpm: track.bpm,
            media,
        }
    }
}

struct PreviewDeck {
    library: Library,
    playlist: String,
    tracks: Vec<TrackRow>,
    selected: Option<usize>,
    audio: Option<PreviewAudio>,
    load: Option<Task<()>>,
    transport: Transport,
    focus: FocusHandle,
    error: Option<String>,
}

impl PreviewDeck {
    fn new(catalog: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut deck = Self {
            library: Library {
                path: catalog,
                ..Library::default()
            },
            playlist: "Fixture tracks".into(),
            tracks: FIXTURE_TRACKS
                .into_iter()
                .map(|track| TrackRow {
                    title: track.title.into(),
                    artist: None,
                    album: None,
                    bpm: Some(120.0),
                    media: Media::Fixture(track.tone_hz),
                })
                .collect(),
            selected: None,
            audio: None,
            load: None,
            transport: Transport::default(),
            focus: cx.focus_handle(),
            error: None,
        };
        deck.select(0, cx);
        if deck.library.path.exists() {
            match catalog_playlists(&deck.library.path) {
                Ok(playlists) => {
                    deck.library.playlists = playlists;
                    if let Some(playlist) = deck.library.playlists.first() {
                        deck.open_playlist(playlist.id, cx);
                    }
                }
                Err(error) => {
                    deck.library.message = Some(format!("Could not open catalog: {error}"))
                }
            }
        }
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                if view
                    .update(cx, |deck, cx| {
                        if let Some(audio) = &deck.audio {
                            match deck.transport.tick(audio.frames, audio.sample_rate) {
                                Ok(true) => cx.notify(),
                                Ok(false) => {}
                                Err(error) => {
                                    deck.error = Some(format!("Audio output unavailable: {error}"));
                                    cx.notify();
                                }
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        deck
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if let Some(audio) = &self.audio {
            self.error = self
                .transport
                .toggle(audio)
                .err()
                .map(|error| format!("Playback failed: {error}"));
            cx.notify();
        }
    }

    fn seek(&mut self, fraction: f32, cx: &mut Context<Self>) {
        if let Some(audio) = &self.audio {
            self.error = self
                .transport
                .seek(fraction, audio)
                .err()
                .map(|error| format!("Seek failed: {error}"));
            cx.notify();
        }
    }

    fn replace_tracks(&mut self, playlist: String, tracks: Vec<TrackRow>, cx: &mut Context<Self>) {
        self.reset_track();
        self.playlist = playlist;
        self.tracks = tracks;
        self.selected = None;
        if !self.tracks.is_empty() {
            self.select(0, cx);
        }
        cx.notify();
    }

    fn reset_track(&mut self) {
        self.transport.stop_at(0);
        self.load = None;
        self.audio = None;
        self.error = None;
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected == Some(index) && self.error.is_none() {
            return;
        }
        self.reset_track();
        self.selected = Some(index);
        match &self.tracks[index].media {
            Media::Fixture(tone) => self.audio = Some(PreviewAudio::fixture(*tone)),
            Media::Unavailable { reason, location } => {
                self.error = Some(if location.is_empty() {
                    (*reason).to_owned()
                } else {
                    format!("{reason} · {location}")
                });
            }
            Media::Local(path) => {
                let path = path.clone();
                self.load = Some(cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { PreviewAudio::from_file(&path) })
                        .await;
                    let _ = view.update(cx, |deck, cx| {
                        match result {
                            Ok(audio) => deck.audio = Some(audio),
                            Err(error) => {
                                deck.error = Some(format!("Could not decode track: {error}"))
                            }
                        }
                        deck.load = None;
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }

    fn waveform(&self, waveform: Arc<[f32]>, played: f32, cx: &Context<Self>) -> impl IntoElement {
        let entity = cx.weak_entity();
        div()
            .flex_1()
            .min_h(px(98.0))
            .w_full()
            .bg(rgb(SURFACE))
            .cursor_pointer()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        paint_waveform(bounds, &waveform, played, window);
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                                && bounds.size.width > px(0.0)
                            {
                                let fraction =
                                    (event.position.x - bounds.origin.x) / bounds.size.width;
                                let _ = entity.update(cx, |deck, cx| deck.seek(fraction, cx));
                            }
                        });
                    },
                )
                .size_full(),
            )
    }

    fn render_deck(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected.map(|index| &self.tracks[index]);
        let mut deck = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_7()
            .py_4()
            .gap_2()
            .when_some(selected, |deck, track| {
                deck.child(
                    div()
                        .text_size(px(32.0))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(track.title.clone()),
                )
                .when_some(
                    track.album.clone().filter(|album| !album.is_empty()),
                    |deck, album| {
                        deck.child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .truncate()
                                .child(album),
                        )
                    },
                )
            });
        if let Some(audio) = &self.audio {
            let frame = self.transport.frame(audio.frames, audio.sample_rate);
            let playing = self.transport.is_playing();
            deck = deck
                .child(self.waveform(
                    audio.waveform.clone(),
                    frame as f32 / audio.frames as f32,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .children(
                            (0..=4).map(|i| clock(audio.duration_at(audio.frames * i / 4), false)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            deck_button("play-pause", if playing { "Ⅱ  Pause" } else { "▶  Play" })
                                .w(px(90.0))
                                .bg(rgb(ACCENT))
                                .text_color(rgb(BACKGROUND))
                                .hover(|button| button.bg(rgb(0xcdfabd)))
                                .on_click(cx.listener(|deck, _, _, cx| deck.toggle(cx))),
                        )
                        .child(
                            header_button("to-start", "To start")
                                .on_click(cx.listener(|deck, _, _, cx| deck.seek(0.0, cx))),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(format!(
                                    "{} / {}",
                                    clock(audio.duration_at(frame), true),
                                    clock(audio.duration_at(audio.frames), false)
                                )),
                        ),
                );
        } else {
            let status = if self.load.is_some() {
                "Loading waveform…"
            } else if selected.is_none() {
                "This playlist is empty"
            } else {
                "Preview unavailable"
            };
            deck = deck.child(
                div()
                    .flex_1()
                    .min_h(px(98.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(SURFACE))
                    .text_color(rgb(MUTED))
                    .text_sm()
                    .child(status),
            );
        }
        deck.when_some(self.error.clone(), |deck, error| {
            deck.child(
                div()
                    .text_sm()
                    .text_color(rgb(WARNING))
                    .truncate()
                    .child(error),
            )
        })
    }

    fn render_tracks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_7()
            .pt_3()
            .pb_4()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .mb_2()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.playlist.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .h_7()
                    .px_3()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(div().flex_1().child("Title"))
                    .child(div().w_1_4().child("Artist"))
                    .child(div().w(px(124.0)).child("BPM")),
            )
            .child(
                div()
                    .id("tracks")
                    .overflow_y_scroll()
                    .max_h(px(164.0))
                    .children(self.tracks.iter().enumerate().map(|(index, track)| {
                        let selected = self.selected == Some(index);
                        div()
                            .id(("track", index))
                            .flex()
                            .items_center()
                            .h(px(41.0))
                            .px_3()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .cursor_pointer()
                            .when(selected, |row| row.bg(rgb(0x222f28)))
                            .hover(|row| row.bg(rgb(if selected { 0x29392f } else { SURFACE })))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .pr_2()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(if selected { ACCENT } else { FOREGROUND }))
                                    .child(track.title.clone()),
                            )
                            .child(
                                div()
                                    .w_1_4()
                                    .min_w_0()
                                    .pr_2()
                                    .truncate()
                                    .text_color(rgb(MUTED))
                                    .child(track.artist.clone().unwrap_or_default()),
                            )
                            .child(div().w(px(124.0)).text_sm().text_color(rgb(MUTED)).child(
                                match &track.media {
                                    Media::Unavailable { reason, .. } => (*reason).to_owned(),
                                    _ => track.bpm.map(|bpm| bpm.to_string()).unwrap_or_default(),
                                },
                            ))
                            .on_click(cx.listener(move |deck, _, _, cx| deck.select(index, cx)))
                    })),
            )
    }
}

impl Render for PreviewDeck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(FOREGROUND))
            .key_context("PreviewDeck")
            .track_focus(&self.focus)
            .on_action(cx.listener(|deck, _: &TogglePlayback, _, cx| deck.toggle(cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_7()
                    .h_12()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child("Preparation"),
                    )
                    .when(
                        !self.library.busy && !self.library.playlists.is_empty(),
                        |bar| {
                            bar.child(header_button("saved-playlists", "Playlists").on_click(
                                cx.listener(|deck, _, _, cx| {
                                    deck.library.panel =
                                        if matches!(deck.library.panel, Some(Panel::Playlists)) {
                                            None
                                        } else {
                                            Some(Panel::Playlists)
                                        };
                                    cx.notify();
                                }),
                            ))
                        },
                    )
                    .child(
                        header_button("import-xml", "Import Rekordbox XML")
                            .on_click(cx.listener(|deck, _, _, cx| deck.choose_xml(cx))),
                    )
                    .when(!self.library.busy && self.library.panel.is_some(), |bar| {
                        bar.child(
                            header_button("close-library", "Close").on_click(cx.listener(
                                |deck, _, _, cx| {
                                    deck.library.panel = None;
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            )
            .when_some(self.library.message.clone(), |root, message| {
                root.child(
                    div()
                        .px_7()
                        .pt_2()
                        .text_sm()
                        .text_color(rgb(WARNING))
                        .truncate()
                        .child(message),
                )
            })
            .child(self.render_deck(cx))
            .when(self.library.panel.is_some(), |root| {
                root.child(self.library_panel(cx))
            })
            .when(self.library.panel.is_none(), |root| {
                root.child(self.render_tracks(cx))
            })
    }
}

fn header_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    deck_button(id, label).hover(|button| button.bg(rgb(SURFACE)))
}

fn deck_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h_8()
        .px_3()
        .rounded_sm()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(label)
}

fn paint_waveform(bounds: Bounds<Pixels>, peaks: &[f32], played: f32, window: &mut Window) {
    let width = bounds.size.width;
    let height = bounds.size.height;
    let mid = bounds.origin.y + height / 2.0;
    for index in 1..8 {
        let x = bounds.origin.x + width * (index as f32 / 8.0);
        window.paint_quad(fill(
            Bounds::new(point(x, bounds.origin.y), size(px(1.0), height)),
            rgb(LINE),
        ));
    }
    window.paint_quad(fill(
        Bounds::new(point(bounds.origin.x, mid), size(width, px(1.0))),
        rgb(LINE),
    ));

    let step = width / peaks.len() as f32;
    let bar_width = (step * 0.63).max(px(1.0));
    for (column, &peak) in peaks.iter().enumerate() {
        let x = bounds.origin.x + step * column as f32;
        let magnitude = (height * (peak.powf(0.54) * 0.77)).max(px(2.0));
        let color = if (column as f32) < played * peaks.len() as f32 {
            ACCENT
        } else {
            0x819398
        };
        window.paint_quad(fill(
            Bounds::new(point(x, mid - magnitude / 2.0), size(bar_width, magnitude)),
            rgb(color),
        ));
    }

    let playhead = bounds.origin.x + (width * played).min(width - px(1.0));
    window.paint_quad(fill(
        Bounds::new(point(playhead, bounds.origin.y), size(px(1.0), height)),
        rgb(ACCENT),
    ));
}

fn clock(position: Duration, fractional: bool) -> String {
    let millis = position.as_millis();
    let minutes = millis / 60_000;
    let seconds = millis / 1_000 % 60;
    if fractional {
        format!("{minutes}:{seconds:02}.{:03}", millis % 1_000)
    } else {
        format!("{minutes}:{seconds:02}")
    }
}
