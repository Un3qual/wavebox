use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::Arc,
};

use gpui::{
    App, Context, Image, ImageFormat, ObjectFit, RenderImage, Task, div, img, prelude::*, px, rgb,
};

use crate::{
    ArtworkEdit, ArtworkFormat, ArtworkImage, catalog::Result, catalog_track_artwork,
    edit_track_artwork,
};

use super::{MUTED, PreviewDeck, Side, TrackId, WARNING, WaveDeck, header_button};

type Cover = Arc<RenderImage>;
const CACHE_SIZE: usize = 128;
const ACTIVE_COVERS: usize = Side::ALL.len() + 3;

#[derive(Default)]
pub(super) struct ArtworkCache {
    covers: BTreeMap<i64, CachedCover>,
    order: VecDeque<i64>,
}

enum CachedCover {
    Loading { _task: Task<()> },
    Ready(Option<Cover>),
}

#[derive(Default)]
pub(super) struct ArtworkEditor {
    pub busy: bool,
    error: Option<String>,
}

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
        let TrackId::Catalog(id) = id else {
            return None;
        };
        match self.artwork.covers.get(&id)? {
            CachedCover::Ready(cover) => cover.clone(),
            CachedCover::Loading { .. } => None,
        }
    }

    pub(super) fn request_track_artwork(&mut self, id: TrackId, cx: &mut Context<Self>) {
        let TrackId::Catalog(id) = id else {
            return;
        };
        if self.artwork.covers.len() >= self.artwork.order.len() + CACHE_SIZE
            && !self.artwork_in_use(id)
        {
            return;
        }
        self.artwork.covers.entry(id).or_insert_with(|| {
            let catalog = self.library.path.clone();
            let decode = artwork_decoder(cx);
            let task = cx.spawn(async move |view, cx| {
                let cover = cx
                    .background_executor()
                    .spawn(async move { read_cover(&catalog, id, decode).ok().flatten() })
                    .await;
                let _ = view.update(cx, |deck, cx| {
                    deck.set_track_artwork(id, cover);
                    cx.notify();
                });
            });
            CachedCover::Loading { _task: task }
        });
    }

    fn set_track_artwork(&mut self, id: i64, cover: Option<Cover>) {
        if matches!(
            self.artwork.covers.insert(id, CachedCover::Ready(cover)),
            Some(CachedCover::Ready(_))
        ) {
            self.artwork.order.retain(|cached| *cached != id);
        }
        self.artwork.order.push_back(id);
        if self.artwork.order.len() > CACHE_SIZE + ACTIVE_COVERS
            && let Some(index) = self
                .artwork
                .order
                .iter()
                .position(|id| !self.artwork_in_use(*id))
            && let Some(expired) = self.artwork.order.remove(index)
        {
            self.artwork.covers.remove(&expired);
        }
    }

    fn artwork_in_use(&self, id: i64) -> bool {
        self.metadata.artwork_target() == Some(id)
            || self.track_inspector_visible()
                && self
                    .inspected_track()
                    .is_some_and(|track| track.id == TrackId::Catalog(id))
            || std::iter::once(WaveDeck::Preview)
                .chain(Side::ALL.map(WaveDeck::Performance))
                .any(|target| {
                    self.deck_state(target)
                        .loaded
                        .as_ref()
                        .is_some_and(|loaded| loaded.track.id == TrackId::Catalog(id))
                })
    }

    pub(super) fn open_artwork_editor(&mut self, cx: &mut Context<Self>) {
        self.metadata.artwork = ArtworkEditor::default();
        if let Some(id) = self.metadata.artwork_target() {
            self.request_track_artwork(TrackId::Catalog(id), cx);
        }
    }

    pub(super) fn artwork_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = &self.metadata.artwork;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child("Artwork")
                    .when_some(
                        self.metadata
                            .artwork_target()
                            .and_then(|id| self.track_artwork(TrackId::Catalog(id))),
                        |row, cover| row.child(artwork_thumbnail(cover, 30.0)),
                    )
                    .when(editor.busy, |row| {
                        row.child(div().text_color(rgb(MUTED)).child("Saving…"))
                    })
                    .when(!editor.busy, |row| {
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
                            .into_iter()
                            .map(|(id, label, command)| {
                                header_button(id, label).h_6().px_2().on_click(cx.listener(
                                    move |deck, _, _, cx| {
                                        deck.update_cover(&command, cx);
                                    },
                                ))
                            }),
                        )
                    }),
            )
            .when_some(editor.error.clone(), |panel, error| {
                panel.child(div().text_color(rgb(WARNING)).child(error))
            })
    }

    fn update_cover(&mut self, command: &CoverCommand, cx: &mut Context<Self>) {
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
        cx.spawn(async move |view, cx| {
            let result: Result<Option<Option<Cover>>> = async {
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
                        if let Some(path) = image_path {
                            let image = ArtworkImage::from_file(&path)?;
                            let cover = decode(&image)?;
                            edit_track_artwork(&catalog, id, ArtworkEdit::Set(&image))?;
                            Ok(Some(Some(cover)))
                        } else if hide {
                            edit_track_artwork(&catalog, id, ArtworkEdit::Hide)?;
                            Ok(Some(None))
                        } else {
                            edit_track_artwork(&catalog, id, ArtworkEdit::UseEmbedded)?;
                            Ok(Some(read_cover(&catalog, id, decode).ok().flatten()))
                        }
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |deck, cx| {
                deck.metadata.artwork.busy = false;
                match result {
                    Ok(Some(cover)) => {
                        deck.set_track_artwork(id, cover);
                        deck.library.message = Some("Artwork saved in the catalog".into());
                    }
                    Ok(None) => {}
                    Err(error) => deck.metadata.artwork.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
