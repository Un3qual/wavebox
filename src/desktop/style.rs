use std::borrow::Cow;

use gpui::{
    AssetSource, Background, Context, Div, ElementId, FontWeight, Render, SharedString, Stateful,
    Svg, Window, div, linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba, svg,
};

pub(super) const BACKGROUND: u32 = 0x0c0c0d;
pub(super) const SURFACE: u32 = 0x19191b;
pub(super) const WELL: u32 = 0x0e0e10;
pub(super) const LINE: u32 = 0x343437;
pub(super) const FOREGROUND: u32 = 0xf2f2f3;
pub(super) const MUTED: u32 = 0xadadb0;
pub(super) const ACCENT: u32 = 0xffffff;
pub(super) const WARNING: u32 = 0xe1e1e3;
pub(super) const SELECTED: u32 = 0x38383c;
pub(super) const HOVER: u32 = 0x242426;

pub(super) fn glass() -> Background {
    linear_gradient(
        165.0,
        linear_color_stop(rgba(0x323236ef), 0.0),
        linear_color_stop(rgba(0x161618f8), 1.0),
    )
}

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Wave,
    Mixer,
    Play,
    Pause,
    Start,
    Sliders,
    Disc,
    Reset,
    Minus,
    Plus,
    Previous,
    Next,
    Loop,
    ExitLoop,
    Load,
    Copy,
    Import,
    Search,
    Playlist,
    Close,
    Up,
    Down,
    Export,
    FolderPlus,
}

impl Icon {
    fn asset(self) -> &'static str {
        match self {
            Self::Wave => "wave",
            Self::Mixer => "mixer",
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Start => "start",
            Self::Sliders => "sliders",
            Self::Disc => "disc",
            Self::Reset => "reset",
            Self::Minus => "minus",
            Self::Plus => "plus",
            Self::Previous => "previous",
            Self::Next => "next",
            Self::Loop => "loop",
            Self::ExitLoop => "exit-loop",
            Self::Load => "load",
            Self::Copy => "copy",
            Self::Import => "import",
            Self::Search => "search",
            Self::Playlist => "playlist",
            Self::Close => "close",
            Self::Up => "up",
            Self::Down => "down",
            Self::Export => "export",
            Self::FolderPlus => "folder-plus",
        }
    }
}

pub(super) struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let body = match path {
            "wave" => r#"<path d="M3 12h2l2-6 3 13 3-15 3 12 2-4h3"/>"#,
            "mixer" => {
                r#"<path d="M3 4h18v16H3zM9 4v16m6-16v16"/><circle cx="6" cy="12" r="1"/><circle cx="18" cy="12" r="1"/><path d="M11 9h2m-2 6h2"/>"#
            }
            "play" => {
                r##"<path fill="#fff" stroke="none" d="M8 4.7c0-.6.6-.9 1.1-.6l11 7.3c.4.3.4.9 0 1.2l-11 7.3c-.5.3-1.1 0-1.1-.6z"/>"##
            }
            "pause" => r##"<path fill="#fff" stroke="none" d="M7 5h3v14H7zm7 0h3v14h-3z"/>"##,
            "start" => r#"<path d="M5 5v14m14-13-9 6 9 6z"/>"#,
            "sliders" => {
                r#"<path d="M4 6h4m4 0h8M4 12h9m4 0h3M4 18h2m4 0h10M8 4v4m9 2v4m-7 2v4"/>"#
            }
            "disc" => {
                r#"<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.2"/><path d="M12 6a6 6 0 0 0-6 6m6 6a6 6 0 0 0 6-6"/>"#
            }
            "reset" => r#"<path d="M4 11a8 8 0 1 1 2 6M4 5v6h6"/>"#,
            "minus" => r#"<path d="M5 12h14"/>"#,
            "plus" => r#"<path d="M5 12h14m-7-7v14"/>"#,
            "previous" => r#"<path d="m14 6-6 6 6 6"/>"#,
            "next" => r#"<path d="m10 6 6 6-6 6"/>"#,
            "loop" => {
                r#"<path d="m16 3 4 4-4 4m4-4H7a3 3 0 0 0-3 3v2m4 9-4-4 4-4m-4 4h13a3 3 0 0 0 3-3v-2"/>"#
            }
            "exit-loop" => r#"<path d="M12 4H5v16h7m3-12 4 4-4 4m-6-4h10"/>"#,
            "load" => r#"<path d="M12 3v12m-4-4 4 4 4-4M5 16v4h14v-4"/>"#,
            "copy" => {
                r#"<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 5a1 1 0 0 0-1-1H6a2 2 0 0 0-2 2v9a1 1 0 0 0 1 1"/>"#
            }
            "import" => r#"<path d="M3 7V5h6l2 2h10v13H3V7m9 3v7m-3-3 3 3 3-3"/>"#,
            "search" => r#"<circle cx="10.5" cy="10.5" r="5.5"/><path d="m15 15 4.5 4.5"/>"#,
            "playlist" => r#"<path d="M4 6h15M4 12h15M4 18h8"/>"#,
            "up" => r#"<path d="m6 14 6-6 6 6"/>"#,
            "down" => r#"<path d="m6 10 6 6 6-6"/>"#,
            "export" => r#"<path d="M12 15V3m-4 4 4-4 4 4M5 16v4h14v-4"/>"#,
            "folder-plus" => r#"<path d="M3 18V6h6l2 2h10v10H3m9-8v6m-3-3h6"/>"#,
            "close" => r#"<path d="m6 6 12 12M18 6 6 18"/>"#,
            _ => return Ok(None),
        };
        Ok(Some(Cow::Owned(format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"##
        ).into_bytes())))
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub(super) fn icon(glyph: Icon, color: u32) -> Svg {
    svg()
        .path(glyph.asset())
        .size(px(17.0))
        .flex_none()
        .text_color(rgb(color))
}

fn button(id: impl Into<ElementId>, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .h_8()
        .rounded_md()
        .font_weight(FontWeight::MEDIUM)
        .text_sm()
        .cursor_pointer()
        .hover(move |button| button.bg(rgb(if primary { ACCENT } else { HOVER })))
        .active(move |button| button.bg(rgb(if primary { 0xc5c5c8 } else { SELECTED })))
}

pub(super) fn header_button(
    id: impl Into<ElementId>,
    label: impl Into<gpui::SharedString>,
) -> Stateful<Div> {
    button(id, false).px_3().child(label.into())
}

pub(super) fn icon_label(id: &'static str, glyph: Icon, label: &'static str) -> Stateful<Div> {
    button(id, false)
        .px_3()
        .child(icon(glyph, FOREGROUND))
        .child(label)
}

pub(super) fn icon_button(id: &'static str, glyph: Icon, label: &'static str) -> Stateful<Div> {
    button(id, false)
        .w_8()
        .child(icon(glyph, FOREGROUND))
        .tooltip(move |_, cx| cx.new(|_| ControlHint(label)).into())
}

pub(super) fn play_button(id: &'static str, playing: bool) -> Stateful<Div> {
    let (glyph, label) = if playing {
        (Icon::Pause, "Pause")
    } else {
        (Icon::Play, "Play")
    };
    button((id, usize::from(playing)), true)
        .w_8()
        .rounded_full()
        .bg(rgb(FOREGROUND))
        .child(icon(glyph, BACKGROUND))
        .tooltip(move |_, cx| cx.new(|_| ControlHint(label)).into())
}

pub(super) struct ControlHint(pub &'static str);

impl Render for ControlHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .text_xs()
            .text_color(rgb(FOREGROUND))
            .child(self.0)
    }
}
