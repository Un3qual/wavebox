mod inspector;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

use gpui::{Context, Entity, IntoElement, ScrollStrategy, Window, div, prelude::*, px, rgb};

use crate::{
    MyTagEdit, TrackColor, TrackMetadataEdit,
    catalog::{self, catalog_metadata_rows},
    edit_catalog_metadata,
};

use super::{
    LINE, MUTED, PreviewDeck, SELECTED, TextField, TrackId, TrackRow, WARNING, header_button,
};

type MetadataRows = HashMap<i64, TrackRow>;

pub(super) struct MetadataChange {
    pub count: usize,
    pub rows: catalog::Result<MetadataRows>,
}

pub(super) fn edit_metadata_and_read_rows(
    catalog: &Path,
    ids: &[i64],
    edit: &TrackMetadataEdit,
) -> catalog::Result<MetadataChange> {
    let count = edit_catalog_metadata(catalog, ids, edit)?;
    Ok(MetadataChange {
        count,
        rows: read_metadata_rows(catalog, ids),
    })
}

fn read_metadata_rows(catalog: &Path, ids: &[i64]) -> catalog::Result<MetadataRows> {
    Ok(catalog_metadata_rows(catalog, ids)?
        .into_iter()
        .map(|row| (row.id, TrackRow::from(row)))
        .collect())
}

const LABELS: [&str; 6] = ["Title", "Artist", "Album", "Genre", "Comments", "Rating"];
const FIELD_IDS: [&str; 6] = [
    "metadata-title",
    "metadata-artist",
    "metadata-album",
    "metadata-genre",
    "metadata-comment",
    "metadata-rating",
];
const TOGGLE_IDS: [&str; 6] = [
    "edit-title",
    "edit-artist",
    "edit-album",
    "edit-genre",
    "edit-comment",
    "edit-rating",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum TagAction {
    Assign,
    Remove,
}

pub(super) struct MetadataEditor {
    inspector: inspector::Inspector,
    fields: [Entity<TextField>; 6],
    values: [Option<String>; 6],
    enabled: [bool; 6],
    tag: Entity<TextField>,
    tag_action: Option<TagAction>,
    tags: BTreeMap<String, usize>,
    common_color: Option<Option<TrackColor>>,
    color: Option<Option<TrackColor>>,
    pub(super) artwork: super::artwork::ArtworkEditor,
    ids: Vec<i64>,
    saving: bool,
    error: Option<String>,
}

impl MetadataEditor {
    pub fn new(cx: &mut Context<PreviewDeck>) -> Self {
        Self {
            inspector: Default::default(),
            fields: std::array::from_fn(|index| {
                cx.new(|cx| TextField::new(FIELD_IDS[index], "TrackMetadata", LABELS[index], cx))
            }),
            values: Default::default(),
            enabled: [false; 6],
            tag: cx.new(|cx| TextField::new("metadata-my-tag", "TrackMetadata", "Tag name", cx)),
            tag_action: None,
            tags: BTreeMap::new(),
            common_color: None,
            color: None,
            artwork: super::artwork::ArtworkEditor::default(),
            ids: Vec::new(),
            saving: false,
            error: None,
        }
    }

    pub fn is_open(&self) -> bool {
        !self.ids.is_empty()
    }

    pub fn close(&mut self) {
        if !self.saving && !self.artwork.busy {
            self.ids.clear();
            self.artwork = Default::default();
        }
    }

    pub(super) fn artwork_target(&self) -> Option<i64> {
        match self.ids.as_slice() {
            [id] => Some(*id),
            _ => None,
        }
    }

    fn edit(&self, cx: &Context<PreviewDeck>) -> Result<TrackMetadataEdit, &'static str> {
        if self.fields.iter().any(|field| field.read(cx).composing())
            || self.tag.read(cx).composing()
        {
            return Err("Finish text composition before saving");
        }
        let text = |index: usize| {
            self.enabled[index].then(|| self.fields[index].read(cx).text.trim().to_owned())
        };
        let rating = text(5)
            .map(|rating_text| {
                if rating_text.is_empty() {
                    return Ok(0);
                }
                rating_text
                    .parse::<u8>()
                    .ok()
                    .filter(|rating| *rating <= 5)
                    .ok_or("Enter a rating from 0 to 5 stars")
            })
            .transpose()?;
        let my_tag = self
            .tag_action
            .map(|action| {
                let name = self.tag.read(cx).text.trim();
                if name.is_empty() {
                    return Err("Enter a My Tag name");
                }
                Ok(match action {
                    TagAction::Assign => MyTagEdit::Assign(name.to_owned()),
                    TagAction::Remove => MyTagEdit::Remove(name.to_owned()),
                })
            })
            .transpose()?;
        Ok(TrackMetadataEdit {
            title: text(0),
            artist: text(1),
            album: text(2),
            genre: text(3),
            comment: text(4),
            rating,
            color: self.color,
            my_tag,
        })
    }
}

impl TrackRow {
    fn metadata_values(&self) -> [String; 6] {
        [
            self.title.clone(),
            self.artist.clone().unwrap_or_default(),
            self.album.clone().unwrap_or_default(),
            self.genre.clone().unwrap_or_default(),
            self.comment.clone().unwrap_or_default(),
            self.rating
                .map(|rating| rating.to_string())
                .unwrap_or_default(),
        ]
    }

    pub(super) fn update_metadata_from(&mut self, track: &Self) {
        self.title.clone_from(&track.title);
        self.artist.clone_from(&track.artist);
        self.album.clone_from(&track.album);
        self.genre.clone_from(&track.genre);
        self.comment.clone_from(&track.comment);
        self.rating = track.rating;
        self.color = track.color;
        self.my_tags.clone_from(&track.my_tags);
    }
}

impl PreviewDeck {
    fn selected_metadata_tracks(&self) -> impl Iterator<Item = (i64, &TrackRow)> {
        self.browser.selected_positions().filter_map(|index| {
            let track = self.browser.tracks.get(index)?;
            let TrackId::Catalog(id) = track.id else {
                return None;
            };
            Some((id, track))
        })
    }

    pub(super) fn has_metadata_selection(&self) -> bool {
        self.selected_metadata_tracks().next().is_some()
    }

    pub(super) fn open_metadata(&mut self, cx: &mut Context<Self>) {
        if self.library.busy || self.performance.active || self.metadata.is_open() {
            return;
        }
        let mut tracks = self.selected_metadata_tracks();
        let Some((first, track)) = tracks.next() else {
            return;
        };
        let mut ids = BTreeSet::from([first]);
        let mut values = track.metadata_values().map(Some);
        let mut common_color = Some(track.color);
        let mut tags: BTreeMap<_, _> = track.my_tags.iter().cloned().map(|tag| (tag, 1)).collect();
        for (id, track) in tracks {
            if ids.insert(id) {
                for (common, value) in values.iter_mut().zip(track.metadata_values()) {
                    if common.as_ref().is_some_and(|common| common != &value) {
                        *common = None;
                    }
                }
                if common_color != Some(track.color) {
                    common_color = None;
                }
                for tag in &track.my_tags {
                    *tags.entry(tag.clone()).or_default() += 1;
                }
            }
        }
        self.metadata.ids = ids.into_iter().collect();
        self.metadata.values = values;
        self.metadata.enabled = [false; 6];
        self.metadata.tags = tags;
        self.metadata.tag_action = None;
        self.metadata
            .tag
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.metadata.common_color = common_color;
        self.metadata.color = None;
        self.open_artwork_editor(cx);
        self.metadata.error = None;
        cx.notify();
    }

    fn toggle_metadata_field(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.metadata.saving {
            return;
        }
        let field = &self.metadata.fields[index];
        self.metadata.enabled[index] = !self.metadata.enabled[index];
        if self.metadata.enabled[index] {
            let current = self.metadata.values[index].clone().unwrap_or_default();
            field.update(cx, |input, cx| input.set_text(current, cx));
            field.read(cx).focus.focus(window);
        } else {
            self.table_focus.focus(window);
        }
        cx.notify();
    }

    fn save_metadata(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.busy || self.metadata.artwork.busy || !self.metadata.is_open() {
            return;
        }
        let edit = match self.metadata.edit(cx) {
            Ok(edit) if edit.is_empty() => return,
            Ok(edit) => edit,
            Err(error) => {
                self.metadata.error = Some(error.into());
                cx.notify();
                return;
            }
        };
        self.table_focus.focus(window);
        self.metadata.saving = true;
        self.metadata.error = None;
        self.library.busy = true;
        let catalog = self.library.path.clone();
        let ids = self.metadata.ids.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { edit_metadata_and_read_rows(&catalog, &ids, &edit) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.metadata.saving = false;
                match result {
                    Ok(MetadataChange { count, rows }) => {
                        deck.metadata.close();
                        deck.refresh_my_tag_library(cx);
                        deck.library.message = Some(match rows {
                            Ok(rows) => {
                                deck.refresh_metadata_rows(rows, cx);
                                format!("Metadata saved for {count} tracks")
                            }
                            Err(error) => {
                                format!("Metadata saved · Could not refresh the library: {error}")
                            }
                        });
                    }
                    Err(error) => {
                        deck.metadata.error = Some(format!("Could not save metadata: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn refresh_metadata_rows(&mut self, rows: MetadataRows, cx: &mut Context<Self>) {
        let update = |track: &mut TrackRow| {
            if let TrackId::Catalog(id) = track.id
                && let Some(row) = rows.get(&id)
            {
                track.update_metadata_from(row);
            }
        };
        for track in &mut self.browser.tracks {
            update(track);
        }
        if let Some(loaded) = &mut self.loaded {
            update(&mut loaded.track);
        }
        self.performance.refresh_track_metadata(&rows);
        self.browser.refresh();
        self.refresh_collection_categories();
        self.refresh_split_browser(cx);
        if let Some(position) = self.browser.selected_visible() {
            self.scroll.scroll_to_item(position, ScrollStrategy::Center);
        }
    }

    pub(super) fn metadata_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = &self.metadata;
        let save_label = if editor.saving {
            "Saving…"
        } else {
            "Save Metadata"
        };
        let enabled = (editor.enabled.iter().any(|enabled| *enabled)
            || editor.tag_action.is_some()
            || editor.color.is_some())
            && !editor.saving
            && !editor.artwork.busy;
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(format!("Metadata · {} selected", editor.ids.len())),
                    )
                    .child(
                        header_button("metadata-cancel", "Cancel")
                            .h_7()
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.metadata.close();
                                deck.table_focus.focus(window);
                                cx.notify();
                            })),
                    )
                    .child(
                        header_button("metadata-save", save_label)
                            .h_7()
                            .when(!enabled, |button| button.text_color(rgb(MUTED)))
                            .when(enabled, |button| {
                                button.on_click(
                                    cx.listener(|deck, _, window, cx| {
                                        deck.save_metadata(window, cx)
                                    }),
                                )
                            }),
                    ),
            )
            .children((0..2).map(|row| {
                div()
                    .flex()
                    .gap_2()
                    .children((row * 3..row * 3 + 3).map(|index| {
                        let checked = editor.enabled[index];
                        let label = if index == 5 {
                            "Rating (0–5)"
                        } else {
                            LABELS[index]
                        };
                        let value = match editor.values[index].as_deref() {
                            Some("") => "—",
                            Some(value) => value,
                            None => "Mixed",
                        };
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                header_button(
                                    TOGGLE_IDS[index],
                                    format!("{} {label}", if checked { "☑" } else { "☐" }),
                                )
                                .h_6()
                                .px_1()
                                .justify_start()
                                .text_xs()
                                .when(checked, |button| button.bg(rgb(SELECTED)))
                                .on_click(cx.listener(
                                    move |deck, _, window, cx| {
                                        deck.toggle_metadata_field(index, window, cx)
                                    },
                                )),
                            )
                            .child(if checked {
                                div().child(editor.fields[index].clone())
                            } else {
                                div()
                                    .h(px(32.0))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .truncate()
                                    .text_color(rgb(MUTED))
                                    .child(value.to_owned())
                            })
                    }))
            }))
            .child(self.classification_controls(cx))
            .when(editor.artwork_target().is_some(), |panel| {
                panel.child(self.artwork_controls(cx))
            })
            .when_some(editor.error.as_ref(), |panel, error| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(WARNING))
                        .child(error.clone()),
                )
            })
    }

    fn classification_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = &self.metadata;
        let current_color = match editor.common_color {
            Some(Some(color)) => color.name(),
            Some(None) => "Uncolored",
            None => "Mixed",
        };
        let color_ids = [
            "track-pink",
            "track-red",
            "track-orange",
            "track-yellow",
            "track-green",
            "track-aqua",
            "track-blue",
            "track-purple",
        ];
        let tags = editor
            .tags
            .iter()
            .map(|(tag, count)| {
                if *count == editor.ids.len() {
                    tag.clone()
                } else {
                    format!("{tag} ({count})")
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .child(
                        div()
                            .text_color(rgb(MUTED))
                            .child(format!("Color · {current_color}")),
                    )
                    .children(
                        [
                            ("track-color-keep", "Keep", None),
                            ("track-color-clear", "Clear", Some(None)),
                        ]
                        .into_iter()
                        .map(|(id, label, choice)| {
                            header_button(id, label)
                                .h_6()
                                .px_2()
                                .when(editor.color == choice, |button| button.bg(rgb(SELECTED)))
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    if !deck.metadata.saving {
                                        deck.metadata.color = choice;
                                        cx.notify();
                                    }
                                }))
                        }),
                    )
                    .children(
                        TrackColor::PALETTE
                            .into_iter()
                            .zip(color_ids)
                            .map(|(color, id)| {
                                header_button(id, color.name())
                                    .h_6()
                                    .px_2()
                                    .text_color(rgb(color.display_rgb()))
                                    .when(editor.color == Some(Some(color)), |button| {
                                        button.bg(rgb(SELECTED))
                                    })
                                    .on_click(cx.listener(move |deck, _, _, cx| {
                                        if !deck.metadata.saving {
                                            deck.metadata.color = Some(Some(color));
                                            cx.notify();
                                        }
                                    }))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(div().text_color(rgb(MUTED)).child("My Tag"))
                    .child(div().w(px(128.0)).child(editor.tag.clone()))
                    .children(
                        [
                            ("assign-my-tag", "Assign", TagAction::Assign),
                            ("remove-my-tag", "Remove", TagAction::Remove),
                        ]
                        .into_iter()
                        .map(|(id, label, action)| {
                            header_button(id, label)
                                .h_6()
                                .px_2()
                                .when(editor.tag_action == Some(action), |button| {
                                    button.bg(rgb(SELECTED))
                                })
                                .on_click(cx.listener(move |deck, _, window, cx| {
                                    if !deck.metadata.saving {
                                        let active = deck.metadata.tag_action != Some(action);
                                        deck.metadata.tag_action = active.then_some(action);
                                        if active {
                                            deck.metadata.tag.read(cx).focus.focus(window);
                                        }
                                        cx.notify();
                                    }
                                }))
                        }),
                    )
                    .when(!tags.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(MUTED))
                                .child(tags),
                        )
                    }),
            )
    }
}
