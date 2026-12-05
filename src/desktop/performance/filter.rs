use gpui::{
    Bounds, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use super::{MixerDrag, Side};
use crate::desktop::{
    FOREGROUND, LINE, MUTED, PreviewDeck, SELECTED, SURFACE, audio::ColorKind, header_button,
    style::ControlHint,
};

fn dragged_position(position: f32, distance: Pixels) -> f32 {
    let position = (position + distance / px(96.0)).clamp(-1.0, 1.0);
    if position.abs() < 0.035 {
        0.0
    } else {
        position
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct FilterDrag {
    side: Side,
    start: Point<Pixels>,
    position: f32,
    reset_on_click: Option<bool>,
}

impl FilterDrag {
    fn move_to(&mut self, point: Point<Pixels>) -> Option<f32> {
        let distance = point - self.start;
        if f32::from(distance.x).abs() > 3.0 || f32::from(distance.y).abs() > 3.0 {
            self.reset_on_click = None;
        }
        self.reset_on_click
            .is_none()
            .then(|| dragged_position(self.position, distance.x))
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
        let entity = cx.weak_entity();
        let knob = div()
            .id("channel-filter")
            .size(px(28.0))
            .flex_none()
            .rounded_full()
            .bg(rgb(if position == 0.0 { SURFACE } else { SELECTED }))
            .border_1()
            .border_color(rgb(if position == 0.0 { LINE } else { MUTED }))
            .cursor_ew_resize()
            .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let (sin, cos) = (position * 135.0_f32.to_radians()).sin_cos();
                        let center = bounds.center();
                        let indicator = point(
                            center.x + px(8.0 * sin - 2.0),
                            center.y - px(8.0 * cos + 2.0),
                        );
                        window.paint_quad(
                            fill(
                                Bounds::new(indicator, size(px(4.0), px(4.0))),
                                rgb(FOREGROUND),
                            )
                            .corner_radii(px(2.0)),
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
                                    deck.table_focus.focus(window);
                                    deck.performance.target = side;
                                    // Some platforms count presses even after a drag.
                                    // Treat the count as a reset only after two clean clicks.
                                    let reset = deck.performance.filter_click.take() == Some(side)
                                        && event.click_count > 1;
                                    deck.performance.drag = Some(MixerDrag::Filter(FilterDrag {
                                        side,
                                        start: event.position,
                                        position: deck.performance.channels[side as usize]
                                            .transport
                                            .filter(),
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
                                    deck.move_filter(side, event.position, false, cx);
                                });
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                                let _ = entity.update(cx, |deck, cx| {
                                    deck.move_filter(side, event.position, true, cx);
                                });
                            }
                        });
                    },
                )
                .size_full(),
            );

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
                    .child(knob)
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if position > 0.0 { FOREGROUND } else { MUTED }))
                            .child(right),
                    ),
            )
    }

    fn move_filter(
        &mut self,
        side: Side,
        pointer: Point<Pixels>,
        released: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(MixerDrag::Filter(drag)) = &mut self.performance.drag else {
            return;
        };
        if drag.side != side {
            return;
        }

        let position = drag.move_to(pointer);
        let reset = released && drag.reset_on_click == Some(true);
        let position = if reset { Some(0.0) } else { position };
        if let Some(position) = position {
            self.performance.channels[side as usize]
                .transport
                .set_filter(position);
            cx.notify();
        }
        if released {
            self.performance.filter_click = (drag.reset_on_click == Some(false)).then_some(side);
            self.performance.drag = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut drag = FilterDrag {
            side: Side::A,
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
