use gpui::{Context, div, prelude::*, px, relative, rgb};

use crate::desktop::{
    ACCENT, FOREGROUND, Icon, LINE, MUTED, PreviewDeck, SURFACE, WELL, audio::EqBand, icon_button,
};

use super::{Fader, Side};

impl PreviewDeck {
    pub(super) fn render_mixer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let master = &self.performance.master;
        div()
            .w(relative(0.26))
            .min_w(px(224.0))
            .max_w(px(288.0))
            .flex_none()
            .flex()
            .flex_col()
            .justify_between()
            .px_2()
            .py_2()
            .gap_1()
            .bg(rgb(SURFACE))
            .border_l_1()
            .border_r_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(self.render_mixer_channel(Side::A, cx))
                    .child(
                        div()
                            .w(px(42.0))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1()
                            .bg(rgb(WELL))
                            .rounded_md()
                            .pt_2()
                            .child(div().text_xs().text_color(rgb(MUTED)).child("Master"))
                            .child(div().h(px(132.0)).child(master.vertical()))
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_size(px(10.0))
                                    .whitespace_nowrap()
                                    .text_color(rgb(MUTED))
                                    .child(master.reading()),
                            )
                            .child(master.clip_indicator()),
                    )
                    .child(self.render_mixer_channel(Side::B, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .mt_1()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("A")
                    .child(div().flex_1().min_w_0().child(self.mixer_slider(
                        Fader::Crossfader,
                        self.performance.crossfader,
                        cx,
                    )))
                    .child("B"),
            )
    }

    fn render_mixer_channel(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        div()
            .id(("mixer-channel", side as usize))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .flex()
                    .h_6()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if self.performance.target == side {
                                ACCENT
                            } else {
                                MUTED
                            }))
                            .child(side.label()),
                    )
                    .child(
                        icon_button("reset-eq", Icon::Reset, "Reset EQ")
                            .h_6()
                            .w_6()
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.performance.target = side;
                                let transport = &deck.performance.channels[side as usize].transport;
                                for band in EqBand::ALL {
                                    transport.set_eq(band, 0.0);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .children(EqBand::ALL.into_iter().map(|band| {
                let db = channel.transport.eq(band);
                let value = 0.5 + if db < 0.0 { db / 48.0 } else { db / 12.0 };
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .text_size(px(11.0))
                    .child(
                        div()
                            .w(px(26.0))
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(rgb(MUTED))
                            .child(band.label()),
                    )
                    .child(div().flex_1().min_w_0().child(self.mixer_slider(
                        Fader::Eq(side, band),
                        value,
                        cx,
                    )))
                    .child(
                        div()
                            .w(px(23.0))
                            .flex_none()
                            .whitespace_nowrap()
                            .font_family("Menlo")
                            .text_right()
                            .text_color(rgb(if db == 0.0 { MUTED } else { FOREGROUND }))
                            .child(if db == 0.0 {
                                "0".to_owned()
                            } else {
                                format!("{db:+.0}")
                            }),
                    )
            }))
            .child(self.render_filter(side, channel.transport.filter(), cx))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_center()
                    .gap_1()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .w(px(29.0))
                            .child(div().h(px(60.0)).child(self.mixer_slider(
                                Fader::Gain(side),
                                channel.gain,
                                cx,
                            )))
                            .child("Gain"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .w(px(39.0))
                            .child(div().h(px(60.0)).child(channel.level.vertical()))
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_size(px(10.0))
                                    .whitespace_nowrap()
                                    .child(channel.level.reading()),
                            ),
                    ),
            )
    }
}
