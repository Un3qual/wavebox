use gpui::{
    Anchor, App, Context, DismissEvent, IntoElement, SharedString, WeakEntity, Window,
    assets::IconName,
    component::{
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenu, PopupMenuItem},
    },
    prelude::*,
    px,
};

use super::{MUTED, PreviewDeck, icon};

#[derive(Clone, Copy)]
pub(super) enum ToolbarMenu {
    BrowserView,
    TrackActions,
    LibraryTools,
    PerformanceLayout,
}

pub(super) fn dismiss_menu(menu: Option<WeakEntity<PopupMenu>>, cx: &mut App) -> bool {
    let Some(menu) = menu.filter(|menu| menu.upgrade().is_some()) else {
        return false;
    };
    cx.defer(move |cx| {
        let _ = menu.update(cx, |_, cx| cx.emit(DismissEvent));
    });
    true
}

impl PreviewDeck {
    pub(super) fn toolbar_menu_button(
        &self,
        kind: ToolbarMenu,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let label = match kind {
            ToolbarMenu::BrowserView => "View",
            ToolbarMenu::TrackActions => "Actions",
            ToolbarMenu::LibraryTools => "Library tools",
            ToolbarMenu::PerformanceLayout => "Layout",
        };
        let above = match kind {
            ToolbarMenu::LibraryTools => true,
            ToolbarMenu::PerformanceLayout => false,
            _ => self.decks_visible(),
        };
        let deck = cx.weak_entity();
        Button::new(("toolbar-menu", kind as usize))
            .ghost()
            .label(label)
            .h_7()
            .px_2()
            .text_xs()
            .when(matches!(kind, ToolbarMenu::LibraryTools), |button| {
                button.w_full().justify_between()
            })
            .child(icon(IconName::ChevronDown, MUTED).size_3())
            .dropdown_menu_with_anchor(
                if above {
                    Anchor::BottomLeft
                } else {
                    Anchor::TopLeft
                },
                move |menu, window, cx| {
                    let Some(deck) = deck.upgrade() else {
                        return menu;
                    };
                    let popup = cx.weak_entity();
                    let focus = window.focused(cx);
                    let menu = menu
                        .min_w(px(216.0))
                        .check_side(gpui::component::Side::Right);
                    deck.update(cx, |deck, cx| {
                        deck.dismiss_track_menu(cx);
                        dismiss_menu(deck.toolbar_menu.take(), cx);
                        deck.toolbar_menu = Some(popup);
                        let menu = menu.when_some(focus, PopupMenu::action_context);
                        match kind {
                            ToolbarMenu::BrowserView => deck.browser_view_menu(menu, cx),
                            ToolbarMenu::TrackActions => deck.track_actions_menu(menu, cx),
                            ToolbarMenu::LibraryTools => deck.library_tools_menu(menu, cx),
                            ToolbarMenu::PerformanceLayout => {
                                deck.performance_layout_menu(menu, cx)
                            }
                        }
                    })
                },
            )
    }

    pub(super) fn menu_item(
        label: impl Into<SharedString>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> PopupMenuItem {
        PopupMenuItem::new(label).on_click(cx.listener(move |deck, _, window, cx| {
            action(deck, window, cx);
            cx.notify();
        }))
    }
}
