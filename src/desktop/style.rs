use std::borrow::Cow;

use gpui::{
    AssetSource, Background, Div, ElementId, FontWeight, SharedString, Stateful, Svg, Window,
    assets::{IconName, icon_assets},
    div, linear_color_stop, linear_gradient,
    prelude::*,
    px, rgb, rgba, svg,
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

icon_assets! {
    KitIcons,
    [
        Check, // PopupMenu uses this for selected items.
        ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Close, Copy, Disc3, Download,
        FolderPlus, ListMusic, LogOut, Minus, Plus, Repeat, RotateCcw, Search, SkipBack,
        SlidersHorizontal, SlidersVertical,
    ]
}

const MARK_ICON: &str = "wavebox/mark.svg";
const PLAY_ICON: &str = "wavebox/play.svg";
const PAUSE_ICON: &str = "wavebox/pause.svg";

pub(super) struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let data: &[u8] = match path {
            MARK_ICON => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
                <path fill="none" stroke="white" stroke-width="1.75" stroke-linecap="round"
                    stroke-linejoin="round" d="M3 12h2l2-6 3 13 3-15 3 12 2-4h3"/>
            </svg>"#,
            PLAY_ICON => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
                <path fill="white" d="M8 4.7c0-.6.6-.9 1.1-.6l11 7.3c.4.3.4.9 0 1.2l-11 7.3c-.5.3-1.1 0-1.1-.6z"/>
            </svg>"#,
            PAUSE_ICON => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
                <path fill="white" d="M7 5h3v14H7zm7 0h3v14h-3z"/>
            </svg>"#,
            _ => return KitIcons.load(path),
        };
        Ok(Some(Cow::Borrowed(data)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        KitIcons.list(path)
    }
}

pub(super) fn icon(glyph: IconName, color: u32) -> Svg {
    svg_icon(glyph.path(), color)
}

pub(super) fn wavebox_mark() -> Svg {
    svg_icon(MARK_ICON, ACCENT)
}

fn playback_icon(playing: bool, color: u32) -> Svg {
    svg_icon(if playing { PAUSE_ICON } else { PLAY_ICON }, color)
}

fn svg_icon(path: impl Into<SharedString>, color: u32) -> Svg {
    svg()
        .path(path)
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

pub(super) fn icon_label(id: &'static str, glyph: IconName, label: &'static str) -> Stateful<Div> {
    button(id, false)
        .px_3()
        .child(icon(glyph, FOREGROUND))
        .child(label)
}

pub(super) fn icon_button(id: &'static str, glyph: IconName, label: &'static str) -> Stateful<Div> {
    glyph_button(id, icon(glyph, FOREGROUND), label)
}

pub(super) fn inline_play_button(playing: bool) -> Stateful<Div> {
    glyph_button(
        "preview-track-inline",
        playback_icon(playing, FOREGROUND),
        if playing {
            "Pause preview"
        } else {
            "Play preview"
        },
    )
}

fn glyph_button(id: &'static str, glyph: Svg, label: &'static str) -> Stateful<Div> {
    button(id, false)
        .w_8()
        .child(glyph)
        .tooltip(control_hint(label))
}

pub(super) fn play_button(id: &'static str, playing: bool) -> Stateful<Div> {
    let label = if playing { "Pause" } else { "Play" };
    button((id, usize::from(playing)), true)
        .w_8()
        .rounded_full()
        .bg(rgb(FOREGROUND))
        .child(playback_icon(playing, BACKGROUND))
        .tooltip(control_hint(label))
}

pub(super) fn control_hint(
    label: &'static str,
) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView {
    move |_, cx| {
        cx.new(|_| gpui::component::tooltip::Tooltip::new(label))
            .into()
    }
}
