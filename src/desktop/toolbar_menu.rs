use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, Context, Corner, Div, ElementId, IntoElement, MouseDownEvent, Pixels, SharedString,
    Stateful, anchored, canvas, deferred, div, point, prelude::*, px, rgb,
};

use super::{FOREGROUND, Icon, LINE, MUTED, PreviewDeck, SELECTED, SURFACE, header_button, icon};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum ToolbarMenu {
    BrowserView,
    TrackActions,
    LibraryTools,
    PerformanceLayout,
}

impl ToolbarMenu {
    fn label(self) -> &'static str {
        match self {
            Self::BrowserView => "View",
            Self::TrackActions => "Actions",
            Self::LibraryTools => "Library tools",
            Self::PerformanceLayout => "Layout",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct OpenMenu {
    kind: ToolbarMenu,
    trigger: Bounds<Pixels>,
}

impl PreviewDeck {
    pub(super) fn toolbar_menu_button(
        &self,
        kind: ToolbarMenu,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let hit_bounds = bounds.clone();
        header_button(("toolbar-menu", kind as usize), kind.label())
            .relative()
            .h_7()
            .px_2()
            .text_xs()
            .child(icon(Icon::Down, MUTED).size_3())
            .when(
                self.toolbar_menu.is_some_and(|menu| menu.kind == kind),
                |button| button.bg(rgb(SELECTED)).text_color(rgb(FOREGROUND)),
            )
            .child(
                canvas(move |bounds, _, _| hit_bounds.set(bounds), |_, _, _, _| ())
                    .absolute()
                    .inset_0(),
            )
            .on_click(cx.listener(move |deck, _, _, cx| {
                if deck.toolbar_menu.is_some_and(|menu| menu.kind == kind) {
                    deck.toolbar_menu = None;
                } else {
                    deck.library.track_menu = None;
                    deck.toolbar_menu = Some(OpenMenu {
                        kind,
                        trigger: bounds.get(),
                    });
                }
                cx.notify();
            }))
    }

    pub(super) fn render_toolbar_menu(
        &self,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let menu = self.toolbar_menu?;
        let rows = match menu.kind {
            ToolbarMenu::BrowserView => self.browser_view_menu(cx),
            ToolbarMenu::TrackActions => self.track_actions_menu(cx),
            ToolbarMenu::LibraryTools => self.library_tools_menu(cx),
            ToolbarMenu::PerformanceLayout => self.performance_layout_menu(cx),
        };
        let popup = div()
            .id("toolbar-menu-popup")
            .occlude()
            .w(px(216.0))
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .child(rows)
            .on_mouse_down_out(cx.listener(move |deck, event: &MouseDownEvent, _, cx| {
                if !menu.trigger.contains(&event.position) && deck.toolbar_menu.take().is_some() {
                    cx.notify();
                }
            }));
        let gap = point(px(0.0), px(4.0));
        let above =
            menu.kind == ToolbarMenu::LibraryTools || menu.trigger.bottom() + px(200.0) > height;
        let anchor = if above {
            anchored()
                .anchor(Corner::BottomLeft)
                .position(menu.trigger.origin - gap)
        } else {
            anchored().position(menu.trigger.bottom_left() + gap)
        };
        Some(
            div()
                .absolute()
                .child(deferred(anchor.snap_to_window().child(popup)).with_priority(1)),
        )
    }

    pub(super) fn toolbar_item(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        action: impl Fn(&mut Self, &mut gpui::Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        header_button(id, label)
            .w_full()
            .h_7()
            .px_2()
            .justify_start()
            .text_xs()
            .on_click(cx.listener(move |deck, _, window, cx| {
                deck.toolbar_menu = None;
                action(deck, window, cx);
                cx.notify();
            }))
    }

    pub(super) fn toolbar_toggle(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        action: impl Fn(&mut Self, &mut gpui::Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.toolbar_item(id, label, action, cx)
            .when(active, |item| {
                item.child(div().ml_auto().text_color(rgb(MUTED)).child("✓"))
            })
    }
}
