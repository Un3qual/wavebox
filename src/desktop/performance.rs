use gpui::{
    Bounds, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Task, Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use super::{
    ACCENT, LINE, LoadedTrack, MUTED, Media, PreviewDeck, SURFACE, TrackId, TrackRow, WARNING,
    audio::{PreviewAudio, Transport},
    clock, header_button, paint_waveform,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Side {
    #[default]
    A,
    B,
}

impl Side {
    const ALL: [Self; 2] = [Self::A, Self::B];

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
    Crossfader,
}

struct Channel {
    loaded: Option<LoadedTrack>,
    load: Option<Task<()>>,
    transport: Transport,
    gain: f32,
    error: Option<String>,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            loaded: None,
            load: None,
            transport: Transport::default(),
            gain: 1.0,
            error: None,
        }
    }
}

pub(super) struct Performance {
    pub active: bool,
    pub target: Side,
    channels: [Channel; 2],
    crossfader: f32,
    drag: Option<Fader>,
    output_error: Option<String>,
}

impl Default for Performance {
    fn default() -> Self {
        let mut performance = Self {
            active: false,
            target: Side::A,
            channels: std::array::from_fn(|_| Channel::default()),
            crossfader: 0.5,
            drag: None,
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

impl Performance {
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
        for channel in &mut self.channels {
            if let Some(loaded) = &channel.loaded {
                channel.transport.park(&loaded.audio);
            }
        }
    }

    pub fn output_failed(&mut self, error: &str) {
        self.park();
        self.output_error = Some(format!("Audio output unavailable: {error}"));
    }

    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        for channel in &mut self.channels {
            if let Some(loaded) = &channel.loaded {
                changed |= channel.transport.tick(loaded.audio.frames);
            }
        }
        changed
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

    fn set_fader(&mut self, fader: Fader, value: f32) {
        let value = value.clamp(0.0, 1.0);
        match fader {
            Fader::Gain(side) => self.channels[side as usize].gain = value,
            Fader::Crossfader => self.crossfader = value,
        }
        self.update_volumes();
    }
}

impl PreviewDeck {
    pub(super) fn switch_performance(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.performance.active != enabled {
            if self.performance.active {
                self.performance.park();
            } else if let Some(loaded) = &self.loaded {
                self.transport.park(&loaded.audio);
            }
            self.performance.drag = None;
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
                self.accept_performance(side, track, audio);
            }
            Media::Unavailable { reason, location } => {
                channel.error = Some(format!("{reason} · {location}"));
            }
            Media::Local(path) => {
                let path = path.clone();
                channel.load = Some(cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { PreviewAudio::from_file(&path) })
                        .await;
                    let _ = view.update(cx, |deck, cx| {
                        deck.performance.channels[side as usize].load = None;
                        match result {
                            Ok(audio) => deck.accept_performance(side, track, audio),
                            Err(error) => {
                                deck.performance.channels[side as usize].error =
                                    Some(format!("Could not decode {}: {error}", track.title));
                            }
                        }
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }

    fn accept_performance(&mut self, side: Side, track: TrackRow, audio: PreviewAudio) {
        let channel = &mut self.performance.channels[side as usize];
        channel.transport.reset();
        channel.loaded = Some(LoadedTrack {
            track,
            audio,
            preparation: None,
        });
        channel.error = None;
    }

    pub(super) fn toggle_performance(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.performance.active {
            return;
        }
        self.performance.target = side;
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
        }
        cx.notify();
    }

    fn seek_performance(&mut self, side: Side, fraction: f32, cx: &mut Context<Self>) {
        if !self.performance.active {
            return;
        }
        self.performance.target = side;
        let channel = &mut self.performance.channels[side as usize];
        if let Some(loaded) = &channel.loaded {
            channel.error = channel
                .transport
                .seek(fraction, &loaded.audio, &mut self.output)
                .err()
                .map(|error| format!("Seek failed: {error}"));
        }
        cx.notify();
    }

    pub(super) fn render_mode_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .h_9()
            .flex()
            .items_center()
            .px_4()
            .gap_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                header_button("preparation-mode", "Preparation")
                    .when(!self.performance.active, |button| {
                        button.text_color(rgb(ACCENT))
                    })
                    .on_click(cx.listener(|deck, _, window, cx| {
                        deck.switch_performance(false, window, cx)
                    })),
            )
            .child(
                header_button("performance-mode", "Performance")
                    .when(self.performance.active, |button| {
                        button.text_color(rgb(ACCENT))
                    })
                    .on_click(
                        cx.listener(|deck, _, window, cx| {
                            deck.switch_performance(true, window, cx)
                        }),
                    ),
            )
    }

    pub(super) fn render_performance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(0x171c1e))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .h(px(190.0))
                    .child(self.render_channel(Side::A, cx))
                    .child(div().w(px(1.0)).bg(rgb(LINE)))
                    .child(self.render_channel(Side::B, cx)),
            )
            .child(
                div()
                    .h_12()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(div().text_xs().text_color(rgb(MUTED)).child("A"))
                    .child(div().w(px(210.0)).child(self.mixer_slider(
                        Fader::Crossfader,
                        self.performance.crossfader,
                        cx,
                    )))
                    .child(div().text_xs().text_color(rgb(MUTED)).child("B")),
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

    fn render_channel(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let target = self.performance.target == side;
        let mut panel = div()
            .id(side.deck())
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2()
            .child(
                div()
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
                        div().min_w_0().flex_1().truncate().child(
                            channel
                                .loaded
                                .as_ref()
                                .map_or("".into(), |loaded| loaded.track.title.clone()),
                        ),
                    ),
            );
        if let Some(loaded) = &channel.loaded {
            let audio = &loaded.audio;
            let frame = channel.transport.frame(audio.frames, audio.sample_rate);
            let played = frame as f32 / audio.frames as f32;
            let waveform = audio.waveform.clone();
            let playing = channel.transport.is_playing();
            let can_play = channel.load.is_none() || playing;
            let play_label = if playing { "Pause" } else { "Play" };
            let entity = cx.weak_entity();
            panel = panel
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .bg(rgb(SURFACE))
                        .cursor_pointer()
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, _| {
                                    paint_waveform(bounds, &waveform, played, window);
                                    window.on_mouse_event(
                                        move |event: &MouseDownEvent, phase, _, cx| {
                                            if phase == DispatchPhase::Bubble
                                                && event.button == MouseButton::Left
                                                && bounds.contains(&event.position)
                                                && bounds.size.width > px(0.0)
                                            {
                                                let fraction = (event.position.x - bounds.left())
                                                    / bounds.size.width;
                                                let _ = entity.update(cx, |deck, cx| {
                                                    deck.seek_performance(side, fraction, cx)
                                                });
                                            }
                                        },
                                    );
                                },
                            )
                            .size_full(),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            header_button("play-deck", play_label)
                                .text_color(rgb(if can_play { ACCENT } else { MUTED }))
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.toggle_performance(side, cx)
                                })),
                        )
                        .child(header_button("start-deck", "To start").on_click(
                            cx.listener(move |deck, _, _, cx| deck.seek_performance(side, 0.0, cx)),
                        ))
                        .child(
                            div()
                                .text_xs()
                                .font_family("Menlo")
                                .text_color(rgb(MUTED))
                                .child(format!(
                                    "{} / {}",
                                    clock(audio.duration_at(frame), true),
                                    clock(audio.duration_at(audio.frames), false)
                                )),
                        )
                        .child(div().flex_1())
                        .child(div().text_xs().text_color(rgb(MUTED)).child("Gain"))
                        .child(div().w(px(80.0)).child(self.mixer_slider(
                            Fader::Gain(side),
                            channel.gain,
                            cx,
                        ))),
                );
        } else {
            panel = panel.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(SURFACE))
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(if channel.load.is_some() {
                        "Loading track…"
                    } else {
                        "Load a track"
                    }),
            );
        }
        panel
            .when(
                channel.load.is_some() && channel.loaded.is_some(),
                |panel| {
                    panel.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("Loading new track…"),
                    )
                },
            )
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
                        rgb(MUTED),
                    ));
                    window.paint_quad(fill(
                        Bounds::new(
                            point(left + width * value - px(5.0), y - px(6.0)),
                            size(px(10.0), px(12.0)),
                        ),
                        rgb(ACCENT),
                    ));
                    let on_press = entity.clone();
                    let on_move = entity.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && bounds.contains(&event.position)
                        {
                            let _ = on_press.update(cx, |deck, cx| {
                                if deck.performance.active {
                                    deck.performance.drag = Some(fader);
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
                                if deck.performance.drag == Some(fader) {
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
                                if deck.performance.drag == Some(fader) {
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
    fn crossfader_applies_each_channel_gain_at_both_ends_and_center() {
        assert_eq!(mix_gains([1.0, 0.75], 0.0), [1.0, 0.0]);
        assert_eq!(mix_gains([1.0, 0.75], 0.5), [0.5, 0.375]);
        assert_eq!(mix_gains([1.0, 0.75], 1.0), [0.0, 0.75]);
    }
}
