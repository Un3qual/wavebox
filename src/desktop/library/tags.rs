use std::collections::{BTreeSet, HashMap};

use gpui::{Context, Entity, ScrollStrategy, Task, Window, div, prelude::*, px, rgb};

use crate::{
    MyTagEdit, MyTagLibrary, MyTagLibraryEdit, SmartMatchMode, TrackMetadataEdit,
    catalog::catalog_metadata_rows,
    catalog_my_tags,
    desktop::{ACCENT, LINE, MUTED, SELECTED, WARNING, WELL, header_button},
    edit_catalog_metadata, edit_catalog_my_tags,
};

use super::{PreviewDeck, TextField, TrackId, TrackRow, prepare_catalog};

#[derive(Clone, Copy)]
enum NameEdit {
    NewCategory,
    Category(i64),
    NewTag(Option<i64>),
}

pub(super) struct Tags {
    open: bool,
    managing: bool,
    read: Option<Task<()>>,
    library: MyTagLibrary,
    filters: BTreeSet<String>,
    mode: SmartMatchMode,
    category: Option<i64>,
    tag: Option<i64>,
    name: Entity<TextField>,
    editing: Option<NameEdit>,
    status: Option<String>,
}

impl Tags {
    pub(super) fn new(cx: &mut Context<PreviewDeck>) -> Self {
        Self {
            open: false,
            managing: false,
            read: None,
            library: MyTagLibrary::default(),
            filters: BTreeSet::new(),
            mode: SmartMatchMode::All,
            category: None,
            tag: None,
            name: cx.new(|cx| TextField::new("my-tag-name", "MyTagName", "Name", cx)),
            editing: None,
            status: None,
        }
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn my_tags_visible(&self) -> bool {
        self.library.tags.open
    }

    pub(in crate::desktop) fn refresh_my_tag_library(&mut self, cx: &mut Context<Self>) {
        if !self.library.tags.open {
            return;
        }
        let catalog = self.library.path.clone();
        self.library.tags.read = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { catalog_my_tags(&catalog) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.tags.read = None;
                match result {
                    Ok(library) => deck.library.tags.library = library,
                    Err(error) => {
                        deck.library.tags.status = Some(format!("Could not read My Tag: {error}"))
                    }
                }
                cx.notify();
            });
        }));
    }

    fn sync_my_tag_filter(&mut self, cx: &mut Context<Self>) {
        let state = &self.library.tags;
        self.browser
            .filter_my_tags(state.filters.clone(), state.mode);
        if let Some(row) = self.browser.selected_visible() {
            self.scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn start_my_tag_name(
        &mut self,
        editing: NameEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.library.tags;
        let name = if let NameEdit::Category(id) = editing {
            state
                .library
                .categories
                .iter()
                .find(|category| category.id == id)
                .map_or_else(String::new, |category| category.name.clone())
        } else {
            String::new()
        };
        state.status = None;
        state.editing = Some(editing);
        state.name.update(cx, |field, cx| field.set_text(name, cx));
        state.name.read(cx).focus.focus(window);
        cx.notify();
    }

    fn save_my_tag_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.library.tags;
        let name = state.name.read(cx).text.clone();
        let edit = match state.editing {
            Some(NameEdit::NewCategory) => MyTagLibraryEdit::CreateCategory(name),
            Some(NameEdit::Category(category)) => {
                MyTagLibraryEdit::RenameCategory { category, name }
            }
            Some(NameEdit::NewTag(category)) => MyTagLibraryEdit::CreateTag { name, category },
            None => return,
        };
        self.table_focus.focus(window);
        self.edit_my_tag_library(edit, cx);
    }

    fn edit_my_tag_library(&mut self, edit: MyTagLibraryEdit, cx: &mut Context<Self>) {
        if self.library.busy || self.library.tags.read.is_some() {
            return;
        }
        self.library.busy = true;
        self.library.tags.status = None;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    prepare_catalog(&catalog)?;
                    edit_catalog_my_tags(&catalog, &edit)
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                let state = &mut deck.library.tags;
                match result {
                    Ok(library) => {
                        state.category = state.category.filter(|id| {
                            library.categories.iter().any(|category| category.id == *id)
                        });
                        state.library = library;
                        state.editing = None;
                    }
                    Err(error) => state.status = Some(format!("Could not update My Tag: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn change_selected_my_tag(&mut self, assign: bool, tag: String, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let ids: Vec<_> = self
            .browser
            .selected_positions()
            .filter_map(|index| match self.browser.tracks[index].id {
                TrackId::Catalog(id) => Some(id),
                TrackId::Fixture(_) | TrackId::Sample(_) => None,
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        let edit = TrackMetadataEdit {
            my_tag: Some(if assign {
                MyTagEdit::Assign(tag)
            } else {
                MyTagEdit::Remove(tag)
            }),
            ..Default::default()
        };
        self.library.busy = true;
        self.library.tags.status = None;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let count = edit_catalog_metadata(&catalog, &ids, &edit)?;
                    let rows = catalog_metadata_rows(&catalog, &ids).map(|rows| {
                        rows.into_iter()
                            .map(|row| (row.id, TrackRow::from(row)))
                            .collect::<HashMap<_, _>>()
                    });
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>((count, rows))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.tags.status = Some(match result {
                    Ok((count, Ok(rows))) => {
                        deck.apply_metadata_rows(rows);
                        deck.refresh_split_browser(cx);
                        let verb = if assign { "Assigned" } else { "Removed from" };
                        format!("{verb} {count} selected tracks")
                    }
                    Ok((_, Err(error))) => {
                        format!("My Tag saved · Could not refresh tracks: {error}")
                    }
                    Err(error) => format!("Could not save My Tag: {error}"),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn my_tag_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.library.tags;
        let label = if state.filters.is_empty() {
            "My Tag".to_owned()
        } else {
            format!("My Tag · {}", state.filters.len())
        };
        header_button("toggle-my-tag", label)
            .px_2()
            .text_xs()
            .when(state.open || !state.filters.is_empty(), |button| {
                button.bg(rgb(SELECTED))
            })
            .on_click(cx.listener(|deck, _, window, cx| {
                let state = &mut deck.library.tags;
                state.open = !state.open;
                if state.open {
                    state.status = None;
                    deck.refresh_my_tag_library(cx);
                } else {
                    deck.table_focus.focus(window);
                }
                cx.notify();
            }))
    }

    pub(in crate::desktop) fn render_my_tags(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.library.tags;
        let enabled = !self.library.busy && state.read.is_none();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(WELL))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .items_center()
                    .children(
                        [
                            (SmartMatchMode::All, "Match All (AND)"),
                            (SmartMatchMode::Any, "Match Any (OR)"),
                        ]
                        .map(|(mode, label)| {
                            tag_button(label, label)
                                .when(state.mode == mode, |button| button.bg(rgb(SELECTED)))
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.library.tags.mode = mode;
                                    deck.sync_my_tag_filter(cx);
                                }))
                        }),
                    )
                    .when(!state.filters.is_empty(), |header| {
                        header.child(tag_button("clear-my-tags", "Clear").on_click(cx.listener(
                            |deck, _, _, cx| {
                                deck.library.tags.filters.clear();
                                deck.sync_my_tag_filter(cx);
                            },
                        )))
                    })
                    .child(
                        tag_button(
                            "manage-my-tags",
                            if state.managing {
                                "Done"
                            } else {
                                "Manage Tags"
                            },
                        )
                        .when(state.managing, |button| button.bg(rgb(SELECTED)))
                        .on_click(cx.listener(|deck, _, _, cx| {
                            let state = &mut deck.library.tags;
                            state.managing = !state.managing;
                            state.editing = None;
                            state.status = None;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .id("my-tag-categories")
                    .max_h(px(116.0))
                    .overflow_y_scroll()
                    .px_3()
                    .pb_1()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(
                        std::iter::once((None, "Uncategorized"))
                            .chain(
                                state
                                    .library
                                    .categories
                                    .iter()
                                    .map(|category| (Some(category.id), category.name.as_str())),
                            )
                            .map(|(id, label)| self.my_tag_category(id, label, cx)),
                    ),
            )
            .when(state.managing, |panel| {
                panel.child(self.my_tag_management(enabled, cx))
            })
            .when_some(state.status.clone(), |panel, status| {
                panel.child(
                    div()
                        .px_3()
                        .pb_1()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(status),
                )
            })
    }

    fn my_tag_category(
        &self,
        category: Option<i64>,
        label: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let state = &self.library.tags;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .border_l_1()
            .border_color(rgb(LINE))
            .pl_2()
            .child(if state.managing {
                tag_button(
                    ("my-tag-category", category.unwrap_or_default() as usize),
                    label.to_owned(),
                )
                .when(state.category == category, |button| {
                    button.bg(rgb(SELECTED))
                })
                .on_click(cx.listener(move |deck, _, _, cx| {
                    deck.library.tags.category = category;
                    deck.library.tags.editing = None;
                    cx.notify();
                }))
                .into_any_element()
            } else {
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(label.to_owned())
                    .into_any_element()
            })
            .child(
                div().flex().flex_wrap().gap_1().children(
                    state
                        .library
                        .tags
                        .iter()
                        .filter(|tag| tag.category == category)
                        .map(|tag| {
                            let id = tag.id;
                            let name = tag.name.clone();
                            let active = if state.managing {
                                state.tag == Some(id)
                            } else {
                                state.filters.contains(&name)
                            };
                            tag_button(("my-tag-filter", id as usize), name.clone())
                                .when(active, |button| {
                                    button.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
                                })
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    let state = &mut deck.library.tags;
                                    if state.managing {
                                        state.tag = (state.tag != Some(id)).then_some(id);
                                        state.status = None;
                                        cx.notify();
                                    } else {
                                        if !state.filters.remove(&name) {
                                            state.filters.insert(name.clone());
                                        }
                                        deck.sync_my_tag_filter(cx);
                                    }
                                }))
                        }),
                ),
            )
    }

    fn my_tag_management(&self, enabled: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.library.tags;
        let category = state.category;
        let buttons = div()
            .px_3()
            .py_1()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1();
        div()
            .flex()
            .flex_col()
            .child(
                buttons
                    .child(tag_button("create-my-tag-category", "+ Category").on_click(
                        cx.listener(move |deck, _, window, cx| {
                            deck.start_my_tag_name(NameEdit::NewCategory, window, cx);
                        }),
                    ))
                    .child(tag_button("create-my-tag", "+ Tag").on_click(cx.listener(
                        move |deck, _, window, cx| {
                            deck.start_my_tag_name(NameEdit::NewTag(category), window, cx);
                        },
                    )))
                    .when_some(category, |row, category| {
                        row.child(
                            tag_button("rename-my-tag-category", "Rename Category").on_click(
                                cx.listener(move |deck, _, window, cx| {
                                    deck.start_my_tag_name(
                                        NameEdit::Category(category),
                                        window,
                                        cx,
                                    );
                                }),
                            ),
                        )
                        .child(
                            tag_button("remove-my-tag-category", "Remove Category")
                                .text_color(rgb(WARNING))
                                .when(enabled, |button| {
                                    button.on_click(cx.listener(move |deck, _, _, cx| {
                                        deck.edit_my_tag_library(
                                            MyTagLibraryEdit::RemoveCategory(category),
                                            cx,
                                        );
                                    }))
                                }),
                        )
                    })
                    .when(state.editing.is_some(), |row| {
                        row.child(div().w_32().child(state.name.clone()))
                            .child(
                                tag_button("save-my-tag-name", "Save").when(enabled, |button| {
                                    button.on_click(cx.listener(|deck, _, window, cx| {
                                        deck.save_my_tag_name(window, cx);
                                    }))
                                }),
                            )
                            .child(tag_button("cancel-my-tag-name", "Cancel").on_click(
                                cx.listener(|deck, _, window, cx| {
                                    deck.library.tags.editing = None;
                                    deck.table_focus.focus(window);
                                    cx.notify();
                                }),
                            ))
                    }),
            )
            .when_some(
                state
                    .library
                    .tags
                    .iter()
                    .find(|tag| Some(tag.id) == state.tag),
                |panel, tag| {
                    let id = tag.id;
                    let current = tag.category;
                    let track_selection = self
                        .browser
                        .selected_positions()
                        .any(|index| matches!(self.browser.tracks[index].id, TrackId::Catalog(_)));
                    panel.child(
                        div()
                            .px_3()
                            .pb_1()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("Move {}", tag.name)),
                            )
                            .children(
                                std::iter::once((None, "Uncategorized"))
                                    .chain(state.library.categories.iter().map(|category| {
                                        (Some(category.id), category.name.as_str())
                                    }))
                                    .map(|(category, name)| {
                                        tag_button(
                                            ("move-my-tag", category.unwrap_or_default() as usize),
                                            name.to_owned(),
                                        )
                                        .when(category == current, |button| {
                                            button.bg(rgb(SELECTED))
                                        })
                                        .when(
                                            enabled && category != current,
                                            |button| {
                                                button.on_click(cx.listener(
                                                    move |deck, _, _, cx| {
                                                        deck.edit_my_tag_library(
                                                            MyTagLibraryEdit::GroupTag {
                                                                tag: id,
                                                                category,
                                                            },
                                                            cx,
                                                        );
                                                    },
                                                ))
                                            },
                                        )
                                    }),
                            )
                            .when(track_selection, |row| {
                                row.children(
                                    [
                                        (true, "Assign to Selection"),
                                        (false, "Remove from Selection"),
                                    ]
                                    .map(|(assign, label)| {
                                        let name = tag.name.clone();
                                        tag_button(label, label).when(enabled, |button| {
                                            button.on_click(cx.listener(move |deck, _, _, cx| {
                                                deck.change_selected_my_tag(
                                                    assign,
                                                    name.clone(),
                                                    cx,
                                                );
                                            }))
                                        })
                                    }),
                                )
                            }),
                    )
                },
            )
    }
}

fn tag_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    header_button(id, label)
        .h_6()
        .px_2()
        .max_w(px(180.0))
        .truncate()
        .text_xs()
}
