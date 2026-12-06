use gpui::{
    Context, Entity, EntityInputHandler, FocusHandle, Focusable, MouseButton, Window, div,
    prelude::*, rgb,
};
use gpui_component::input::{Input, InputState, Paste};

use super::{ACCENT, LINE, MUTED, SURFACE};

pub(super) struct TextField {
    pub text: String,
    pub focus: FocusHandle,
    input: Entity<InputState>,
    id: &'static str,
    scope: &'static str,
    composing: bool,
    pending_value: bool,
}

impl TextField {
    pub fn new(
        id: &'static str,
        scope: &'static str,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let focus = input.read(cx).focus_handle(cx);
        cx.observe_in(&input, window, |field, input, window, cx| {
            if field.pending_value {
                return;
            }
            let composing = input.update(cx, |input, cx| {
                input.marked_text_range(window, cx).is_some()
            });
            let value = input.read(cx).value();
            if field.text != value.as_ref() || field.composing != composing {
                field.text.clear();
                field.text.push_str(value.as_ref());
                field.composing = composing;
                cx.notify();
            }
        })
        .detach();
        Self {
            text: String::new(),
            focus,
            input,
            id,
            scope,
            composing: false,
            pending_value: false,
        }
    }

    pub fn composing(&self) -> bool {
        self.composing
    }

    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text;
        self.composing = false;
        // Model updates can arrive from a background task without access to the window.
        self.pending_value = true;
        cx.notify();
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.pending_value) {
            self.input.update(cx, |input, cx| {
                input.set_value(self.text.clone(), window, cx);
            });
        }
        let focused = self.focus.is_focused(window);
        div()
            .id(self.id)
            .key_context(format!("{} TextEntry", self.scope).as_str())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .h_8()
            .rounded_md()
            .gap_2()
            .border_1()
            .border_color(rgb(if focused { ACCENT } else { LINE }))
            .bg(rgb(SURFACE))
            .px_2()
            .overflow_hidden()
            .when(self.scope == "TrackSearch", |field| {
                field.child(super::icon(super::Icon::Search, MUTED).size_4())
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|field, _, window, _| field.focus.focus(window)),
            )
            .capture_action(cx.listener(|field, _: &Paste, window, cx| {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    cx.stop_propagation();
                    return;
                };
                if text.contains(['\n', '\r']) {
                    // Keep words separated when pasting several lines into one field.
                    cx.stop_propagation();
                    field.input.update(cx, |input, cx| {
                        input.replace_text_in_range(
                            None,
                            &text.replace(['\n', '\r'], " "),
                            window,
                            cx,
                        );
                    });
                }
            }))
            .child(
                Input::new(&self.input)
                    .appearance(false)
                    .p_0()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .text_sm(),
            )
    }
}
