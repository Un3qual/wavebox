use gpui::{
    Context, IntoElement,
    base::{h_flex, v_flex},
    div,
    prelude::*,
    px, rgb,
};

use crate::{
    catalog::reload_file_tags,
    desktop::{
        LINE, MUTED, Media, PreviewDeck, SortColumn, TrackId, TrackRow, WELL, header_button,
        style::control_hint,
    },
};

use super::read_metadata_rows;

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

    pub(in crate::desktop) fn inspected_track(&self) -> Option<&TrackRow> {
        let browser = if self.metadata.inspector.split && self.library.split_open {
            self.split_browser_tracks()
        } else {
            &self.main.browser
        };
        browser.selected.and_then(|index| browser.tracks.get(index))
    }

    pub(in crate::desktop) fn track_inspector_toggle(
        &self,
        cx: &Context<Self>,
    ) -> gpui::component::menu::PopupMenuItem {
        Self::menu_item(
            "Track info",
            |deck, _, _| {
                deck.set_track_inspector(!deck.track_inspector_visible());
            },
            cx,
        )
        .checked(self.track_inspector_visible())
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
        let title = div()
            .flex_1()
            .min_w_0()
            .text_sm()
            .truncate()
            .child("Track Info");
        let close = header_button("close-track-inspector", "×")
            .h_6()
            .w_6()
            .px_0()
            .tooltip(control_hint("Close track inspector"))
            .on_click(cx.listener(|deck, _, _, cx| {
                deck.set_track_inspector(false);
                cx.notify();
            }));
        let reload = reload_id.map(|id| {
            let label = if inspector.pending == Some(id) {
                "Reading…"
            } else {
                "Reload Tags"
            };
            let available = !self.library.busy && inspector.pending.is_none();
            header_button("inspector-reload-tags", label)
                .h_6()
                .px_1()
                .text_xs()
                .when(!available, |button| button.text_color(rgb(MUTED)))
                .tooltip(control_hint(
                    "Replace title, artist, album, genre and comments with file tags",
                ))
                .when(available, |button| {
                    button
                        .on_click(cx.listener(move |deck, _, _, cx| deck.reload_track_tags(id, cx)))
                })
        });
        let header = h_flex()
            .h(px(41.0))
            .flex_none()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(title)
            .children(reload)
            .child(close);
        let pane = v_flex()
            .w(px(crate::desktop::TRACK_INFO_WIDTH))
            .flex_none()
            .min_h_0()
            .bg(rgb(WELL))
            .border_l_1()
            .border_color(rgb(LINE))
            .child(header);
        let Some(track) = track else {
            return pane.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Select a track"),
            );
        };
        let fields = [
            SortColumn::Artist,
            SortColumn::Album,
            SortColumn::Bpm,
            SortColumn::Key,
            SortColumn::Genre,
            SortColumn::Rating,
            SortColumn::DateAdded,
            SortColumn::Comment,
        ];
        let file = match &track.media {
            Media::Local(path) => Some(path.display().to_string()),
            Media::Unavailable { location, .. } => Some(location.clone()),
            _ => None,
        };
        let message = inspector
            .message
            .as_ref()
            .filter(|(id, _)| Some(*id) == catalog_id);
        let artwork = self
            .track_artwork(track.id)
            .map(|cover| crate::desktop::artwork::artwork_thumbnail(cover, 56.0));
        let title = div()
            .text_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(track.title.clone());
        let details = v_flex()
            .id("track-inspector-details")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_2()
            .p_3()
            .children(artwork)
            .child(title)
            .children(fields.into_iter().filter_map(|column| {
                let value = column.text(track);
                (!value.is_empty()).then(|| detail_value(column.label(), value))
            }))
            .when(!track.my_tags.is_empty(), |detail| {
                detail.child(detail_value("My Tag", track.my_tags.join(", ")))
            })
            .children(file.map(|path| detail_value("File", path)))
            .children(message.map(|(_, message)| {
                div()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .pt_2()
                    .text_xs()
                    .child(message.clone())
            }));
        pane.child(details)
    }

    fn reload_track_tags(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.library.busy
            || self
                .inspected_track()
                .is_none_or(|track| track.id != TrackId::Catalog(id))
        {
            return;
        }
        self.metadata.inspector.pending = Some(id);
        self.metadata.inspector.message = None;
        let catalog = self.library.path.clone();
        self.library_task(
            crate::desktop::dialog::background(move || {
                reload_file_tags(&catalog, id)?;
                read_metadata_rows(&catalog, &[id])
            }),
            move |deck, result, cx| {
                deck.metadata.inspector.pending = None;
                let message = match result {
                    Ok(rows) => {
                        deck.refresh_metadata_rows(rows, cx);
                        "File tags reloaded".to_owned()
                    }
                    Err(error) => format!("Could not reload tags: {error}"),
                };
                deck.metadata.inspector.message = Some((id, message));
            },
            cx,
        );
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
