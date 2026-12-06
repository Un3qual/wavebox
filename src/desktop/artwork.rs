use std::{collections::BTreeMap, path::Path, sync::Arc, time::Instant};

use gpui::{
    App, AsyncApp, Context, Image, ImageFormat, ObjectFit, RenderImage, Task, div, img, prelude::*,
    px, rgb,
};

use crate::{
    ArtworkEdit, ArtworkFormat, ArtworkImage, catalog::Result, catalog_track_artwork,
    edit_track_artwork,
};

use super::{MUTED, PreviewDeck, Side, TrackId, WARNING, WaveDeck, header_button};

type Cover = Arc<RenderImage>;
const CACHE_SIZE: usize = 128 + Side::ALL.len() + 3;

#[derive(Default)]
pub(super) struct ArtworkCache(BTreeMap<TrackId, (Instant, CachedCover)>);

enum CachedCover {
    Loading { _task: Task<()> },
    Ready(Option<Cover>),
}

#[derive(Default)]
pub(super) struct ArtworkEditor {
    pub busy: bool,
    error: Option<String>,
}

#[derive(Clone, Copy)]
enum CoverCommand {
    Choose,
    Hide,
    Embedded,
}

fn artwork_decoder(
    cx: &App,
) -> impl FnOnce(&ArtworkImage) -> Result<Cover> + Send + 'static + use<> {
    let renderer = cx.svg_renderer();
    move |artwork| {
        let format = match artwork.format() {
            ArtworkFormat::Png => ImageFormat::Png,
            ArtworkFormat::Jpeg => ImageFormat::Jpeg,
        };
        Image::from_bytes(format, artwork.bytes().to_vec())
            .to_image_data(renderer)
            .map_err(|error| error.to_string().into())
    }
}

fn read_cover(
    catalog: &Path,
    id: i64,
    decode: impl FnOnce(&ArtworkImage) -> Result<Cover>,
) -> Result<Option<Cover>> {
    catalog_track_artwork(catalog, id)?
        .map(|image| decode(&image))
        .transpose()
}

pub(super) fn artwork_thumbnail(cover: Cover, width: f32) -> impl IntoElement {
    img(cover)
        .size(px(width))
        .flex_none()
        .rounded_sm()
        .object_fit(ObjectFit::Cover)
}

impl PreviewDeck {
    pub(super) fn track_artwork(&self, id: TrackId) -> Option<Cover> {
        match &self.artwork.0.get(&id)?.1 {
            CachedCover::Ready(cover) => cover.clone(),
            CachedCover::Loading { .. } => None,
        }
    }

    pub(super) fn request_active_artwork(&mut self, cx: &mut Context<Self>) {
        for id in self.active_artwork() {
            self.request_track_artwork(id, cx);
        }
    }

    fn active_artwork(&self) -> impl Iterator<Item = TrackId> + Clone + use<> {
        let loaded = |target| {
            self.deck_state(target)
                .loaded
                .as_ref()
                .map(|loaded| loaded.track.id)
        };
        [
            loaded(WaveDeck::Preview),
            self.metadata.artwork_target().map(TrackId::Catalog),
            self.track_inspector_visible()
                .then(|| self.inspected_track())
                .flatten()
                .map(|track| track.id),
        ]
        .into_iter()
        .chain(Side::ALL.map(|side| loaded(WaveDeck::Performance(side))))
        .flatten()
    }

    pub(super) fn request_track_artwork(&mut self, id: TrackId, cx: &mut Context<Self>) {
        let TrackId::Catalog(catalog_id) = id else {
            return;
        };
        if self.artwork.0.contains_key(&id)
            || self.artwork.0.len() == CACHE_SIZE && !self.evict_artwork(false)
        {
            return;
        }
        let catalog = self.library.path.clone();
        let decode = artwork_decoder(cx);
        let task = cx.spawn(async move |view, cx| {
            let cover = cx
                .background_executor()
                .spawn(async move { read_cover(&catalog, catalog_id, decode).ok().flatten() })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.set_track_artwork(id, cover);
                cx.notify();
            });
        });
        self.artwork
            .0
            .insert(id, (Instant::now(), CachedCover::Loading { _task: task }));
    }

    fn set_track_artwork(&mut self, id: TrackId, cover: Option<Cover>) {
        if self.artwork.0.len() == CACHE_SIZE && !self.artwork.0.contains_key(&id) {
            self.evict_artwork(true);
        }
        self.artwork
            .0
            .insert(id, (Instant::now(), CachedCover::Ready(cover)));
    }

    fn evict_artwork(&mut self, cancel_pending: bool) -> bool {
        let active = self.active_artwork();
        let victim = self
            .artwork
            .0
            .iter()
            .filter(|(id, (_, cover))| {
                !active.clone().any(|track| track == **id)
                    && (cancel_pending || matches!(cover, CachedCover::Ready(_)))
            })
            .min_by_key(|(_, (time, _))| *time)
            .map(|(&id, _)| id);
        victim.and_then(|id| self.artwork.0.remove(&id)).is_some()
    }

    pub(super) fn artwork_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = &self.metadata.artwork;
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .child("Artwork")
            .when_some(
                self.metadata
                    .artwork_target()
                    .and_then(|id| self.track_artwork(TrackId::Catalog(id))),
                |row, cover| row.child(artwork_thumbnail(cover, 30.0)),
            );
        let row = if editor.busy {
            row.child(div().text_color(rgb(MUTED)).child("Saving…"))
        } else {
            row.children(
                [
                    (
                        "choose-cover-artwork",
                        "Choose image…",
                        CoverCommand::Choose,
                    ),
                    ("hide-cover-artwork", "Hide", CoverCommand::Hide),
                    (
                        "restore-embedded-artwork",
                        "Use embedded",
                        CoverCommand::Embedded,
                    ),
                ]
                .map(|(id, label, command)| {
                    header_button(id, label)
                        .h_6()
                        .px_2()
                        .on_click(cx.listener(move |deck, _, _, cx| deck.update_cover(command, cx)))
                }),
            )
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs()
            .child(row)
            .when_some(editor.error.clone(), |panel, error| {
                panel.child(div().text_color(rgb(WARNING)).child(error))
            })
    }

    fn update_cover(&mut self, command: CoverCommand, cx: &mut Context<Self>) {
        let Some(id) = self.metadata.artwork_target() else {
            return;
        };
        if self.library.busy || self.metadata.artwork.busy {
            return;
        }
        self.metadata.artwork.busy = true;
        self.metadata.artwork.error = None;
        let chooser = matches!(command, CoverCommand::Choose).then(|| {
            super::dialog::open(cx, super::dialog::Open::File, "Choose a PNG or JPEG cover")
        });
        let hide = matches!(command, CoverCommand::Hide);
        let catalog = self.library.path.clone();
        let decode = artwork_decoder(cx);
        self.run_task(
            async move |_, cx: &mut AsyncApp| -> Result<Option<Option<Cover>>> {
                let image_path = if let Some(chooser) = chooser {
                    let Some(path) = chooser.await? else {
                        return Ok(None);
                    };
                    Some(path)
                } else {
                    None
                };
                cx.background_executor()
                    .spawn(async move {
                        let cover = if let Some(path) = image_path {
                            let image = ArtworkImage::from_file(&path)?;
                            let cover = decode(&image)?;
                            edit_track_artwork(&catalog, id, ArtworkEdit::Set(&image))?;
                            Some(cover)
                        } else if hide {
                            edit_track_artwork(&catalog, id, ArtworkEdit::Hide)?;
                            None
                        } else {
                            edit_track_artwork(&catalog, id, ArtworkEdit::UseEmbedded)?;
                            read_cover(&catalog, id, decode).ok().flatten()
                        };
                        Ok(Some(cover))
                    })
                    .await
            },
            move |deck, result, _| {
                deck.metadata.artwork.busy = false;
                match result {
                    Ok(Some(cover)) => {
                        deck.set_track_artwork(TrackId::Catalog(id), cover);
                        deck.library.message = Some("Artwork saved in the catalog".into());
                    }
                    Ok(None) => {}
                    Err(error) => deck.metadata.artwork.error = Some(error.to_string()),
                }
            },
            cx,
        );
    }
}
