mod audio;

use std::cell::Cell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Application, Bounds, Context, DispatchPhase, FocusHandle, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, Pixels, TitlebarOptions, Window, WindowBounds, WindowOptions,
    actions, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use crate::fixture::SAMPLE_RATE;
use audio::{PreviewTrack, Transport, tracks};

const BACKGROUND: u32 = 0x141719;
const SURFACE: u32 = 0x191e21;
const LINE: u32 = 0x2a3136;
const FOREGROUND: u32 = 0xf0f1ec;
const MUTED: u32 = 0xa2adb0;
const ACCENT: u32 = 0xbaf4a5;

actions!(preview, [TogglePlayback, Quit]);

/// Open the Wavebox preview deck for the built-in fixture tracks.
pub fn run_preview_deck() -> ExitCode {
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
                let deck = cx.new(PreviewDeck::new);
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

struct PreviewDeck {
    tracks: [PreviewTrack; 3],
    selected: usize,
    transport: Transport,
    focus: FocusHandle,
    error: Option<String>,
}

impl PreviewDeck {
    fn new(cx: &mut Context<Self>) -> Self {
        let deck = Self {
            tracks: tracks(),
            selected: 0,
            transport: Transport::default(),
            focus: cx.focus_handle(),
            error: None,
        };
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                if view
                    .update(cx, |deck, cx| {
                        match deck
                            .transport
                            .tick(deck.tracks[deck.selected].samples.len())
                        {
                            Ok(true) => cx.notify(),
                            Ok(false) => {}
                            Err(error) => {
                                deck.error = Some(format!("Audio output unavailable: {error}"));
                                cx.notify();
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
        self.error = self
            .transport
            .toggle(&self.tracks[self.selected].samples)
            .err()
            .map(|error| format!("Audio output unavailable: {error}"));
        cx.notify();
    }

    fn seek(&mut self, fraction: f32, cx: &mut Context<Self>) {
        if let Err(error) = self
            .transport
            .seek(fraction, &self.tracks[self.selected].samples)
        {
            self.error = Some(format!("Audio output unavailable: {error}"));
        }
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected != index {
            self.selected = index;
            self.transport.stop_at(0);
            cx.notify();
        }
    }

    fn waveform(&self, waveform: Arc<[f32]>, played: f32, cx: &Context<Self>) -> impl IntoElement {
        let entity = cx.weak_entity();
        div()
            .flex_1()
            .min_h(px(112.0))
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
}

impl Render for PreviewDeck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let track = &self.tracks[self.selected];
        let frames = track.samples.len();
        let frame = self.transport.frame(frames);
        let playing = self.transport.is_playing();
        let transport = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .id("play-pause")
                    .flex()
                    .items_center()
                    .justify_center()
                    .h_9()
                    .w(px(96.0))
                    .rounded_sm()
                    .bg(rgb(ACCENT))
                    .text_color(rgb(BACKGROUND))
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|element| element.bg(rgb(0xcdfabd)))
                    .active(|element| element.bg(rgb(0xa5da92)))
                    .cursor_pointer()
                    .child(if playing { "Ⅱ  Pause" } else { "▶  Play" })
                    .on_click(cx.listener(|deck, _, _, cx| deck.toggle(cx))),
            )
            .child(
                div()
                    .id("to-start")
                    .flex()
                    .items_center()
                    .h_9()
                    .px_3()
                    .cursor_pointer()
                    .rounded_sm()
                    .text_color(rgb(MUTED))
                    .hover(|element| element.bg(rgb(SURFACE)).text_color(rgb(FOREGROUND)))
                    .child("To start")
                    .on_click(cx.listener(|deck, _, _, cx| deck.seek(0.0, cx))),
            )
            .when_some(self.error.clone(), |bar, error| {
                bar.child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(rgb(0xf0b69e))
                        .truncate()
                        .child(error),
                )
            });
        let track_rows = self.tracks.iter().enumerate().map(|(index, track)| {
            let selected = self.selected == index;
            div()
                .id(("track", index))
                .flex()
                .items_center()
                .h(px(41.0))
                .pl_3()
                .pr_2()
                .border_b_1()
                .border_color(rgb(LINE))
                .cursor_pointer()
                .when(selected, |row| row.bg(rgb(0x222f28)))
                .hover(|row| row.bg(rgb(if selected { 0x29392f } else { SURFACE })))
                .child(
                    div()
                        .flex_1()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if selected { ACCENT } else { FOREGROUND }))
                        .child(track.title),
                )
                .child(div().w(px(72.0)).text_color(rgb(MUTED)).child("120"))
                .child(
                    div()
                        .w(px(64.0))
                        .text_color(rgb(MUTED))
                        .child(clock(track.samples.len(), false)),
                )
                .on_click(cx.listener(move |deck, _, _, cx| deck.select(index, cx)))
        });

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
                    .px_7()
                    .h_12()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Preparation"),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px_7()
                    .py_5()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .justify_between()
                            .gap_4()
                            .child(
                                div()
                                    .text_size(px(36.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(track.title),
                            )
                            .child(
                                div()
                                    .pb_1()
                                    .font_family("Menlo")
                                    .text_sm()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().text_color(rgb(ACCENT)).child(clock(frame, true)))
                                    .child(
                                        div()
                                            .text_color(rgb(MUTED))
                                            .child(format!("/ {}", clock(frames, false))),
                                    ),
                            ),
                    )
                    .child(self.waveform(track.waveform.clone(), frame as f32 / frames as f32, cx))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .children((0..=4).map(|index| clock(index * frames / 4, false))),
                    )
                    .child(transport),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .px_7()
                    .pt_4()
                    .pb_6()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .mb_2()
                            .child("Fixture tracks"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h_7()
                            .pl_3()
                            .pr_2()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .child(div().flex_1().child("Title"))
                            .child(div().w(px(72.0)).child("BPM"))
                            .child(div().w(px(64.0)).child("Length")),
                    )
                    .children(track_rows),
            )
    }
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

fn clock(frames: usize, fractional: bool) -> String {
    let millis = frames as u64 * 1_000 / u64::from(SAMPLE_RATE);
    let minutes = millis / 60_000;
    let seconds = millis / 1_000 % 60;
    if fractional {
        format!("{minutes}:{seconds:02}.{:03}", millis % 1_000)
    } else {
        format!("{minutes}:{seconds:02}")
    }
}
