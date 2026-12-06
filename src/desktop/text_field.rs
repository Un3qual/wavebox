use gpui::{
    Context, Entity, FocusHandle, Focusable, MouseButton, Window,
    assets::IconName,
    component::input::{Input, InputState},
    div,
    prelude::*,
    rgb,
};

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
        cx.observe(&input, |field, input, cx| {
            if field.pending_value {
                return;
            }
            let input = input.read(cx);
            let composing = input.is_composing();
            let value = input.value();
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
                field.child(super::icon(IconName::Search, MUTED).size_4())
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|field, _, window, cx| field.focus.focus(window, cx)),
            )
            .child(
                Input::new(&self.input)
                    .on_paste({
                        let input = self.input.clone();
                        move |clipboard, window, cx| {
                            let Some(text) =
                                clipboard.text().filter(|text| text.contains(['\n', '\r']))
                            else {
                                return false;
                            };
                            // Keep words separated when pasting several lines into one field.
                            input.update(cx, |input, cx| {
                                input.replace(text.replace(['\n', '\r'], " "), window, cx);
                            });
                            true
                        }
                    })
                    .appearance(false)
                    .p_0()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .text_sm(),
            )
    }
}
