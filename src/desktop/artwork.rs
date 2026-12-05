use std::{
    path::Path,
    sync::{Arc, OnceLock},
};

use gpui::{
    App, Context, Image, ImageFormat, ObjectFit, PathPromptOptions, RenderImage, div, img,
    prelude::*, px, rgb,
};

use crate::{
    ArtworkEdit, ArtworkFormat, ArtworkImage, catalog::Result, catalog_track_artwork,
    edit_track_artwork,
};

use super::{MUTED, PreviewDeck, TrackId, TrackRow, WARNING, header_button};

pub(super) type Cover = Arc<RenderImage>;
pub(super) type CoverSlot = Arc<OnceLock<Option<Cover>>>;

#[derive(Default)]
pub(super) struct ArtworkEditor {
    pub busy: bool,
    cover: Option<CoverSlot>,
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

impl TrackRow {
    pub(super) fn artwork(&self) -> Option<Cover> {
        self.artwork.as_ref()?.get()?.clone()
    }

    pub(super) fn show_artwork(&mut self, cover: Option<Cover>) {
        self.artwork = Some(Arc::new(OnceLock::from(cover)));
    }
}

impl PreviewDeck {
    pub(super) fn request_track_artwork(
        &self,
        id: TrackId,
        cx: &mut Context<Self>,
    ) -> Option<CoverSlot> {
        let TrackId::Catalog(id) = id else {
            return None;
        };
        let catalog = self.library.path.clone();
        let decode = artwork_decoder(cx);
        let slot = Arc::new(OnceLock::new());
        let pending = slot.clone();
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .spawn(async move {
                    let cover = read_cover(&catalog, id, decode).ok().flatten();
                    let _ = pending.set(cover);
                })
                .await;
            let _ = view.update(cx, |_, cx| cx.notify());
        })
        .detach();
        Some(slot)
    }

    pub(super) fn open_artwork_editor(&mut self, cx: &mut Context<Self>) {
        let cover = self
            .metadata
            .artwork_target()
            .and_then(|id| self.request_track_artwork(TrackId::Catalog(id), cx));
        self.metadata.artwork = ArtworkEditor {
            cover,
            ..ArtworkEditor::default()
        };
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
                        editor
                            .cover
                            .as_ref()
                            .and_then(|slot| slot.get())
                            .cloned()
                            .flatten(),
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
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Choose a PNG or JPEG cover".into()),
            })
        });
        let hide = matches!(command, CoverCommand::Hide);
        let catalog = self.library.path.clone();
        let decode = artwork_decoder(cx);
        cx.spawn(async move |view, cx| {
            let result: Result<Option<Option<Cover>>> = async {
                let image_path = if let Some(chooser) = chooser {
                    match chooser
                        .await
                        .map_err(|error| error.to_string())?
                        .map_err(|error| error.to_string())?
                    {
                        Some(paths) => {
                            if let Some(path) = paths.into_iter().next() {
                                Some(path)
                            } else {
                                return Ok(None);
                            }
                        }
                        None => return Ok(None),
                    }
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
                        deck.metadata.artwork.cover = Some(Arc::new(OnceLock::from(cover.clone())));
                        let id = TrackId::Catalog(id);
                        if let Some(loaded) =
                            deck.loaded.as_mut().filter(|loaded| loaded.track.id == id)
                        {
                            loaded.track.show_artwork(cover.clone());
                        }
                        deck.performance.show_track_artwork(id, cover);
                        deck.invalidate_library_cover(id);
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
