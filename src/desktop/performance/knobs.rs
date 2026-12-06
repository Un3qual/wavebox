use gpui::{
    Bounds, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use super::{MixerDrag, Performance, Side};
use crate::desktop::{
    FOREGROUND, LINE, MUTED, PreviewDeck, SELECTED, SURFACE,
    audio::{ColorKind, EqBand},
    header_button,
    style::ControlHint,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Knob {
    Trim(Side),
    Eq(Side, EqBand),
    Filter(Side),
}

impl Knob {
    fn side(self) -> Side {
        match self {
            Self::Trim(side) | Self::Eq(side, _) | Self::Filter(side) => side,
        }
    }
}

fn eq_range(value: f32) -> f32 {
    if value < 0.0 { 24.0 } else { 6.0 }
}

impl Performance {
    fn knob_position(&self, knob: Knob) -> f32 {
        let channel = &self.channels[knob.side() as usize];
        match knob {
            Knob::Trim(_) => channel.trim_db / 12.0,
            Knob::Eq(_, band) => {
                let db = channel.deck.transport.eq(band);
                db / eq_range(db)
            }
            Knob::Filter(_) => channel.deck.transport.filter(),
        }
    }

    fn set_knob(&mut self, knob: Knob, position: f32) {
        let channel = &mut self.channels[knob.side() as usize];
        match knob {
            Knob::Trim(_) => {
                channel.trim_db = position * 12.0;
                channel.apply_auto_gain(self.auto_gain);
            }
            Knob::Eq(_, band) => channel
                .deck
                .transport
                .set_eq(band, position * eq_range(position)),
            Knob::Filter(_) => channel.deck.transport.set_filter(position),
        }
    }
}

fn dragged_position(position: f32, distance: Pixels) -> f32 {
    let position = (position + distance / px(96.0)).clamp(-1.0, 1.0);
    if position.abs() < 0.035 {
        0.0
    } else {
        position
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct KnobDrag {
    knob: Knob,
    start: Point<Pixels>,
    position: f32,
    reset_on_click: Option<bool>,
}

impl KnobDrag {
    fn move_to(&mut self, point: Point<Pixels>) -> Option<f32> {
        let distance = point - self.start;
        if f32::from(distance.x).abs() > 3.0 || f32::from(distance.y).abs() > 3.0 {
            self.reset_on_click = None;
        }
        let turn = if matches!(self.knob, Knob::Filter(_)) {
            distance.x
        } else {
            -distance.y
        };
        self.reset_on_click
            .is_none()
            .then(|| dragged_position(self.position, turn))
    }
}

impl PreviewDeck {
    pub(super) fn render_filter(
        &self,
        side: Side,
        position: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let color = self.performance.channels[side as usize]
            .deck
            .transport
            .color_kind();
        let (label, left, right, hint) = match color {
            ColorKind::Filter => (
                "Filter",
                "LP",
                "HP",
                "Drag left for low-pass, right for high-pass. Double-click to bypass.",
            ),
            ColorKind::Crush => (
                "Crush",
                "Rate",
                "Bits",
                "Drag left to lower the sample rate, right to reduce bit depth. Double-click to bypass.",
            ),
            ColorKind::Noise => (
                "Noise",
                "Dark",
                "Hi",
                "Drag left for dark noise or right for bright noise. Double-click to bypass.",
            ),
            ColorKind::DubEcho => (
                "Dub Echo",
                "Dark",
                "Hi",
                "Drag left for darker echo or right for brighter echo. Double-click to bypass.",
            ),
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .child(
                header_button("channel-color-kind", label)
                    .h(px(16.0))
                    .px_2()
                    .text_xs()
                    .tooltip(|_, cx| cx.new(|_| ControlHint("Cycle Sound Color FX")).into())
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        deck.performance.channels[side as usize]
                            .deck
                            .transport
                            .set_color_kind(color.next());
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if position < 0.0 { FOREGROUND } else { MUTED }))
                            .child(left),
                    )
                    .child(self.render_rotary(Knob::Filter(side), hint, cx))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if position > 0.0 { FOREGROUND } else { MUTED }))
                            .child(right),
                    ),
            )
    }

    pub(super) fn render_mixer_knob(
        &self,
        knob: Knob,
        label: &'static str,
        db: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .text_size(px(11.0))
            .child(
                div()
                    .w(px(23.0))
                    .flex_none()
                    .whitespace_nowrap()
                    .text_color(rgb(MUTED))
                    .child(label),
            )
            .child(self.render_rotary(knob, "Drag up or down. Double-click to reset to 0 dB.", cx))
            .child(
                div()
                    .w(px(23.0))
                    .flex_none()
                    .font_family("Menlo")
                    .text_right()
                    .text_color(rgb(if db == 0.0 { MUTED } else { FOREGROUND }))
                    .child(if db.round() == 0.0 {
                        "0".to_owned()
                    } else {
                        format!("{db:+.0}")
                    }),
            )
    }

    fn render_rotary(
        &self,
        knob: Knob,
        hint: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.weak_entity();
        let position = self.performance.knob_position(knob);
        let horizontal = matches!(knob, Knob::Filter(_));
        let (diameter, radius, dot) = if horizontal {
            (px(28.0), px(8.0), px(4.0))
        } else {
            (px(22.0), px(6.0), px(3.0))
        };
        let id = match knob {
            Knob::Filter(_) => ("channel-filter", 0),
            Knob::Trim(_) => ("channel-trim", 0),
            Knob::Eq(_, band) => ("channel-eq", band as usize),
        };
        div()
            .id(id)
            .size(diameter)
            .flex_none()
            .rounded_full()
            .bg(rgb(if position == 0.0 { SURFACE } else { SELECTED }))
            .border_1()
            .border_color(rgb(if position == 0.0 { LINE } else { MUTED }))
            .when(horizontal, |knob| knob.cursor_ew_resize())
            .when(!horizontal, |knob| knob.cursor_ns_resize())
            .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let (sin, cos) = (position * 135.0_f32.to_radians()).sin_cos();
                        let center = bounds.center();
                        let indicator = point(
                            center.x + radius * sin - dot / 2.0,
                            center.y - radius * cos - dot / 2.0,
                        );
                        window.paint_quad(
                            fill(Bounds::new(indicator, size(dot, dot)), rgb(FOREGROUND))
                                .corner_radii(dot / 2.0),
                        );

                        let press = entity.clone();
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                            {
                                let _ = press.update(cx, |deck, cx| {
                                    if !deck.performance.active {
                                        return;
                                    }
                                    deck.main.focus.focus(window, cx);
                                    deck.performance.target = knob.side();
                                    // A press after a drag can still have a double-click count.
                                    let reset = deck.performance.knob_click.take() == Some(knob)
                                        && event.click_count > 1;
                                    deck.performance.drag = Some(MixerDrag::Knob(KnobDrag {
                                        knob,
                                        start: event.position,
                                        position: deck.performance.knob_position(knob),
                                        reset_on_click: Some(reset),
                                    }));
                                    cx.notify();
                                });
                            }
                        });

                        let dragging = entity.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && event.dragging() {
                                let _ = dragging.update(cx, |deck, cx| {
                                    deck.move_knob(knob, event.position, false, cx);
                                });
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                                let _ = entity.update(cx, |deck, cx| {
                                    deck.move_knob(knob, event.position, true, cx);
                                });
                            }
                        });
                    },
                )
                .size_full(),
            )
    }

    fn move_knob(
        &mut self,
        knob: Knob,
        pointer: Point<Pixels>,
        released: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(MixerDrag::Knob(drag)) = &mut self.performance.drag else {
            return;
        };
        if drag.knob != knob {
            return;
        }

        let position = drag.move_to(pointer);
        let click = drag.reset_on_click;
        if released {
            self.performance.knob_click = (click == Some(false)).then_some(knob);
            self.performance.drag = None;
        }
        let position = if released && click == Some(true) {
            Some(0.0)
        } else {
            position
        };
        if let Some(position) = position {
            self.performance.set_knob(knob, position);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_knobs_use_vertical_drag_and_keep_their_decibel_ranges() {
        let mut performance = Performance::default();
        let high = Knob::Eq(Side::A, EqBand::High);
        let trim = Knob::Trim(Side::B);
        let start = point(px(100.0), px(100.0));
        let mut drag = KnobDrag {
            knob: high,
            start,
            position: 0.0,
            reset_on_click: Some(false),
        };

        assert_eq!(drag.move_to(start), None);
        performance.set_knob(high, drag.move_to(point(px(100.0), px(4.0))).unwrap());
        assert_eq!(performance.channels[0].deck.transport.eq(EqBand::High), 6.0);
        performance.set_knob(high, drag.move_to(point(px(100.0), px(196.0))).unwrap());
        assert_eq!(
            performance.channels[0].deck.transport.eq(EqBand::High),
            -24.0
        );
        assert_eq!(performance.knob_position(high), -1.0);
        assert_eq!(performance.channels[0].deck.transport.eq(EqBand::Mid), 0.0);
        assert_eq!(performance.channels[1].deck.transport.eq(EqBand::High), 0.0);

        performance.set_knob(trim, -1.0);
        assert_eq!(performance.channels[1].trim_db, -12.0);
        performance.set_knob(trim, 1.0);
        assert_eq!(performance.channels[1].trim_db, 12.0);
        assert_eq!(performance.knob_position(trim), 1.0);
        performance.set_knob(trim, 0.0);
        assert_eq!(performance.channels[1].trim_db, 0.0);
    }

    #[test]
    fn filter_drag_returns_to_center_and_stops_at_either_end() {
        assert_eq!(dragged_position(-0.5, px(47.0)), 0.0);
        assert_eq!(dragged_position(0.5, px(-47.0)), 0.0);
        assert_eq!(dragged_position(0.25, px(0.0)), 0.25);
        assert_eq!(dragged_position(0.0, px(-192.0)), -1.0);
        assert_eq!(dragged_position(0.0, px(192.0)), 1.0);
    }

    #[test]
    fn moving_a_second_press_turns_it_into_a_sweep() {
        let start = point(px(100.0), px(100.0));
        let mut drag = KnobDrag {
            knob: Knob::Filter(Side::A),
            start,
            position: 0.45,
            reset_on_click: Some(true),
        };
        assert_eq!(drag.move_to(start), None);
        assert_eq!(drag.reset_on_click, Some(true));
        assert!(drag.move_to(point(px(140.0), px(102.0))).unwrap() > 0.8);
        assert_eq!(drag.move_to(start), Some(0.45));
        assert_eq!(drag.reset_on_click, None);
    }
}
