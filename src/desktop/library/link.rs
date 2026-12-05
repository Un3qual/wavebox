use gpui::{Context, IntoElement, div, prelude::*, rgb};

use crate::{
    desktop::{LINE, MUTED, PreviewDeck, header_button},
    link::{self, LinkDevice},
};

#[derive(Default)]
pub(super) enum LinkDiscovery {
    #[default]
    Idle,
    Listening,
    Seen(Vec<LinkDevice>),
    Unavailable(String),
}

#[cfg(target_os = "macos")]
#[derive(Default)]
pub(super) enum Rx3Usb {
    #[default]
    Idle,
    Checking,
    Checked(Result<bool, std::io::Error>),
}

impl PreviewDeck {
    #[cfg(target_os = "macos")]
    fn check_rx3_usb(&mut self, cx: &mut Context<Self>) {
        if matches!(self.library.rx3_usb, Rx3Usb::Checking) {
            return;
        }
        self.library.rx3_usb = Rx3Usb::Checking;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async { link::rx3_usb_connected() })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.rx3_usb = Rx3Usb::Checked(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    fn rx3_usb_control(&self, cx: &mut Context<Self>) -> gpui::Div {
        let status = match &self.library.rx3_usb {
            Rx3Usb::Idle => None,
            Rx3Usb::Checking => Some("Checking macOS USB devices…".into()),
            Rx3Usb::Checked(Ok(true)) => {
                Some("XDJ-RX3 detected over USB. Link Export requires rekordbox.".into())
            }
            Rx3Usb::Checked(Ok(false)) => Some("macOS did not report an XDJ-RX3 over USB.".into()),
            Rx3Usb::Checked(Err(error)) => {
                Some(format!("Could not check RX3 USB connection: {error}"))
            }
        };
        div()
            .flex()
            .flex_col()
            .items_start()
            .child(
                header_button("rx3-usb-check", "Check XDJ-RX3 USB connection")
                    .text_xs()
                    .px_1()
                    .on_click(cx.listener(|deck, _, _, cx| deck.check_rx3_usb(cx))),
            )
            .when_some(status, |panel, status| {
                panel.child(div().text_xs().text_color(rgb(MUTED)).child(status))
            })
    }

    fn find_link_devices(&mut self, cx: &mut Context<Self>) {
        if matches!(self.library.link, LinkDiscovery::Listening) {
            return;
        }
        self.library.link = LinkDiscovery::Listening;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async { link::discover() })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.link = match result {
                    Ok(found) => LinkDiscovery::Seen(found),
                    Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                        LinkDiscovery::Unavailable(
                            "DJ Link discovery port is already in use".into(),
                        )
                    }
                    Err(error) => {
                        LinkDiscovery::Unavailable(format!("DJ Link discovery failed: {error}"))
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn link_discovery_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let status = &self.library.link;
        #[cfg(target_os = "macos")]
        let usb_check = Some(self.rx3_usb_control(cx));
        #[cfg(not(target_os = "macos"))]
        let usb_check: Option<gpui::Div> = None;
        div()
            .flex()
            .flex_col()
            .items_start()
            .px_2()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                header_button("link-device-discovery", "Find DJ Link on network…")
                    .text_xs()
                    .px_1()
                    .on_click(cx.listener(|deck, _, _, cx| deck.find_link_devices(cx))),
            )
            .when(matches!(status, LinkDiscovery::Listening), |panel| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Listening for announcements…"),
                )
            })
            .when_some(
                match status {
                    LinkDiscovery::Seen(found) if found.is_empty() => {
                        Some("No DJ Link announcements received")
                    }
                    LinkDiscovery::Unavailable(message) => Some(message.as_str()),
                    _ => None,
                },
                |panel, message| {
                    panel.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(message.to_owned()),
                    )
                },
            )
            .when_some(
                match status {
                    LinkDiscovery::Seen(found) if !found.is_empty() => Some(found),
                    _ => None,
                },
                |panel, found| {
                    panel.child(
                        div()
                            .id("link-devices-found")
                            .w_full()
                            .max_h_24()
                            .overflow_y_scroll()
                            .children(found.iter().map(|device| {
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!(
                                        "{} #{} · {}",
                                        device.name, device.number, device.address
                                    ))
                            })),
                    )
                },
            )
            .children(usb_check)
    }
}
