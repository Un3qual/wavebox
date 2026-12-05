use std::collections::HashMap;

use gpui::{Context, IntoElement, ScrollStrategy, div, prelude::*, px, rgb};

use crate::{
    catalog::{catalog_metadata_rows, reload_file_tags},
    desktop::{
        LINE, MUTED, Media, PreviewDeck, SELECTED, SortColumn, TrackId, TrackRow, WELL,
        header_button,
    },
};

#[derive(Default)]
pub(super) struct Inspector {
    split: bool,
    pending: Option<i64>,
    message: Option<(i64, String)>,
}

impl PreviewDeck {
    pub(in crate::desktop) fn use_split_track_inspector(&mut self, split: bool) {
        self.metadata.inspector.split = split;
    }

    pub(in crate::desktop) fn track_inspector_visible(&self) -> bool {
        !self.performance.active && self.columns.inspector_open()
    }

    fn inspected_track(&self) -> Option<&TrackRow> {
        let browser = if self.metadata.inspector.split && self.library.split.open() {
            self.split_browser_tracks()
        } else {
            &self.browser
        };
        browser.selected.and_then(|index| browser.tracks.get(index))
    }

    pub(in crate::desktop) fn track_inspector_toggle(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        header_button("track-inspector-toggle", "Info")
            .px_2()
            .text_xs()
            .when(self.track_inspector_visible(), |button| {
                button.bg(rgb(SELECTED))
            })
            .tooltip(|_, cx| {
                cx.new(|_| crate::desktop::style::ControlHint("Track inspector"))
                    .into()
            })
            .on_click(cx.listener(|deck, _, _, cx| {
                deck.set_track_inspector(!deck.track_inspector_visible());
                cx.notify();
            }))
    }

    pub(in crate::desktop) fn render_track_inspector(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let track = self.inspected_track();
        let inspector = &self.metadata.inspector;
        let catalog_id = track.and_then(|track| match track.id {
            TrackId::Catalog(id) => Some(id),
            _ => None,
        });
        let reload_id =
            catalog_id.filter(|_| matches!(track.map(|track| &track.media), Some(Media::Local(_))));
        div().w(px(218.0)).flex_none().min_h_0().flex().flex_col().bg(rgb(WELL)).border_l_1().border_color(rgb(LINE))
            .child(div().h(px(41.0)).flex_none().flex().items_center().gap_1().px_2()
                .border_b_1().border_color(rgb(LINE))
                .child(div().flex_1().min_w_0().text_sm().truncate().child("Track Info"))
                .when_some(reload_id, |row, id| {
                    let busy = inspector.pending == Some(id);
                    let available = !self.library.busy && inspector.pending.is_none();
                    row.child(header_button("inspector-reload-tags", if busy { "Reading…" } else { "Reload Tags" })
                        .h_6().px_1().text_xs()
                        .when(!available, |button| button.text_color(rgb(MUTED)))
                        .tooltip(|_, cx| cx.new(|_| crate::desktop::style::ControlHint("Replace title, artist, album, genre and comments with file tags")).into())
                        .when(available, |button| button.on_click(cx.listener(move |deck, _, _, cx| {
                            deck.reload_track_tags(id, cx);
                        }))))
                })
                .child(header_button("close-track-inspector", "×").h_6().w_6().px_0()
                    .tooltip(|_, cx| cx.new(|_| crate::desktop::style::ControlHint("Close track inspector")).into())
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.set_track_inspector(false);
                        cx.notify();
                    }))))
            .when(track.is_none(), |pane| pane.child(div().p_3().text_xs().text_color(rgb(MUTED)).child("Select a track")))
            .when_some(track, |pane, track| pane.child(
                div().id("track-inspector-details").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap_2().p_3()
                    .when_some(track.artwork(), |detail, cover| detail.child(crate::desktop::artwork::artwork_thumbnail(cover, 56.0)))
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(track.title.clone()))
                    .children([SortColumn::Artist, SortColumn::Album, SortColumn::Bpm, SortColumn::Key,
                        SortColumn::Genre, SortColumn::Rating, SortColumn::DateAdded, SortColumn::Comment]
                        .into_iter().filter_map(|column| {
                            let value = column.text(track);
                            (!value.is_empty()).then(|| detail_value(column.label(), value))
                        }))
                    .when(!track.my_tags.is_empty(), |detail| detail.child(detail_value("My Tag", track.my_tags.join(", "))))
                    .when_some(match &track.media {
                        Media::Local(path) => Some(path.display().to_string()),
                        Media::Unavailable { location, .. } => Some(location.clone()),
                        _ => None,
                    }, |detail, path| detail.child(detail_value("File", path)))
                    .when_some(inspector.message.as_ref().filter(|(id, _)| Some(*id) == catalog_id), |detail, (_, message)| {
                        detail.child(div().border_t_1().border_color(rgb(LINE)).pt_2().text_xs().child(message.clone()))
                    }),
            ))
    }

    fn reload_track_tags(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.library.busy
            || !self
                .inspected_track()
                .is_some_and(|track| track.id == TrackId::Catalog(id))
        {
            return;
        }
        self.library.busy = true;
        self.metadata.inspector.pending = Some(id);
        self.metadata.inspector.message = None;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    reload_file_tags(&catalog, id)?;
                    catalog_metadata_rows(&catalog, &[id]).map(|rows| {
                        rows.into_iter()
                            .map(|row| (row.id, TrackRow::from(row)))
                            .collect::<HashMap<_, _>>()
                    })
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.metadata.inspector.pending = None;
                let message = match result {
                    Ok(rows) => {
                        deck.apply_metadata_rows(rows);
                        deck.refresh_split_browser(cx);
                        if let Some(row) = deck.browser.selected_visible() {
                            deck.scroll.scroll_to_item(row, ScrollStrategy::Center);
                        }
                        "File tags reloaded".to_owned()
                    }
                    Err(error) => format!("Could not reload tags: {error}"),
                };
                deck.metadata.inspector.message = Some((id, message));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn detail_value(label: &'static str, value: String) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_0()
        .text_xs()
        .child(div().text_color(rgb(MUTED)).child(label))
        .child(div().min_w_0().child(value))
}
