use gpui::{Context, div, prelude::*, px, relative, rgb};

use crate::desktop::{
    ACCENT, FOREGROUND, Icon, LINE, MUTED, PreviewDeck, SELECTED, SURFACE, WELL, audio::EqBand,
    header_button, icon_button, style::ControlHint,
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
                            .child(div().h(px(116.0)).child(master.vertical()))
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
            .child(self.render_echo(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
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

    fn render_echo(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.performance.channels[Side::A as usize].transport;
        let division = settings.echo_division();
        let mix = settings.echo_mix();
        div()
            .flex()
            .items_center()
            .gap_1()
            .pt_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_size(px(11.0))
            .text_color(rgb(MUTED))
            .child("Echo")
            .children(Side::ALL.into_iter().map(|side| {
                let channel = &self.performance.channels[side as usize];
                let enabled = channel.transport.echo_enabled();
                let has_tempo = channel
                    .loaded
                    .as_ref()
                    .and_then(|deck| deck.track.bpm)
                    .is_some_and(|bpm| bpm.is_finite() && bpm > 0.0);
                let (id, hint) = match (side, has_tempo) {
                    (Side::A, true) => ("echo-a", "Toggle Deck A echo"),
                    (Side::A, false) => ("echo-a", "Deck A has no tempo for Echo"),
                    (Side::B, true) => ("echo-b", "Toggle Deck B echo"),
                    (Side::B, false) => ("echo-b", "Deck B has no tempo for Echo"),
                };
                header_button(id, side.label())
                    .h_5()
                    .w_5()
                    .px_0()
                    .text_size(px(11.0))
                    .when(enabled, |button| {
                        button.bg(rgb(SELECTED)).text_color(rgb(FOREGROUND))
                    })
                    .when(!has_tempo, |button| button.opacity(0.45))
                    .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
                    .when(has_tempo || enabled, |button| {
                        button.on_click(cx.listener(move |deck, _, _, cx| {
                            deck.performance.channels[side as usize]
                                .transport
                                .set_echo_enabled(!enabled);
                            cx.notify();
                        }))
                    })
            }))
            .child(
                header_button("echo-length", division.label())
                    .h_5()
                    .w(px(24.0))
                    .px_0()
                    .text_size(px(11.0))
                    .bg(rgb(WELL))
                    .tooltip(|_, cx| {
                        cx.new(|_| ControlHint("Click to cycle echo length in beats"))
                            .into()
                    })
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        for channel in &deck.performance.channels {
                            channel.transport.set_echo_division(division.next());
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("echo-wet-dry")
                    .flex_1()
                    .min_w_0()
                    .tooltip(|_, cx| cx.new(|_| ControlHint("Echo wet/dry mix")).into())
                    .child(self.mixer_slider(Fader::EchoMix, mix, cx)),
            )
            .child(
                div()
                    .w(px(27.0))
                    .flex_none()
                    .whitespace_nowrap()
                    .text_right()
                    .child(format!("{:.0}%", mix * 100.0)),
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
                            .child(div().h(px(46.0)).child(self.mixer_slider(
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
                            .child(div().h(px(46.0)).child(channel.level.vertical()))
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
