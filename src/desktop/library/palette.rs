use gpui::{Context, IntoElement, div, prelude::*, rgb};

use crate::{
    catalog::palette::{
        PALETTE_SIZE, PlaylistPalettes, playlist_palettes, set_playlist_palette_slot,
    },
    desktop::{LINE, MUTED, PreviewDeck, SELECTED, header_button},
};

#[derive(Default)]
pub(super) struct PlaylistPalette {
    open: bool,
    bank: usize,
    slots: PlaylistPalettes,
    busy: bool,
    error: Option<String>,
}

impl PreviewDeck {
    fn toggle_playlist_palette(&mut self, cx: &mut Context<Self>) {
        self.library.palette.open = !self.library.palette.open;
        if self.library.palette.open && !self.library.palette.busy {
            let path = self.library.path.clone();
            self.library.palette.busy = true;
            cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { playlist_palettes(&path) })
                    .await;
                let _ = view.update(cx, |deck, cx| deck.apply_palette_result(result, cx));
            })
            .detach();
        }
        cx.notify();
    }

    fn save_palette_slot(&mut self, slot: usize, playlist: Option<i64>, cx: &mut Context<Self>) {
        if self.library.palette.busy || self.library.busy {
            return;
        }
        let bank = self.library.palette.bank;
        let path = self.library.path.clone();
        self.library.palette.busy = true;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { set_playlist_palette_slot(&path, bank, slot, playlist) })
                .await;
            let _ = view.update(cx, |deck, cx| deck.apply_palette_result(result, cx));
        })
        .detach();
        cx.notify();
    }

    fn apply_palette_result(
        &mut self,
        result: crate::catalog::Result<PlaylistPalettes>,
        cx: &mut Context<Self>,
    ) {
        let palette = &mut self.library.palette;
        palette.busy = false;
        palette.error = match result {
            Ok(slots) => {
                palette.slots = slots;
                None
            }
            Err(error) => Some(format!("Palette update failed: {error}")),
        };
        cx.notify();
    }

    pub(super) fn playlist_palette_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = &self.library.palette;
        let selected = self.library.playlist_id();
        let editable = !self.library.busy && !palette.busy;
        div()
            .px_2()
            .pb_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        header_button("playlist-palette-toggle", "Palette")
                            .text_xs()
                            .px_2()
                            .when(palette.open, |button| button.bg(rgb(SELECTED)))
                            .on_click(
                                cx.listener(|deck, _, _, cx| deck.toggle_playlist_palette(cx)),
                            ),
                    )
                    .when(palette.open, |row| {
                        row.children((0..PALETTE_SIZE).map(|bank| {
                            header_button(("playlist-palette-bank", bank), (bank + 1).to_string())
                                .text_xs()
                                .px_1()
                                .when(palette.bank == bank, |button| button.bg(rgb(SELECTED)))
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.library.palette.bank = bank;
                                    cx.notify();
                                }))
                        }))
                    }),
            )
            .when(palette.open, |panel| {
                panel.children(palette.slots[palette.bank].iter().copied().enumerate().map(
                    |(slot, pinned)| {
                        let playlist = pinned.and_then(|id| {
                            self.library
                                .playlists
                                .iter()
                                .find(|playlist| playlist.id == id)
                        });
                        let name = playlist
                            .and_then(|playlist| playlist.path.last())
                            .map_or("Empty", String::as_str);
                        let id = playlist.map(|playlist| playlist.id);
                        div()
                            .flex()
                            .items_center()
                            .child(
                                header_button(("open-palette-playlist", slot), name.to_owned())
                                    .px_2()
                                    .text_xs()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(id.is_none(), |button| button.text_color(rgb(MUTED)))
                                    .when_some(id, |button, id| {
                                        button.on_click(cx.listener(move |deck, _, window, cx| {
                                            deck.open_playlist(id, cx);
                                            deck.table_focus.focus(window);
                                        }))
                                    }),
                            )
                            .when_some(
                                selected.filter(|selected| editable && Some(*selected) != pinned),
                                |row, id| {
                                    row.child(
                                        header_button(
                                            ("pin-palette-playlist", slot),
                                            if pinned.is_some() { "Replace" } else { "Pin" },
                                        )
                                        .px_1()
                                        .text_xs()
                                        .on_click(
                                            cx.listener(move |deck, _, _, cx| {
                                                deck.save_palette_slot(slot, Some(id), cx)
                                            }),
                                        ),
                                    )
                                },
                            )
                            .when(editable && pinned.is_some(), |row| {
                                row.child(
                                    header_button(("clear-palette-playlist", slot), "Clear")
                                        .px_1()
                                        .text_xs()
                                        .on_click(cx.listener(move |deck, _, _, cx| {
                                            deck.save_palette_slot(slot, None, cx)
                                        })),
                                )
                            })
                    },
                ))
            })
            .when_some(palette.error.as_ref(), |panel, error| {
                panel.child(div().text_xs().text_color(rgb(MUTED)).child(error.clone()))
            })
    }
}
