use gpui::{App, Context, Entity, EntityId, ScrollHandle, Window, div, prelude::*, px, rgb};

use crate::{SmartCondition, SmartField, SmartMatchMode, SmartOperator, SmartPlaylistRules};

use super::{
    ACCENT, LINE, MUTED, PreviewDeck, SELECTED, TextField, header_button, show_filter_error,
};

const FIELDS: [SmartField; 12] = [
    SmartField::Title,
    SmartField::Artist,
    SmartField::Album,
    SmartField::Genre,
    SmartField::Comment,
    SmartField::MyTag,
    SmartField::Color,
    SmartField::Bpm,
    SmartField::Rating,
    SmartField::Key,
    SmartField::DateAdded,
    SmartField::Search,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Field,
    Operator,
}

struct RuleRow {
    field: SmartField,
    operator: SmartOperator,
    value: Entity<TextField>,
    end: Entity<TextField>,
}

impl RuleRow {
    fn new(condition: SmartCondition, window: &mut Window, cx: &mut Context<PreviewDeck>) -> Self {
        let value = rule_input("rule-value", "Value", condition.value, window, cx);
        let end = rule_input(
            "rule-end",
            "Upper bound",
            condition.end.unwrap_or_default(),
            window,
            cx,
        );
        Self {
            field: condition.field,
            operator: condition.operator,
            value,
            end,
        }
    }

    fn condition(&self, cx: &App) -> SmartCondition {
        SmartCondition {
            field: self.field,
            operator: self.operator,
            value: self.value.read(cx).text.trim().to_owned(),
            end: (self.operator == SmartOperator::Between)
                .then(|| self.end.read(cx).text.trim().to_owned()),
        }
    }
}

fn rule_input(
    id: &'static str,
    placeholder: &'static str,
    value: String,
    window: &mut Window,
    cx: &mut Context<PreviewDeck>,
) -> Entity<TextField> {
    let field = cx.new(|cx| {
        let mut field = TextField::new(id, "TrackFilter", placeholder, window, cx);
        field.set_text(value, cx);
        field
    });
    cx.observe(&field, |_, _, cx| cx.notify()).detach();
    field
}

pub(super) struct SmartRuleEditor {
    creating: bool,
    mode: SmartMatchMode,
    rows: Vec<RuleRow>,
    menu: Option<(EntityId, Menu)>,
    scroll: ScrollHandle,
}

impl SmartRuleEditor {
    pub(super) fn open(
        rules: &SmartPlaylistRules,
        creating: bool,
        window: &mut Window,
        cx: &mut Context<PreviewDeck>,
    ) -> Self {
        let mut editor = Self {
            creating,
            mode: rules.match_mode,
            rows: rules
                .editable_conditions()
                .into_iter()
                .map(|condition| RuleRow::new(condition, window, cx))
                .collect(),
            menu: None,
            scroll: ScrollHandle::new(),
        };
        if let Some(row) = editor.rows.first() {
            row.value.read(cx).focus.clone().focus(window, cx);
        } else {
            editor.add_row(window, cx);
        }
        editor
    }

    fn add_row(&mut self, window: &mut Window, cx: &mut Context<PreviewDeck>) {
        let row = RuleRow::new(
            SmartCondition::new(SmartField::Title, SmartOperator::Contains, ""),
            window,
            cx,
        );
        row.value.read(cx).focus.clone().focus(window, cx);
        self.rows.push(row);
        self.scroll.scroll_to_bottom();
        self.menu = None;
    }

    pub(super) fn fields(&self) -> impl Iterator<Item = &Entity<TextField>> {
        self.rows.iter().flat_map(|row| {
            [&row.value]
                .into_iter()
                .chain((row.operator == SmartOperator::Between).then_some(&row.end))
        })
    }

    fn rules(&self, cx: &App) -> crate::catalog::Result<SmartPlaylistRules> {
        SmartPlaylistRules::from_conditions(
            self.mode,
            self.rows.iter().map(|row| row.condition(cx)).collect(),
        )
    }

    pub(super) fn render(&self, cx: &mut Context<PreviewDeck>) -> gpui::Div {
        let mode = self.mode;
        let saving = self.rules(cx);
        let toolbar = div()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .h_10()
            .flex_none()
            .child(div().mr_2().child("Smart playlist"))
            .child(div().mr_2().child("Match"))
            .children(
                [(SmartMatchMode::All, "All"), (SmartMatchMode::Any, "Any")]
                    .into_iter()
                    .map(|(option, label)| {
                        header_button(label, label)
                            .when(mode == option, |button| {
                                button.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
                            })
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                if let Some(editor) = &mut deck.filters.editor {
                                    editor.mode = option;
                                    editor.menu = None;
                                    cx.notify();
                                }
                            }))
                    }),
            )
            .child(div().flex_1())
            .child(
                header_button("smart-rules-cancel", "Cancel").on_click(cx.listener(
                    |deck, _, window, cx| {
                        deck.filters.editor = None;
                        deck.main.focus.focus(window, cx);
                        cx.notify();
                    },
                )),
            )
            .child(
                header_button(
                    "smart-rules-save",
                    if self.creating {
                        "Name playlist…"
                    } else {
                        "Save rules"
                    },
                )
                .when(saving.is_ok(), |button| button.text_color(rgb(ACCENT)))
                .when(saving.is_err(), |button| button.opacity(0.45))
                .on_click(cx.listener(|deck, _, window, cx| {
                    if deck.library.busy || deck.filters.composing(cx) {
                        return;
                    }
                    if let Some(editor) = &deck.filters.editor
                        && let Ok(rules) = editor.rules(cx)
                    {
                        if editor.creating {
                            deck.filters.editor = None;
                            deck.start_smart_playlist_name(rules, window, cx);
                        } else {
                            deck.main.focus.focus(window, cx);
                            deck.update_smart_playlist(rules, cx);
                        }
                    }
                })),
            )
            .when_some(saving.err(), |row, error| {
                show_filter_error(row, &error.to_string())
            });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .text_xs()
            .text_color(rgb(MUTED))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(toolbar)
            .child(
                div()
                    .id("smart-rule-list")
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .max_h(px(160.0))
                    .px_3()
                    .children(
                        self.rows
                            .iter()
                            .enumerate()
                            .map(|(index, row)| self.render_row(index, row, cx)),
                    ),
            )
            .child(div().px_3().py_1().child(
                header_button("smart-add-condition", "+ Add condition").on_click(cx.listener(
                    |deck, _, window, cx| {
                        if let Some(editor) = &mut deck.filters.editor {
                            editor.add_row(window, cx);
                            cx.notify();
                        }
                    },
                )),
            ))
    }

    fn render_row(
        &self,
        index: usize,
        row: &RuleRow,
        cx: &mut Context<PreviewDeck>,
    ) -> gpui::Stateful<gpui::Div> {
        let id = row.value.entity_id();
        let open = self
            .menu
            .filter(|(entity, _)| *entity == id)
            .map(|(_, menu)| menu);
        div()
            .id(("smart-condition", id))
            .pb_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        self.menu_button(id, Menu::Field, field_label(row.field), cx)
                            .w(px(86.0)),
                    )
                    .child(
                        self.menu_button(
                            id,
                            Menu::Operator,
                            operator_label(row.operator, row.field),
                            cx,
                        )
                        .w(px(139.0)),
                    )
                    .child(div().flex_1().min_w_0().child(row.value.clone()))
                    .when(row.operator == SmartOperator::Between, |line| {
                        line.child(div().flex_1().min_w_0().child(row.end.clone()))
                    })
                    .when(
                        row.field == SmartField::DateAdded
                            && matches!(
                                row.operator,
                                SmartOperator::Is
                                    | SmartOperator::IsNot
                                    | SmartOperator::Greater
                                    | SmartOperator::Less
                                    | SmartOperator::Between
                            ),
                        |line| line.child("YYYY-MM-DD"),
                    )
                    .child(
                        header_button("smart-remove-condition", "Remove")
                            .px_1()
                            .on_click(cx.listener(move |deck, _, window, cx| {
                                if let Some(editor) = &mut deck.filters.editor {
                                    editor.rows.remove(index);
                                    editor.menu = None;
                                    deck.main.focus.focus(window, cx);
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .when_some(open, |line, menu| {
                line.child(self.choices(index, row, menu, cx))
            })
    }

    fn menu_button(
        &self,
        id: EntityId,
        menu: Menu,
        label: &'static str,
        cx: &mut Context<PreviewDeck>,
    ) -> gpui::Stateful<gpui::Div> {
        header_button(
            match menu {
                Menu::Field => "smart-field",
                Menu::Operator => "smart-operator",
            },
            label,
        )
        .px_1()
        .child("▾")
        .when(self.menu == Some((id, menu)), |button| {
            button.bg(rgb(SELECTED))
        })
        .on_click(cx.listener(move |deck, _, _, cx| {
            if let Some(editor) = &mut deck.filters.editor {
                let selection = (id, menu);
                editor.menu = (editor.menu != Some(selection)).then_some(selection);
                cx.notify();
            }
        }))
    }

    fn choices(
        &self,
        index: usize,
        row: &RuleRow,
        menu: Menu,
        cx: &mut Context<PreviewDeck>,
    ) -> gpui::Div {
        let mut choices = div().flex().flex_wrap().gap_1().py_1();
        match menu {
            Menu::Field => {
                for field in FIELDS {
                    let label = field_label(field);
                    choices = choices.child(
                        header_button(label, label)
                            .h_6()
                            .px_2()
                            .when(field == row.field, |button| button.text_color(rgb(ACCENT)))
                            .on_click(cx.listener(move |deck, _, window, cx| {
                                if let Some(editor) = &mut deck.filters.editor {
                                    let row = &mut editor.rows[index];
                                    if field != row.field {
                                        row.field = field;
                                        row.operator = field.operators()[0];
                                        for input in [&row.value, &row.end] {
                                            input.update(cx, |field, cx| {
                                                field.set_text(String::new(), cx)
                                            });
                                        }
                                    }
                                    row.value.read(cx).focus.clone().focus(window, cx);
                                    editor.menu = None;
                                    cx.notify();
                                }
                            })),
                    );
                }
            }
            Menu::Operator => {
                for &operator in row.field.operators() {
                    let label = operator_label(operator, row.field);
                    choices = choices.child(
                        header_button(label, label)
                            .h_6()
                            .px_2()
                            .when(operator == row.operator, |button| {
                                button.text_color(rgb(ACCENT))
                            })
                            .on_click(cx.listener(move |deck, _, window, cx| {
                                if let Some(editor) = &mut deck.filters.editor {
                                    let row = &mut editor.rows[index];
                                    row.operator = operator;
                                    row.value.read(cx).focus.clone().focus(window, cx);
                                    editor.menu = None;
                                    cx.notify();
                                }
                            })),
                    );
                }
            }
        }
        choices
    }
}

fn field_label(field: SmartField) -> &'static str {
    match field {
        SmartField::Search => "Track search",
        SmartField::Title => "Title",
        SmartField::Artist => "Artist",
        SmartField::Album => "Album",
        SmartField::Genre => "Genre",
        SmartField::Comment => "Comments",
        SmartField::MyTag => "My Tag",
        SmartField::Color => "Color",
        SmartField::Bpm => "BPM",
        SmartField::Rating => "Rating",
        SmartField::Key => "Key",
        SmartField::DateAdded => "Date added",
    }
}

fn operator_label(operator: SmartOperator, field: SmartField) -> &'static str {
    match operator {
        SmartOperator::Contains => "Contains",
        SmartOperator::DoesNotContain => "Doesn’t contain",
        SmartOperator::Is => "Is",
        SmartOperator::IsNot => "Isn’t",
        SmartOperator::StartsWith => "Starts with",
        SmartOperator::EndsWith => "Ends with",
        SmartOperator::Greater if field == SmartField::DateAdded => "After",
        SmartOperator::Less if field == SmartField::DateAdded => "Before",
        SmartOperator::Greater => "Greater than",
        SmartOperator::Less => "Less than",
        SmartOperator::AtLeast => "At least",
        SmartOperator::AtMost => "At most",
        SmartOperator::Between => "Between",
        SmartOperator::AllWords => "All words",
        SmartOperator::CompatibleWith => "Compatible with",
        SmartOperator::InLastDays => "In last days",
        SmartOperator::NotInLastDays => "Outside last days",
        SmartOperator::InLastMonths => "In last months",
        SmartOperator::NotInLastMonths => "Outside last months",
    }
}
