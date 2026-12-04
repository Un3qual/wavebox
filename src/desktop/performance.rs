mod beats;
mod filter;
mod marks;
mod meter;
mod sync;

use std::{sync::Arc, time::Instant};

use gpui::{
    Bounds, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Task, Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use crate::{TrackPreparation, catalog_track_preparation};

use super::{
    ACCENT, FOREGROUND, Icon, LINE, LoadedTrack, MUTED, Media, PreviewDeck, SELECTED, TrackId,
    TrackRow, WARNING, WELL,
    audio::{EqBand, PreviewAudio, Transport, WaveMotion},
    beatgrid::{Timeline, bpm_at, paint_timeline},
    clock, glass, header_button, icon, icon_button, icon_label, play_button,
    preparation::paint_marks,
    wave_pointer::{WaveDeck, WaveDeckAudio, bind_wave_pointer},
};

const TEMPO_RANGE: f32 = 0.08;
const BEND_RANGE: f32 = 0.02;
use filter::FilterDrag;
use meter::Level;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Side {
    #[default]
    A,
    B,
}

impl Side {
    const ALL: [Self; 2] = [Self::A, Self::B];

    fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    fn deck(self) -> &'static str {
        match self {
            Self::A => "Deck A",
            Self::B => "Deck B",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Fader {
    Gain(Side),
    Tempo(Side),
    Eq(Side, EqBand),
    Crossfader,
}

#[derive(Clone, Copy, PartialEq)]
enum MixerDrag {
    Slider(Fader),
    Filter(FilterDrag),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Bend {
    Slower,
    Faster,
}

struct Channel {
    loaded: Option<LoadedTrack>,
    load: Option<PendingLoad>,
    transport: Transport,
    level: Level,
    gain: f32,
    tempo: f32,
    tempo_range: f32,
    vinyl: bool,
    wave_scale: f64,
    selected_loop: usize,
    beat_count: i32,
    quantize: bool,
    error: Option<String>,
}

struct PendingLoad {
    _task: Task<()>,
    id: TrackId,
    preparation: Option<Arc<TrackPreparation>>,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            loaded: None,
            load: None,
            transport: Transport::for_performance(),
            level: Level::default(),
            gain: 1.0,
            tempo: 0.0,
            tempo_range: TEMPO_RANGE,
            vinyl: false,
            wave_scale: 1.0,
            selected_loop: 0,
            beat_count: 4,
            quantize: true,
            error: None,
        }
    }
}

pub(super) struct Performance {
    pub active: bool,
    pub target: Side,
    channels: [Channel; 2],
    crossfader: f32,
    master: Level,
    sync_master: Option<Side>,
    drag: Option<MixerDrag>,
    filter_click: Option<Side>,
    bending: Option<(Side, Bend)>,
    output_error: Option<String>,
}

impl Default for Performance {
    fn default() -> Self {
        let mut performance = Self {
            active: false,
            target: Side::A,
            channels: std::array::from_fn(|_| Channel::default()),
            crossfader: 0.5,
            master: Level::default(),
            sync_master: None,
            drag: None,
            filter_click: None,
            bending: None,
            output_error: None,
        };
        performance.update_volumes();
        performance
    }
}

fn mix_gains(channel: [f32; 2], crossfader: f32) -> [f32; 2] {
    let position = crossfader.clamp(0.0, 1.0);
    [channel[0] * (1.0 - position), channel[1] * position]
}

fn sorted_preparation(mut preparation: TrackPreparation) -> Arc<TrackPreparation> {
    preparation.grid.sort_by_key(|anchor| anchor.start_us);
    Arc::new(preparation)
}

impl Performance {
    pub fn zoom_wave(&mut self, side: Side, factor: f64) {
        let scale = &mut self.channels[side as usize].wave_scale;
        *scale = (*scale * factor).clamp(1.0 / 16.0, 4.0);
    }

    pub fn wave_audio(&mut self, side: Side) -> Option<WaveDeckAudio<'_>> {
        let channel = &mut self.channels[side as usize];
        Some(WaveDeckAudio {
            audio: &channel.loaded.as_ref()?.audio,
            transport: &mut channel.transport,
            error: &mut channel.error,
        })
    }

    fn manual_speed(&self, side: Side) -> f32 {
        let bend = match self.bending {
            Some((deck, Bend::Slower)) if deck == side => -BEND_RANGE,
            Some((deck, Bend::Faster)) if deck == side => BEND_RANGE,
            _ => 0.0,
        };
        (1.0 + self.channels[side as usize].tempo) * (1.0 + bend)
    }

    fn update_speed(&mut self, side: Side) {
        let speed = self.speed(side);
        self.channels[side as usize].transport.set_speed(speed);
    }

    fn bend(&mut self, side: Side, direction: Bend) {
        if !self.following(side) && self.channels[side as usize].transport.is_playing() {
            self.release_bend();
            self.bending = Some((side, direction));
            self.update_speed(side);
        }
    }

    pub fn release_bend(&mut self) -> bool {
        if let Some((side, _)) = self.bending.take() {
            self.update_speed(side);
            return true;
        }
        false
    }

    pub fn cancel_interaction(&mut self) -> bool {
        self.filter_click = None;
        self.drag.take().is_some() | self.release_bend()
    }

    fn update_volumes(&mut self) {
        let channels = [self.channels[0].gain, self.channels[1].gain];
        for (channel, volume) in self
            .channels
            .iter_mut()
            .zip(mix_gains(channels, self.crossfader))
        {
            channel.transport.set_volume(volume);
        }
    }

    pub fn park(&mut self) {
        self.cancel_interaction();
        self.release_all_sync();
        self.master = Level::default();
        for channel in &mut self.channels {
            channel.transport.park();
            channel.transport.reset_peak();
            channel.level = Level::default();
        }
    }

    pub fn output_failed(&mut self, error: &str) {
        self.park();
        self.output_error = Some(format!("Audio output unavailable: {error}"));
    }

    pub fn tick(&mut self, master_peak: f32) -> bool {
        let now = Instant::now();
        let mut changed = self.master.tick(master_peak, now);
        for channel in &mut self.channels {
            changed |= channel.level.tick(channel.transport.take_peak(), now);
            if let Some(loaded) = &channel.loaded {
                changed |= channel.transport.tick(loaded.audio.frames);
            }
        }
        changed | self.release_stopped_master()
    }

    pub fn row_status(&self, track: TrackId) -> &'static str {
        let assigned = Side::ALL.map(|side| {
            self.channels[side as usize]
                .loaded
                .as_ref()
                .is_some_and(|loaded| loaded.track.id == track)
        });
        match assigned {
            [true, true] => "A + B",
            [true, false] => "Deck A",
            [false, true] => "Deck B",
            [false, false] => "",
        }
    }

    pub fn refresh_preparation(&mut self, id: TrackId, preparation: &TrackPreparation) {
        let mut sorted = None;
        let mut updated = [false; 2];
        for (side, channel) in self.channels.iter_mut().enumerate() {
            if let Some(track) = channel
                .loaded
                .as_mut()
                .filter(|loaded| loaded.track.id == id)
            {
                let current = sorted.get_or_insert_with(|| sorted_preparation(preparation.clone()));
                if matches!(id, TrackId::Catalog(_)) {
                    track.track.bpm = current.grid.first().map(|anchor| anchor.bpm);
                }
                updated[side] = track
                    .preparation
                    .as_ref()
                    .is_none_or(|old| old.grid != current.grid);
                track.preparation = Some(current.clone());
            }
            if let Some(pending) = channel.load.as_mut().filter(|pending| pending.id == id) {
                let current = sorted.get_or_insert_with(|| sorted_preparation(preparation.clone()));
                pending.preparation = Some(current.clone());
            }
        }
        for side in Side::ALL {
            if updated[side as usize] {
                self.update_sync_preparation(side);
            }
        }
    }

    fn set_fader(&mut self, fader: Fader, value: f32) {
        let value = value.clamp(0.0, 1.0);
        match fader {
            Fader::Gain(side) => self.channels[side as usize].gain = value,
            Fader::Crossfader => self.crossfader = value,
            Fader::Eq(side, band) => {
                self.target = side;
                let db = if value < 0.5 {
                    (value - 0.5) * 48.0
                } else {
                    (value - 0.5) * 12.0
                };
                self.channels[side as usize].transport.set_eq(band, db);
                return;
            }
            Fader::Tempo(side) => {
                self.target = side;
                if !self.following(side) {
                    let channel = &mut self.channels[side as usize];
                    channel.tempo = (value * 2.0 - 1.0) * channel.tempo_range;
                    self.update_speed(side);
                }
                return;
            }
        }
        self.update_volumes();
    }
}

impl PreviewDeck {
    pub(super) fn adjust_performance_tempo(&mut self, delta: f32, cx: &mut Context<Self>) {
        if !self.performance.active {
            cx.propagate();
            return;
        }
        let side = self.performance.target;
        if self.performance.following(side) {
            return;
        }
        let channel = &mut self.performance.channels[side as usize];
        if channel.loaded.is_some() {
            channel.tempo =
                (channel.tempo + delta).clamp(-channel.tempo_range, channel.tempo_range);
            self.performance.update_speed(side);
            cx.notify();
        }
    }

    pub(super) fn switch_performance(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.performance.active != enabled {
            self.wave_pointer = None;
            if self.performance.active {
                self.performance.park();
            } else {
                self.transport.park();
            }
            self.performance.cancel_interaction();
            self.performance.active = enabled;
            self.table_focus.focus(window);
            cx.notify();
        }
    }

    pub(super) fn load_performance(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.performance.active {
            return;
        }
        self.performance.target = side;
        let Some(track) = self.selected_track() else {
            cx.notify();
            return;
        };
        let channel = &mut self.performance.channels[side as usize];
        channel.load = None;
        channel.error = None;
        match &track.media {
            Media::Fixture(tone) => {
                let audio = PreviewAudio::fixture(*tone);
                self.accept_performance(side, track, audio, None);
            }
            Media::Unavailable { reason, location } => {
                channel.error = Some(format!("{reason} · {location}"));
            }
            Media::Local(path) => {
                let path = path.clone();
                let catalog = self.library.path.clone();
                let track_id = track.id;
                let task = cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let audio = PreviewAudio::from_file(&path)?;
                            let prep = match track_id {
                                TrackId::Catalog(id) => {
                                    catalog_track_preparation(&catalog, id).map(Some)
                                }
                                TrackId::Fixture(_) => Ok(None),
                            };
                            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((audio, prep))
                        })
                        .await;
                    let _ = view.update(cx, |deck, cx| {
                        let updated = deck.performance.channels[side as usize]
                            .load
                            .take()
                            .and_then(|pending| pending.preparation);
                        match result {
                            Ok((audio, prep)) => match updated.map_or_else(
                                || prep.map(|preparation| preparation.map(sorted_preparation)),
                                |current| Ok(Some(current)),
                            ) {
                                Ok(prep) => deck.accept_performance(side, track, audio, prep),
                                Err(error) => {
                                    deck.accept_performance(side, track, audio, None);
                                    deck.performance.channels[side as usize].error =
                                        Some(format!("Could not read beatgrid: {error}"));
                                }
                            },
                            Err(error) => {
                                deck.performance.channels[side as usize].error =
                                    Some(format!("Could not decode {}: {error}", track.title));
                            }
                        }
                        cx.notify();
                    });
                });
                channel.load = Some(PendingLoad {
                    _task: task,
                    id: track_id,
                    preparation: None,
                });
            }
        }
        cx.notify();
    }

    fn accept_performance(
        &mut self,
        side: Side,
        mut track: TrackRow,
        audio: PreviewAudio,
        preparation: Option<Arc<TrackPreparation>>,
    ) {
        self.clear_wave(WaveDeck::Performance(side));
        self.performance.update_sync_preparation(side);
        if self
            .performance
            .bending
            .is_some_and(|(deck, _)| deck == side)
        {
            self.performance.release_bend();
        }
        let channel = &mut self.performance.channels[side as usize];
        channel.transport.reset();
        channel.level = Level::default();
        channel.selected_loop = 0;
        if let Some(prep) = &preparation {
            track.bpm = prep.grid.first().map(|anchor| anchor.bpm);
        }
        channel.loaded = Some(LoadedTrack {
            track,
            audio,
            preparation,
        });
        channel.error = None;
        self.performance.update_sync_preparation(side);
    }

    pub(super) fn toggle_performance(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.performance.active {
            return;
        }
        self.performance.target = side;
        self.finish_wave_for(WaveDeck::Performance(side));
        let channel = &mut self.performance.channels[side as usize];
        if channel.load.is_some() && !channel.transport.is_playing() {
            cx.notify();
            return;
        }
        if let Some(loaded) = &channel.loaded {
            let result = channel.transport.toggle(&loaded.audio, &mut self.output);
            if result.is_ok() {
                self.performance.output_error = None;
            }
            channel.error = result
                .err()
                .map(|error| format!("Playback failed: {error}"));
            self.performance.release_stopped_master();
        }
        cx.notify();
    }

    fn seek_performance(&mut self, side: Side, fraction: f32, cx: &mut Context<Self>) {
        if !self.performance.active {
            return;
        }
        self.performance.target = side;
        self.finish_wave_for(WaveDeck::Performance(side));
        let channel = &mut self.performance.channels[side as usize];
        if let Some(loaded) = &channel.loaded {
            channel.error = channel
                .transport
                .seek(fraction, &loaded.audio, &mut self.output)
                .err()
                .map(|error| format!("Seek failed: {error}"));
            self.performance.release_stopped_master();
        }
        cx.notify();
    }

    pub(super) fn render_mode_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let drag_region = |region: gpui::Div| {
            region.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
        };
        div()
            .flex_none()
            .h(px(52.0))
            .flex()
            .items_center()
            .px_4()
            .gap_3()
            .child(drag_region(
                div()
                    .when(cfg!(target_os = "macos"), |brand| brand.pl(px(71.0)))
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(Icon::Wave, ACCENT))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Wavebox"),
                    ),
            ))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .p_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(WELL))
                    .child(
                        icon_label("preparation-mode", Icon::Sliders, "Preparation")
                            .h_7()
                            .when(!self.performance.active, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.switch_performance(false, window, cx)
                            })),
                    )
                    .child(
                        icon_label("performance-mode", Icon::Mixer, "Performance")
                            .h_7()
                            .when(self.performance.active, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.switch_performance(true, window, cx)
                            })),
                    ),
            )
            .child(drag_region(
                div()
                    .flex_1()
                    .h_full()
                    .when(cfg!(target_os = "macos"), |spacer| spacer.pr(px(71.0))),
            ))
    }

    pub(super) fn render_performance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .mx_3()
            .rounded_xl()
            .overflow_hidden()
            .bg(glass())
            .border_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px_4()
                    .py_2()
                    .gap_1()
                    .child(self.render_wave_lane(Side::A, cx))
                    .child(self.render_wave_lane(Side::B, cx)),
            )
            .child(
                div()
                    .flex()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(self.render_channel(Side::A, cx))
                    .child(div().w(px(1.0)).bg(rgb(LINE)))
                    .child(self.render_channel(Side::B, cx)),
            )
            .child(
                div()
                    .h_10()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .gap_4()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_xs().text_color(rgb(MUTED)).child("Crossfader"))
                            .child(div().text_xs().text_color(rgb(MUTED)).child("A"))
                            .child(div().max_w(px(230.0)).flex_1().min_w_0().child(
                                self.mixer_slider(
                                    Fader::Crossfader,
                                    self.performance.crossfader,
                                    cx,
                                ),
                            ))
                            .child(div().text_xs().text_color(rgb(MUTED)).child("B")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .max_w(px(360.0))
                            .min_w_0()
                            .child(self.performance.master.render("Master", true)),
                    ),
            )
            .when_some(self.performance.output_error.clone(), |panel, error| {
                panel.child(
                    div()
                        .px_4()
                        .pb_1()
                        .text_xs()
                        .text_color(rgb(WARNING))
                        .child(error),
                )
            })
    }

    fn render_wave_lane(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let mut lane = div().flex().items_center().h(px(48.0)).gap_2().child(
            div()
                .w_5()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(match side {
                    Side::A => "A",
                    Side::B => "B",
                }),
        );
        let surface = div()
            .h_full()
            .flex_1()
            .min_w_0()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL));
        if let Some(loaded) = &channel.loaded {
            let audio = &loaded.audio;
            let center = audio.duration_at(channel.transport.frame()).as_secs_f64() * 1_000_000.0;
            let duration = audio.duration_at(audio.frames);
            let timeline = Timeline::new(
                center,
                duration.as_secs_f64() * 1_000_000.0,
                self.performance.speed(side),
                channel.wave_scale,
            );
            let motion = if channel.vinyl {
                WaveMotion::Scratch
            } else {
                WaveMotion::Scrub
            };
            let peaks = audio.waveform.clone();
            let preparation = loaded.preparation.clone();
            let active_loop = channel.transport.loop_frames().map(|range| {
                (
                    range.start as f64 / audio.frames as f64,
                    range.end as f64 / audio.frames as f64,
                )
            });
            let entity = cx.weak_entity();
            let color = match side {
                Side::A => 0xe3e3e5,
                Side::B => 0x9c9ca3,
            };

            lane = lane.child(
                surface
                    .cursor_grab()
                    .when(
                        self.waveform_grabbed(WaveDeck::Performance(side)),
                        |surface| surface.cursor_grabbing(),
                    )
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let (grid, marks) =
                                    preparation.as_ref().map_or((&[][..], &[][..]), |prep| {
                                        (prep.grid.as_slice(), prep.marks.as_slice())
                                    });
                                paint_timeline(window, bounds, timeline, &peaks, grid, color);
                                paint_marks(
                                    bounds,
                                    marks,
                                    duration.as_micros(),
                                    timeline.track_range(),
                                    active_loop,
                                    window,
                                );
                                bind_wave_pointer(
                                    window,
                                    entity,
                                    bounds,
                                    WaveDeck::Performance(side),
                                    timeline.track_range(),
                                    motion,
                                );
                            },
                        )
                        .size_full(),
                    ),
            );
        } else {
            lane = lane.child(
                surface
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(if channel.load.is_some() {
                        "Loading track…"
                    } else {
                        "Load a track"
                    }),
            );
        }
        lane
    }

    fn render_channel(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let target = self.performance.target == side;
        let mut title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                header_button("choose-deck", side.deck())
                    .px_0()
                    .text_color(rgb(if target { ACCENT } else { MUTED }))
                    .on_click(cx.listener(move |deck, _, window, cx| {
                        deck.performance.target = side;
                        deck.table_focus.focus(window);
                        cx.notify();
                    })),
            )
            .child(
                div().min_w_0().flex_1().truncate().text_sm().child(
                    channel
                        .loaded
                        .as_ref()
                        .map_or("".into(), |loaded| loaded.track.title.clone()),
                ),
            );
        let panel = div()
            .id(side.deck())
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .py_2();
        let Some(loaded) = &channel.loaded else {
            return panel
                .child(title)
                .when_some(channel.error.clone(), |panel, error| {
                    panel.child(
                        div()
                            .text_xs()
                            .text_color(rgb(WARNING))
                            .truncate()
                            .child(error),
                    )
                });
        };
        let playing = channel.transport.is_playing();
        let following = self.performance.following(side);
        let key_locked = channel.transport.key_locked();
        let speed = self.performance.speed(side);
        let tempo = if following {
            speed - 1.0
        } else {
            channel.tempo
        };
        let can_play = channel.load.is_none() || playing;
        let audio = &loaded.audio;
        let position = audio.duration_at(channel.transport.frame());
        let bpm = loaded
            .preparation
            .as_ref()
            .and_then(|prep| bpm_at(&prep.grid, position.as_micros() as i64))
            .or(loaded.track.bpm)
            .map(|bpm| bpm * f64::from(speed));
        title = title.child(self.render_sync_controls(side, cx)).child(
            div()
                .text_sm()
                .font_family("Menlo")
                .text_color(rgb(ACCENT))
                .child(bpm.map_or_else(|| "— BPM".to_owned(), |bpm| format!("{bpm:.2} BPM"))),
        );
        panel
            .child(title)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        play_button("play-deck", playing)
                            .when(!can_play, |button| button.opacity(0.5))
                            .on_click(
                                cx.listener(move |deck, _, _, cx| {
                                    deck.toggle_performance(side, cx)
                                }),
                            ),
                    )
                    .child(
                        icon_button("start-deck", Icon::Start, "Go to start").on_click(
                            cx.listener(move |deck, _, _, cx| deck.seek_performance(side, 0.0, cx)),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_family("Menlo")
                            .text_color(rgb(MUTED))
                            .child(format!(
                                "{} / {}",
                                clock(position, true),
                                clock(audio.duration_at(audio.frames), false)
                            )),
                    )
                    .child(
                        icon_button("vinyl-mode", Icon::Disc, "Vinyl mode")
                            .when(channel.vinyl, |button| {
                                button.bg(rgb(SELECTED)).border_1().border_color(rgb(MUTED))
                            })
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.finish_wave_for(WaveDeck::Performance(side));
                                let channel = &mut deck.performance.channels[side as usize];
                                channel.vinyl = !channel.vinyl;
                                cx.notify();
                            })),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child("Gain"))
                    .child(div().w(px(64.0)).child(self.mixer_slider(
                        Fader::Gain(side),
                        channel.gain,
                        cx,
                    ))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .when(following, |label| label.opacity(0.6))
                            .child(format!("Tempo {:+.2}%", tempo * 100.0)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(following, |slider| slider.opacity(0.6))
                            .child(self.mixer_slider(
                                Fader::Tempo(side),
                                ((tempo / channel.tempo_range + 1.0) / 2.0).clamp(0.0, 1.0),
                                cx,
                            )),
                    )
                    .child(
                        icon_button("reset-tempo", Icon::Reset, "Reset tempo")
                            .when(following, |button| button.opacity(0.6).cursor_default())
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                if deck.performance.active {
                                    deck.performance.reset_tempo(side);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        header_button("key-lock", "Key Lock")
                            .h_6()
                            .px_1()
                            .text_xs()
                            .when(key_locked, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(move |deck, _, window, cx| {
                                deck.table_focus.focus(window);
                                deck.performance.target = side;
                                let transport =
                                    &mut deck.performance.channels[side as usize].transport;
                                transport.set_key_lock(!transport.key_locked());
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .px_1()
                            .text_color(rgb(MUTED))
                            .when(following, |label| label.opacity(0.6))
                            .child("Bend"),
                    )
                    .child(self.bend_button(side, Bend::Slower, cx))
                    .child(self.bend_button(side, Bend::Faster, cx)),
            )
            .child(self.render_eq(side, channel, cx))
            .child(channel.level.render("Channel", false))
            .child(self.render_beat_controls(side, loaded, cx))
            .child(self.render_performance_marks(side, loaded, cx))
            .when(channel.load.is_some(), |panel| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Loading new track…"),
                )
            })
            .when_some(channel.error.clone(), |panel, error| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(WARNING))
                        .truncate()
                        .child(error),
                )
            })
    }

    fn render_eq(&self, side: Side, channel: &Channel, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_3()
            .rounded_md()
            .bg(rgb(WELL))
            .px_2()
            .pt_1()
            .children(EqBand::ALL.into_iter().map(|band| {
                let db = channel.transport.eq(band);
                let value = 0.5 + if db < 0.0 { db / 48.0 } else { db / 12.0 };
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(div().text_color(rgb(MUTED)).child(band.label()))
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_color(rgb(if db == 0.0 { MUTED } else { FOREGROUND }))
                                    .child(if db == 0.0 {
                                        "0".to_owned()
                                    } else {
                                        format!("{db:+.0}")
                                    }),
                            ),
                    )
                    .child(self.mixer_slider(Fader::Eq(side, band), value, cx))
            }))
            .child(
                icon_button("reset-eq", Icon::Reset, "Reset EQ").on_click(cx.listener(
                    move |deck, _, _, cx| {
                        deck.performance.target = side;
                        let transport = &deck.performance.channels[side as usize].transport;
                        for band in EqBand::ALL {
                            transport.set_eq(band, 0.0);
                        }
                        cx.notify();
                    },
                )),
            )
            .child(self.render_filter(side, channel.transport.filter(), cx))
    }

    fn bend_button(&self, side: Side, direction: Bend, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, glyph, label) = match direction {
            Bend::Slower => ("bend-slower", Icon::Minus, "Hold to bend slower"),
            Bend::Faster => ("bend-faster", Icon::Plus, "Hold to bend faster"),
        };
        icon_button(id, glyph, label)
            .w_6()
            .when(self.performance.following(side), |button| {
                button.opacity(0.6).cursor_default()
            })
            .when(
                self.performance.bending == Some((side, direction)),
                |button| button.bg(rgb(SELECTED)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |deck, _, _, cx| {
                    if deck.performance.active {
                        deck.performance.target = side;
                        deck.performance.bend(side, direction);
                        cx.notify();
                    }
                }),
            )
    }

    fn mixer_slider(&self, fader: Fader, value: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.weak_entity();
        div().cursor_ew_resize().h(px(26.0)).w_full().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let left = bounds.left() + px(6.0);
                    let width = (bounds.size.width - px(12.0)).max(px(1.0));
                    let position = move |x: Pixels| (x - left) / width;
                    let y = bounds.top() + bounds.size.height / 2.0;
                    window.paint_quad(fill(
                        Bounds::new(point(left, y - px(1.0)), size(width, px(2.0))),
                        rgb(0x66666a),
                    ));
                    if matches!(fader, Fader::Eq(_, _)) {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(left + width / 2.0, y - px(4.0)),
                                size(px(1.0), px(8.0)),
                            ),
                            rgb(MUTED),
                        ));
                    }
                    window.paint_quad(fill(
                        Bounds::new(
                            point(left + width * value - px(3.0), y - px(6.0)),
                            size(px(6.0), px(12.0)),
                        ),
                        rgb(FOREGROUND),
                    ));
                    let on_press = entity.clone();
                    let on_move = entity.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && bounds.contains(&event.position)
                        {
                            let _ = on_press.update(cx, |deck, cx| {
                                if deck.performance.active
                                    && !matches!(fader, Fader::Tempo(side) if deck.performance.following(side))
                                {
                                    deck.performance.drag = Some(MixerDrag::Slider(fader));
                                    deck.performance
                                        .set_fader(fader, position(event.position.x));
                                    cx.notify();
                                }
                            });
                        }
                    });
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.dragging() {
                            let _ = on_move.update(cx, |deck, cx| {
                                if deck.performance.drag == Some(MixerDrag::Slider(fader)) {
                                    deck.performance
                                        .set_fader(fader, position(event.position.x));
                                    cx.notify();
                                }
                            });
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            let _ = entity.update(cx, |deck, cx| {
                                if deck.performance.drag == Some(MixerDrag::Slider(fader)) {
                                    deck.performance
                                        .set_fader(fader, position(event.position.x));
                                    deck.performance.drag = None;
                                    cx.notify();
                                }
                            });
                        }
                    });
                },
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_zoom_is_local_to_the_hovered_deck_and_clamped() {
        let mut performance = Performance::default();
        performance.zoom_wave(Side::B, 0.5);
        assert_eq!(performance.channels[0].wave_scale, 1.0);
        assert_eq!(performance.channels[1].wave_scale, 0.5);
        performance.zoom_wave(Side::B, 0.001);
        assert_eq!(performance.channels[1].wave_scale, 1.0 / 16.0);
        performance.zoom_wave(Side::B, 1_000.0);
        assert_eq!(performance.channels[1].wave_scale, 4.0);
    }

    #[test]
    fn preparation_updates_the_loaded_and_pending_deck_for_the_same_track() {
        let mut performance = Performance::default();
        let id = TrackId::Catalog(7);
        let mut track = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[0]);
        track.id = id;
        performance.channels[0].loaded = Some(LoadedTrack {
            track,
            audio: PreviewAudio::fixture(110),
            preparation: None,
        });
        performance.channels[1].load = Some(PendingLoad {
            _task: Task::ready(()),
            id,
            preparation: None,
        });
        let saved = TrackPreparation {
            grid: vec![
                crate::GridAnchor {
                    start_us: 500_000,
                    bpm: 124.0,
                    meter: "4/4".into(),
                    beat: 2,
                },
                crate::GridAnchor {
                    start_us: 0,
                    bpm: 120.0,
                    meter: "4/4".into(),
                    beat: 1,
                },
            ],
            ..TrackPreparation::default()
        };
        performance.refresh_preparation(id, &saved);
        let loaded = performance.channels[0].loaded.as_ref().unwrap();
        let pending = performance.channels[1].load.as_ref().unwrap();
        assert_eq!(loaded.track.bpm, Some(120.0));
        assert_eq!(loaded.preparation, pending.preparation);
    }

    #[test]
    fn crossfader_applies_each_channel_gain_at_both_ends_and_center() {
        assert_eq!(mix_gains([1.0, 0.75], 0.0), [1.0, 0.0]);
        assert_eq!(mix_gains([1.0, 0.75], 0.5), [0.5, 0.375]);
        assert_eq!(mix_gains([1.0, 0.75], 1.0), [0.0, 0.75]);
    }
}
