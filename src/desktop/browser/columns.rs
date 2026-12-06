use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use gpui::{
    Context, DispatchPhase, Div, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Render, ScrollStrategy, Stateful, Window, canvas, div, prelude::*, px,
    relative, rgb,
};
use serde::{Deserialize, Serialize};

use super::{
    super::{LINE, PreviewDeck, SELECTED, TrackPane, WARNING, WELL, header_button},
    SortColumn,
};

const COLUMN_ORDER: [SortColumn; 9] = [
    SortColumn::Title,
    SortColumn::Artist,
    SortColumn::Album,
    SortColumn::Genre,
    SortColumn::Rating,
    SortColumn::Key,
    SortColumn::Bpm,
    SortColumn::DateAdded,
    SortColumn::Comment,
];

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::desktop) enum TableDensity {
    Full,
    Compact,
    Title,
    Split,
}

impl TableDensity {
    pub fn for_width(width: Pixels) -> Self {
        if width >= px(610.0) {
            Self::Full
        } else if width >= px(230.0) {
            Self::Compact
        } else {
            Self::Title
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
struct Layout {
    hidden: BTreeSet<SortColumn>,
    order: Vec<SortColumn>,
    widths: BTreeMap<SortColumn, f32>,
    inspector: bool,
    larger_rows: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            hidden: BTreeSet::from([SortColumn::DateAdded, SortColumn::Comment]),
            order: COLUMN_ORDER.to_vec(),
            widths: BTreeMap::new(),
            inspector: false,
            larger_rows: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedColumns {
    Current(Layout),
    Legacy(BTreeSet<SortColumn>),
}

#[derive(Clone, Copy)]
struct ColumnDrag(SortColumn);

impl Render for ColumnDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(rgb(SELECTED))
            .rounded_sm()
            .px_2()
            .py_1()
            .text_xs()
            .child(self.0.label())
    }
}

#[derive(Clone, Copy)]
struct ColumnResize {
    column: SortColumn,
    start: Pixels,
    width: Pixels,
}

#[derive(Default)]
pub(in crate::desktop) struct TableColumns {
    layout: Layout,
    resize_dirty: bool,
    resizing: Option<ColumnResize>,
    pub open: bool,
    pub error: Option<String>,
}

impl TableColumns {
    pub fn load(catalog: &Path) -> io::Result<Self> {
        match fs::read(catalog.with_added_extension("columns.json")) {
            Ok(contents) => {
                let mut layout =
                    match serde_json::from_slice(&contents).map_err(io::Error::other)? {
                        SavedColumns::Current(layout) => layout,
                        SavedColumns::Legacy(hidden) => Layout {
                            hidden,
                            ..Layout::default()
                        },
                    };
                let mut seen = BTreeSet::new();
                layout.order.retain(|&column| seen.insert(column));
                layout.order.extend(
                    COLUMN_ORDER
                        .into_iter()
                        .filter(|column| !seen.contains(column)),
                );
                Ok(Self {
                    layout,
                    ..Self::default()
                })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, catalog: &Path) -> io::Result<()> {
        crate::desktop::preferences::write(catalog, "columns.json", &self.layout)
    }

    pub fn visible(&self, column: SortColumn) -> bool {
        column == SortColumn::Title || !self.layout.hidden.contains(&column)
    }

    pub(super) fn toggle(&mut self, column: SortColumn) {
        if column != SortColumn::Title && !self.layout.hidden.remove(&column) {
            self.layout.hidden.insert(column);
        }
    }
    pub(in crate::desktop) fn inspector_open(&self) -> bool {
        self.layout.inspector
    }

    pub(in crate::desktop) fn larger_rows(&self) -> bool {
        self.layout.larger_rows
    }

    pub(in crate::desktop) fn table_columns(
        &self,
        density: TableDensity,
    ) -> impl Iterator<Item = SortColumn> + '_ {
        const COMPACT: &[SortColumn] = &[
            SortColumn::Title,
            SortColumn::Artist,
            SortColumn::Key,
            SortColumn::Bpm,
        ];
        let order = if density == TableDensity::Split {
            COMPACT
        } else {
            &self.layout.order
        };
        order.iter().copied().filter(move |&column| {
            density == TableDensity::Split
                || self.visible(column)
                    && match density {
                        TableDensity::Compact => COMPACT.contains(&column),
                        TableDensity::Title => column == SortColumn::Title,
                        _ => true,
                    }
        })
    }

    fn width(&self, column: SortColumn) -> Option<f32> {
        let width = *self.layout.widths.get(&column)?;
        width.is_finite().then(|| width.clamp(32.0, 720.0))
    }

    fn move_to(&mut self, from: SortColumn, to: SortColumn) {
        let order = &mut self.layout.order;
        if let Some(source) = order.iter().position(|column| *column == from)
            && let Some(target) = order.iter().position(|column| *column == to)
            && source != target
        {
            let column = order.remove(source);
            order.insert(target, column);
        }
    }

    fn resize(&mut self, column: SortColumn, width: f32) -> bool {
        let width = width.clamp(32.0, 720.0).round();
        if self.width(column) == Some(width) {
            return false;
        }
        self.layout.widths.insert(column, width);
        self.resize_dirty = true;
        true
    }

    pub(in crate::desktop) fn table_cell(&self, column: SortColumn, density: TableDensity) -> Div {
        match density {
            TableDensity::Split => match column {
                SortColumn::Artist => div().w(relative(0.26)).min_w_0().pr_1(),
                SortColumn::Key => div().w_9().flex_none(),
                SortColumn::Bpm => div().w_12().flex_none(),
                _ => div().flex_1().min_w_0(),
            },
            TableDensity::Title => div().flex_1().min_w_0(),
            _ => self.cell(column),
        }
    }

    pub(in crate::desktop) fn cell(&self, column: SortColumn) -> Div {
        let saved = self.width(column);
        let flexible = matches!(
            column,
            SortColumn::Title | SortColumn::Artist | SortColumn::Album
        );
        let width = saved.unwrap_or_else(|| match column {
            SortColumn::Title => 238.0,
            SortColumn::Artist => 132.0,
            SortColumn::Album => 142.0,
            _ => SortColumn::FIXED
                .iter()
                .find(|&&(item, _)| item == column)
                .map_or(64.0, |&(_, size)| size),
        });
        div()
            .w(px(width))
            .min_w(if column == SortColumn::Title {
                px(72.0)
            } else {
                px(0.0)
            })
            .when(saved.is_none() && flexible, |cell| cell.flex_grow())
            .when(flexible || saved.is_some(), |cell| cell.flex_shrink())
            .when(!flexible && saved.is_none(), |cell| cell.flex_none())
    }
}

impl PreviewDeck {
    fn save_columns(&mut self) {
        if self
            .browser
            .sort_column()
            .is_some_and(|column| !self.columns.visible(column))
        {
            self.browser.sort(None);
            if let Some(row) = self.browser.selected_visible() {
                self.scroll.scroll_to_item(row, ScrollStrategy::Center);
            }
        }
        self.columns.error = self
            .columns
            .save(&self.library.path)
            .err()
            .map(|error| format!("Could not save columns: {error}"));
    }

    pub(in crate::desktop) fn set_track_inspector(&mut self, open: bool) {
        self.columns.layout.inspector = open;
        self.save_columns();
    }

    pub(in crate::desktop) fn resizable_track_heading(
        &self,
        column: SortColumn,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let entity = cx.weak_entity();
        self.columns
            .cell(column)
            .overflow_hidden()
            .id(("track-column", column as usize))
            .relative()
            .flex()
            .items_center()
            .child(
                self.sort_heading(TrackPane::Main, Some(column), column.label(), cx)
                    .flex_1()
                    .min_w_0()
                    .on_drag(ColumnDrag(column), |drag, _, _, cx| cx.new(|_| *drag)),
            )
            .child(
                div()
                    .w_2()
                    .h_5()
                    .flex_none()
                    .cursor_col_resize()
                    .border_r_1()
                    .border_color(rgb(LINE)),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let entity = entity.clone();
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                                && event.position.x >= bounds.right() - px(8.0)
                            {
                                let _ = entity.update(cx, |deck, cx| {
                                    deck.columns.resizing = Some(ColumnResize {
                                        column,
                                        start: event.position.x,
                                        width: bounds.size.width,
                                    });
                                    cx.stop_propagation();
                                });
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .drag_over::<ColumnDrag>(move |style, drag, _, _| {
                if drag.0 != column {
                    style.bg(rgb(SELECTED))
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |deck, drag: &ColumnDrag, _, cx| {
                if drag.0 != column {
                    deck.columns.move_to(drag.0, column);
                    deck.save_columns();
                    cx.notify();
                }
            }))
    }

    pub(in crate::desktop) fn track_column_resize_events(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let pointer = entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if let Some(view) = pointer.upgrade()
                        && view.read(cx).columns.resizing.is_some()
                    {
                        view.update(cx, |deck, cx| {
                            if event.dragging() {
                                deck.drag_track_column(event.position.x, cx);
                            } else {
                                deck.finish_column_resize(cx);
                            }
                        });
                    }
                });
                let pointer = entity.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && let Some(view) = pointer.upgrade()
                        && view.read(cx).columns.resizing.is_some()
                    {
                        view.update(cx, |deck, cx| {
                            deck.drag_track_column(event.position.x, cx);
                            deck.finish_column_resize(cx);
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn drag_track_column(&mut self, position: Pixels, cx: &mut Context<Self>) {
        let Some(drag) = self.columns.resizing else {
            return;
        };
        let delta = position - drag.start;
        if (f32::from(delta).abs() >= 1.0 || self.columns.resize_dirty)
            && self
                .columns
                .resize(drag.column, f32::from(drag.width + delta))
        {
            cx.notify();
        }
    }

    fn finish_column_resize(&mut self, cx: &mut Context<Self>) {
        self.columns.resizing = None;
        if std::mem::take(&mut self.columns.resize_dirty) {
            self.save_columns();
            cx.notify();
        }
    }

    pub(in crate::desktop) fn render_column_controls(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_3()
            .py_1()
            .bg(rgb(WELL))
            .border_t_1()
            .border_color(rgb(LINE))
            .children(
                [SortColumn::Artist, SortColumn::Album]
                    .into_iter()
                    .chain(SortColumn::FIXED.map(|(column, _)| column))
                    .map(|column| {
                        header_button(("show-track-column", column as usize), column.label())
                            .h_6()
                            .text_xs()
                            .when(self.columns.visible(column), |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.columns.toggle(column);
                                deck.save_columns();
                                cx.notify();
                            }))
                    }),
            )
            .child(self.inline_preview_toggle(cx))
            .child(
                header_button("track-row-size", "Larger rows")
                    .h_6()
                    .text_xs()
                    .when(self.columns.larger_rows(), |button| {
                        button.bg(rgb(SELECTED))
                    })
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.columns.layout.larger_rows = !deck.columns.layout.larger_rows;
                        deck.save_columns();
                        cx.notify();
                    })),
            )
            .when(
                self.performance.active && !self.played.is_empty(),
                |controls| {
                    controls.child(
                        header_button("clear-played-tracks", "Clear played")
                            .h_6()
                            .text_xs()
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.played.clear();
                                cx.notify();
                            })),
                    )
                },
            )
            .child(
                header_button("reset-track-columns", "Reset")
                    .h_6()
                    .text_xs()
                    .on_click(cx.listener(|deck, _, _, cx| {
                        let inspector = deck.columns.layout.inspector;
                        deck.columns.layout = Layout {
                            inspector,
                            ..Layout::default()
                        };
                        deck.columns.resize_dirty = false;
                        deck.columns.resizing = None;
                        deck.save_columns();
                        cx.notify();
                    })),
            )
            .when_some(self.columns.error.clone(), |row, error| {
                row.child(div().text_xs().text_color(rgb(WARNING)).child(error))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_browser_uses_a_subset_without_changing_saved_visibility() {
        let mut columns = TableColumns::default();
        columns.toggle(SortColumn::Key);
        let at = |width| {
            columns
                .table_columns(TableDensity::for_width(px(width)))
                .collect::<Vec<_>>()
        };
        assert_eq!(at(178.0), vec![SortColumn::Title]);
        assert_eq!(
            at(395.0),
            vec![SortColumn::Title, SortColumn::Artist, SortColumn::Bpm]
        );
        assert_eq!(
            columns
                .table_columns(TableDensity::Split)
                .collect::<Vec<_>>(),
            [
                SortColumn::Title,
                SortColumn::Artist,
                SortColumn::Key,
                SortColumn::Bpm
            ],
        );
        let full = at(900.0);
        assert!(full.contains(&SortColumn::Album));
        assert!(!full.contains(&SortColumn::Key));
    }

    #[test]
    fn legacy_visibility_is_preserved_when_column_widths_and_order_are_saved() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        fs::write(&catalog, [])?;
        fs::write(catalog.with_added_extension("columns.json"), b"[\"album\"]")?;
        let mut columns = TableColumns::load(&catalog)?;
        columns.move_to(SortColumn::Bpm, SortColumn::Title);
        columns.resize(SortColumn::Artist, 167.0);
        columns.save(&catalog)?;
        let columns = TableColumns::load(&catalog)?;
        assert_eq!(
            columns.table_columns(TableDensity::Full).next(),
            Some(SortColumn::Bpm)
        );
        assert_eq!(columns.width(SortColumn::Artist), Some(167.0));
        assert!(!columns.visible(SortColumn::Album));
        assert!(columns.visible(SortColumn::Title));
        Ok(())
    }
}
