use std::{collections::BTreeSet, fs, io, path::Path};

use gpui::{Context, IntoElement, ScrollStrategy, div, prelude::*, rgb};

use super::{
    super::{LINE, PreviewDeck, SELECTED, WARNING, WELL, header_button},
    SortColumn,
};

pub(in crate::desktop) struct TableColumns {
    hidden: BTreeSet<SortColumn>,
    pub open: bool,
    pub error: Option<String>,
}

impl Default for TableColumns {
    fn default() -> Self {
        Self {
            hidden: BTreeSet::from([SortColumn::DateAdded, SortColumn::Comment]),
            open: false,
            error: None,
        }
    }
}

impl TableColumns {
    pub fn load(catalog: &Path) -> io::Result<Self> {
        match fs::read(catalog.with_added_extension("columns.json")) {
            Ok(contents) => Ok(Self {
                hidden: serde_json::from_slice(&contents).map_err(io::Error::other)?,
                ..Self::default()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, catalog: &Path) -> io::Result<()> {
        if !catalog.try_exists()? {
            return Ok(());
        }
        let path = catalog.with_added_extension("columns.json");
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(file.as_file_mut(), &self.hidden).map_err(io::Error::other)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }

    pub fn visible(&self, column: SortColumn) -> bool {
        column == SortColumn::Title || !self.hidden.contains(&column)
    }

    pub(super) fn toggle(&mut self, column: SortColumn) {
        if column != SortColumn::Title && !self.hidden.remove(&column) {
            self.hidden.insert(column);
        }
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
            .when(!self.performance.active, |controls| {
                controls.child(self.inline_preview_toggle(cx))
            })
            .child(
                header_button("reset-track-columns", "Reset")
                    .h_6()
                    .text_xs()
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.columns = TableColumns {
                            open: true,
                            ..TableColumns::default()
                        };
                        deck.save_columns();
                        cx.notify();
                    })),
            )
            .when_some(self.columns.error.clone(), |row, error| {
                row.child(div().text_xs().text_color(rgb(WARNING)).child(error))
            })
    }
}
