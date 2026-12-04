use gpui::{Context, PathPromptOptions, div, prelude::*, rgb};

use crate::export_catalog_playlist;

use super::PreviewDeck;
use crate::desktop::{LINE, MUTED, header_button};

impl PreviewDeck {
    pub(in crate::desktop) fn toggle_usb_options(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.usb_options = !self.library.usb_options;
        cx.notify();
    }

    pub(super) fn usb_options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("USB filesystem"),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        header_button("usb-fat", "FAT / exFAT")
                            .h_7()
                            .px_1()
                            .on_click(
                                cx.listener(|deck, _, _, cx| deck.choose_usb_folder(false, cx)),
                            ),
                    )
                    .child(
                        header_button("usb-hfs", "HFS+").h_7().px_1().on_click(
                            cx.listener(|deck, _, _, cx| deck.choose_usb_folder(true, cx)),
                        ),
                    ),
            )
    }

    fn choose_usb_folder(&mut self, hfs_plus: bool, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let Some(id) = self.library.active else {
            return;
        };
        self.library.busy = true;
        self.library.usb_options = false;
        self.library.exported = None;
        self.library.message = None;
        let catalog = self.library.path.clone();
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose where to save the USB export folder".into()),
        });
        cx.spawn(async move |view, cx| {
            let result = match chooser.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(parent) => {
                        let _ = view.update(cx, |deck, cx| {
                            deck.library.message = Some("Building USB export…".into());
                            cx.notify();
                        });
                        cx.background_executor()
                            .spawn(async move {
                                export_catalog_playlist(&catalog, id, &parent, hfs_plus).map(Some)
                            })
                            .await
                    }
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error.to_string().into()),
                Err(error) => Err(error.to_string().into()),
            };
            let _ =
                view.update(cx, |deck, cx| {
                    deck.library.busy = false;
                    deck.library.message =
                        match result {
                            Ok(Some(exported)) => {
                                deck.library.exported = Some(exported);
                                Some(if hfs_plus {
                            "Copy Contents and the hidden .PIONEER folder to the USB root."
                        } else {
                            "Copy Contents and PIONEER to the USB root."
                        }.into())
                            }
                            Ok(None) => None,
                            Err(error) => Some(format!("USB export failed: {error}")),
                        };
                    cx.notify();
                });
        })
        .detach();
        cx.notify();
    }
}
