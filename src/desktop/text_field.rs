use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    KeyBinding, Pixels, Point, ShapedLine, TextRun, UTF16Selection, Window, actions, canvas, div,
    fill, point, prelude::*, px, rgb, size,
};

use super::{ACCENT, LINE, MUTED, SURFACE};

actions!(
    text_field,
    [
        Backspace, Delete, Left, Right, Start, End, SelectAll, Copy, Cut, Paste
    ]
);

pub(super) fn bind(cx: &mut App) {
    let scope = Some(
        "TrackSearch || TrackFilter || TrackMetadata || GridTempo || CueLabel || CueBankName || PlaylistName",
    );
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, scope),
        KeyBinding::new("delete", Delete, scope),
        KeyBinding::new("left", Left, scope),
        KeyBinding::new("right", Right, scope),
        KeyBinding::new("home", Start, scope),
        KeyBinding::new("end", End, scope),
        KeyBinding::new("cmd-left", Start, scope),
        KeyBinding::new("cmd-right", End, scope),
        KeyBinding::new("cmd-a", SelectAll, scope),
        KeyBinding::new("cmd-c", Copy, scope),
        KeyBinding::new("cmd-x", Cut, scope),
        KeyBinding::new("cmd-v", Paste, scope),
    ]);
}

pub(super) struct TextField {
    pub text: String,
    pub focus: FocusHandle,
    id: &'static str,
    scope: &'static str,
    placeholder: &'static str,
    selection: Range<usize>,
    marked: Option<Range<usize>>,
    line: Option<(ShapedLine, Point<Pixels>)>,
}

impl TextField {
    pub fn new(
        id: &'static str,
        scope: &'static str,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            text: String::new(),
            focus: cx.focus_handle(),
            id,
            scope,
            placeholder,
            selection: 0..0,
            marked: None,
            line: None,
        }
    }

    pub fn composing(&self) -> bool {
        self.marked.is_some()
    }

    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text;
        self.marked = None;
        self.line = None;
        self.collapse(self.text.len(), cx);
    }

    fn collapse(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selection = offset..offset;
        cx.notify();
    }

    fn previous(&self) -> usize {
        self.text[..self.selection.start]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.selection.end
            + self.text[self.selection.end..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if !self.selection.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.text[self.selection.clone()].to_owned(),
            ));
        }
    }

    fn replacement(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| utf8_range(&self.text, range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone())
    }

    fn utf16_range(&self, range: Range<usize>) -> Range<usize> {
        utf16_offset(&self.text, range.start)..utf16_offset(&self.text, range.end)
    }
}

fn utf16_offset(text: &str, byte: usize) -> usize {
    text[..byte].encode_utf16().count()
}

fn utf8_range(text: &str, range: Range<usize>) -> Range<usize> {
    let offset = |target| {
        let mut units = 0;
        for (offset, ch) in text.char_indices() {
            if units + ch.len_utf16() > target {
                return offset;
            }
            units += ch.len_utf16();
        }
        text.len()
    };
    offset(range.start)..offset(range.end)
}

#[cfg(test)]
#[test]
fn search_input_converts_ime_offsets_to_character_boundaries() {
    let text = "a🎚é";
    assert_eq!(&text[utf8_range(text, 1..3)], "🎚");
    assert_eq!(&text[utf8_range(text, 3..4)], "é");
    assert_eq!(utf16_offset(text, 5), 3);
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = utf8_range(&self.text, range);
        *actual = Some(self.utf16_range(bytes.clone()));
        Some(self.text[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16_range(self.selection.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.replacement(range);
        let text = text.replace(['\n', '\r'], " ");
        let caret = range.start + text.len();
        self.text.replace_range(range, &text);
        self.marked = None;
        self.line = None;
        self.collapse(caret, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.replacement(range);
        let start = range.start;
        self.text.replace_range(range, text);
        self.line = None;
        self.marked = (!text.is_empty()).then_some(start..start + text.len());
        let selected = selected
            .map(|range| utf8_range(text, range))
            .unwrap_or(text.len()..text.len());
        self.selection = start + selected.start..start + selected.end;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, origin) = self.line.as_ref()?;
        let range = utf8_range(&self.text, range);
        Some(Bounds::from_corners(
            point(origin.x + line.x_for_index(range.start), bounds.top()),
            point(origin.x + line.x_for_index(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (line, origin) = self.line.as_ref()?;
        let index = line
            .closest_index_for_x(position.x - origin.x)
            .min(self.text.len());
        Some(utf16_offset(&self.text, index))
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let focused = self.focus.is_focused(window);
        div()
            .id(self.id)
            .key_context(format!("{} TextEntry", self.scope).as_str())
            .track_focus(&self.focus)
            .cursor_text()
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
            .when(self.scope == "TrackSearch", |field| {
                field.child(super::icon(super::Icon::Search, MUTED))
            })
            .px_2()
            .text_sm()
            .overflow_hidden()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|input, event: &gpui::MouseDownEvent, window, cx| {
                    input.focus.focus(window);
                    if let Some((line, origin)) = &input.line {
                        let index = line
                            .closest_index_for_x(event.position.x - origin.x)
                            .min(input.text.len());
                        input.collapse(index, cx);
                    }
                }),
            )
            .on_action(cx.listener(|input, _: &Left, _, cx| {
                let offset = if input.selection.is_empty() {
                    input.previous()
                } else {
                    input.selection.start
                };
                input.collapse(offset, cx);
            }))
            .on_action(cx.listener(|input, _: &Right, _, cx| {
                let offset = if input.selection.is_empty() {
                    input.next()
                } else {
                    input.selection.end
                };
                input.collapse(offset, cx);
            }))
            .on_action(cx.listener(|input, _: &Start, _, cx| input.collapse(0, cx)))
            .on_action(cx.listener(|input, _: &End, _, cx| input.collapse(input.text.len(), cx)))
            .on_action(cx.listener(|input, _: &SelectAll, _, cx| {
                input.selection = 0..input.text.len();
                cx.notify();
            }))
            .on_action(cx.listener(|input, _: &Backspace, window, cx| {
                if input.selection.is_empty() {
                    input.selection.start = input.previous();
                }
                input.replace_text_in_range(None, "", window, cx);
            }))
            .on_action(cx.listener(|input, _: &Delete, window, cx| {
                if input.selection.is_empty() {
                    input.selection.end = input.next();
                }
                input.replace_text_in_range(None, "", window, cx);
            }))
            .on_action(cx.listener(|input, _: &Copy, _, cx| input.copy(cx)))
            .on_action(cx.listener(|input, _: &Cut, window, cx| {
                if !input.selection.is_empty() {
                    input.copy(cx);
                    input.replace_text_in_range(None, "", window, cx);
                }
            }))
            .on_action(cx.listener(|input, _: &Paste, window, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    input.replace_text_in_range(None, &text, window, cx);
                }
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let input = entity.read(cx);
                        let selection = input.selection.clone();
                        let style = window.text_style();
                        let empty = input.text.is_empty();
                        let text: gpui::SharedString = if empty {
                            input.placeholder.into()
                        } else {
                            input.text.clone().into()
                        };
                        let run = TextRun {
                            len: text.len(),
                            font: style.font(),
                            color: if empty {
                                rgb(MUTED).into()
                            } else {
                                style.color
                            },
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let height = window.line_height();
                        let line = window.text_system().shape_line(
                            text,
                            style.font_size.to_pixels(window.rem_size()),
                            &[run],
                            None,
                        );
                        let caret = line.x_for_index(selection.end);
                        let origin = point(
                            bounds.left() - (caret - bounds.size.width + px(3.0)).max(px(0.0)),
                            bounds.top(),
                        );
                        window.handle_input(
                            &input.focus,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                        if focused {
                            let left = origin.x + line.x_for_index(selection.start);
                            let width = if selection.is_empty() {
                                px(1.0)
                            } else {
                                (origin.x + caret - left).max(px(1.0))
                            };
                            let color = if selection.is_empty() {
                                ACCENT
                            } else {
                                0x55555a
                            };
                            window.paint_quad(fill(
                                Bounds::new(point(left, bounds.top()), size(width, height)),
                                rgb(color),
                            ));
                        }
                        let _ = line.paint(origin, height, window, cx);
                        entity.update(cx, |input, _| input.line = Some((line, origin)));
                    },
                )
                .w_full()
                .h(window.line_height()),
            )
    }
}
