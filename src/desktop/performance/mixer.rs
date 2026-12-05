use gpui::{Context, div, prelude::*, px, relative, rgb};

use crate::desktop::{
    ACCENT, FOREGROUND, Icon, LINE, MUTED, PreviewDeck, SELECTED, SURFACE, WARNING, WELL,
    audio::EqBand, header_button, icon_button, style::ControlHint,
};

use super::{CrossfaderPreferences, Fader, Side};

impl PreviewDeck {
    pub(in crate::desktop) fn restore_crossfader_settings(&mut self) {
        match CrossfaderPreferences::load(&self.library.path) {
            Ok(preferences) => {
                self.performance.crossfader_preferences = preferences;
                self.performance.update_volumes();
            }
            Err(error) => {
                self.performance.crossfader_error =
                    Some(format!("Could not read crossfader settings: {error}"));
            }
        }
    }

    fn save_crossfader_settings(&mut self) {
        self.performance.crossfader_error = self
            .performance
            .crossfader_preferences
            .save(&self.library.path)
            .err()
            .map(|error| format!("Could not save crossfader settings: {error}"));
    }

    pub(super) fn render_mixer(&self, pair: [Side; 2], cx: &mut Context<Self>) -> impl IntoElement {
        self.render_mixer_strips(&pair, cx)
    }

    pub(super) fn render_mixer_strips(&self, sides: &[Side], cx: &mut Context<Self>) -> gpui::Div {
        let master = &self.performance.master;
        let external = self.output.route().is_external();
        let multi = sides.len() > 2;
        let (left, right) = sides.split_at(sides.len() / 2);
        div()
            .when(multi, |panel| panel.w_full())
            .when(!multi, |panel| {
                panel.w(relative(0.26)).min_w(px(224.0)).max_w(px(288.0))
            })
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
                    .children(
                        left.iter()
                            .map(|&side| self.render_mixer_channel(side, multi, cx)),
                    )
                    .when(!external, |mixer| {
                        mixer.child(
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
                                .child(
                                    div()
                                        .h(px(if multi { 96.0 } else { 116.0 }))
                                        .child(master.vertical()),
                                )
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
                    })
                    .children(
                        right
                            .iter()
                            .map(|&side| self.render_mixer_channel(side, multi, cx)),
                    ),
            )
            .when(multi, |panel| {
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.render_effects(sides, cx)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.render_gain_and_echo_out(sides, cx)),
                        ),
                )
            })
            .when(!multi, |panel| {
                panel
                    .child(self.render_effects(sides, cx))
                    .child(self.render_gain_and_echo_out(sides, cx))
            })
            .when(self.output.headphone_controls_visible(), |mixer| {
                mixer.child(self.render_headphone_controls(cx))
            })
            .when(external, |mixer| {
                mixer.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Mix on the external mixer"),
                )
            })
            .when(!external, |mixer| {
                mixer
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
                    .child(self.render_crossfader_settings(sides, cx))
                    .when_some(self.performance.crossfader_error.clone(), |panel, error| {
                        panel.child(div().text_xs().text_color(rgb(WARNING)).child(error))
                    })
            })
    }

    fn render_crossfader_settings(
        &self,
        sides: &[Side],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let curve = self.performance.crossfader_preferences.curve;
        let assignment = |side: Side| {
            let current = self.performance.crossfader_preferences.assignments[side as usize];
            header_button(
                ("crossfader-assignment", side as usize),
                format!("{} → {}", side.label(), current.label()),
            )
            .h_5()
            .px_1()
            .text_xs()
            .tooltip(|_, cx| {
                cx.new(|_| {
                    ControlHint("Cycle the deck’s crossfader assignment through A, THRU, and B")
                })
                .into()
            })
            .on_click(cx.listener(move |deck, _, _, cx| {
                let current = deck.performance.crossfader_preferences.assignments[side as usize];
                deck.performance.set_assignment(side, current.next());
                deck.save_crossfader_settings();
                cx.notify();
            }))
        };
        let (left, right) = sides.split_at(sides.len() / 2);
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .children(left.iter().map(|&side| assignment(side)))
            .child(
                header_button("crossfader-curve", curve.label())
                    .h_5()
                    .px_1()
                    .text_xs()
                    .tooltip(|_, cx| {
                        cx.new(|_| {
                            ControlHint(
                                "Cycle the crossfader curve through Linear, Equal Power, and Cut",
                            )
                        })
                        .into()
                    })
                    .on_click(cx.listener(|deck, _, _, cx| {
                        let curve = deck.performance.crossfader_preferences.curve;
                        deck.performance.set_curve(curve.next());
                        deck.save_crossfader_settings();
                        cx.notify();
                    })),
            )
            .children(right.iter().map(|&side| assignment(side)))
    }

    fn render_headphone_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let controls = &self.performance.headphones;
        div()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_xs()
            .text_color(rgb(MUTED))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child("Cue")
                    .child(div().flex_1().child(self.mixer_slider(
                        Fader::HeadphoneMix,
                        controls.blend(),
                        cx,
                    )))
                    .child("Master"),
            )
            .child(div().flex().items_center().gap_1().child("Phones").child(
                div().flex_1().child(self.mixer_slider(
                    Fader::HeadphoneLevel,
                    controls.level(),
                    cx,
                )),
            ))
    }

    fn render_effects(&self, sides: &[Side], cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.performance.channels[Side::A as usize].transport;
        let kind = settings.effect_kind();
        let division = settings.echo_division();
        let mix = settings.effect_mix();
        div()
            .flex()
            .items_center()
            .gap_1()
            .pt_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_size(px(11.0))
            .text_color(rgb(MUTED))
            .child(
                header_button("effect-kind", kind.label())
                    .h_5()
                    .w(px(58.0))
                    .px_0()
                    .text_size(px(11.0))
                    .bg(rgb(WELL))
                    .tooltip(|_, cx| cx.new(|_| ControlHint("Cycle Beat FX")).into())
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        for channel in &deck.performance.channels {
                            channel.transport.set_effect_kind(kind.next());
                        }
                        cx.notify();
                    })),
            )
            .children(sides.iter().copied().map(|side| {
                let channel = &self.performance.channels[side as usize];
                let enabled = channel.transport.effect_enabled();
                let available = channel.loaded.as_ref().is_some_and(|deck| {
                    !kind.needs_tempo()
                        || deck
                            .track
                            .bpm
                            .is_some_and(|bpm| bpm.is_finite() && bpm > 0.0)
                });
                let id = ["effect-a", "effect-b", "effect-c", "effect-d"][side as usize];
                let hint = if available {
                    "Toggle FX on this deck"
                } else if kind.needs_tempo() {
                    "Load a track with a tempo to use beat FX"
                } else {
                    "Load a track to apply Reverb"
                };
                header_button(id, side.label())
                    .h_5()
                    .w_5()
                    .px_0()
                    .text_size(px(11.0))
                    .when(enabled, |button| {
                        button.bg(rgb(SELECTED)).text_color(rgb(FOREGROUND))
                    })
                    .when(!available, |button| button.opacity(0.45))
                    .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
                    .when(available || enabled, |button| {
                        button.on_click(cx.listener(move |deck, _, _, cx| {
                            deck.performance.channels[side as usize]
                                .transport
                                .set_effect_enabled(!enabled);
                            cx.notify();
                        }))
                    })
            }))
            .when(kind.needs_tempo(), |row| {
                row.child(
                    header_button("echo-length", division.label())
                        .h_5()
                        .w(px(24.0))
                        .px_0()
                        .text_size(px(11.0))
                        .bg(rgb(WELL))
                        .tooltip(|_, cx| {
                            cx.new(|_| ControlHint("Click to cycle the effect length in beats"))
                                .into()
                        })
                        .on_click(cx.listener(move |deck, _, _, cx| {
                            for channel in &deck.performance.channels {
                                channel.transport.set_echo_division(division.next());
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("effect-wet-dry")
                    .flex_1()
                    .min_w_0()
                    .tooltip(|_, cx| cx.new(|_| ControlHint("Effect wet/dry mix")).into())
                    .child(self.mixer_slider(Fader::EffectMix, mix, cx)),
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

    fn render_gain_and_echo_out(&self, sides: &[Side], cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .gap_1()
            .child(
                header_button("auto-gain", "Auto Gain")
                    .h_5()
                    .flex_1()
                    .justify_center()
                    .px_1()
                    .text_size(px(11.0))
                    .whitespace_nowrap()
                    .when(self.performance.auto_gain, |button| {
                        button.bg(rgb(SELECTED)).text_color(rgb(FOREGROUND))
                    })
                    .tooltip(|_, cx| {
                        cx.new(|_| ControlHint("Match deck levels with headroom for mixing"))
                            .into()
                    })
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.performance.set_auto_gain(!deck.performance.auto_gain);
                        cx.notify();
                    })),
            )
            .children(sides.iter().copied().map(|side| {
                let transport = &self.performance.channels[side as usize].transport;
                let active = transport.echo_out_active();
                let playing = transport.is_playing();
                let (id, label) = match side {
                    Side::A => ("echo-out-a", "Echo Out A"),
                    Side::B => ("echo-out-b", "Echo Out B"),
                    Side::C => ("echo-out-c", "Echo Out C"),
                    Side::D => ("echo-out-d", "Echo Out D"),
                };
                let hint = if active {
                    "Restore deck audio"
                } else if playing {
                    "Fade deck audio into a half-beat echo"
                } else {
                    "Start playback to use Echo Out"
                };
                header_button(id, label)
                    .h_5()
                    .flex_1()
                    .justify_center()
                    .px_1()
                    .text_size(px(11.0))
                    .whitespace_nowrap()
                    .when(active, |button| {
                        button.bg(rgb(SELECTED)).text_color(rgb(FOREGROUND))
                    })
                    .when(!playing, |button| button.opacity(0.45))
                    .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
                    .when(playing, |button| {
                        button.on_click(cx.listener(move |deck, _, _, cx| {
                            deck.performance.channels[side as usize]
                                .transport
                                .toggle_echo_out();
                            cx.notify();
                        }))
                    })
            }))
    }

    fn render_mixer_channel(
        &self,
        side: Side,
        multi: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let channel = &self.performance.channels[side as usize];
        let internal = !self.output.route().is_external();
        div()
            .id(("mixer-channel", side as usize))
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .when(multi, |strip| {
                strip.px_2().border_r_1().border_color(rgb(LINE))
            })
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
                    .when(self.output.headphone_controls_visible(), |row| {
                        row.child(
                            header_button("headphone-cue", "Cue")
                                .px_1()
                                .h_5()
                                .text_xs()
                                .when(channel.transport.cue_selected(), |button| {
                                    button.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
                                })
                                .tooltip(|_, cx| {
                                    cx.new(|_| {
                                        ControlHint(
                                            "Send this deck to headphones before the faders",
                                        )
                                    })
                                    .into()
                                })
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.performance.channels[side as usize]
                                        .transport
                                        .toggle_cue();
                                    cx.notify();
                                })),
                        )
                    })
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
            .when(internal, |strip| {
                strip.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Trim")
                        .child(div().flex_1().min_w_0().child(self.mixer_slider(
                            Fader::Trim(side),
                            0.5 + channel.trim_db / 24.0,
                            cx,
                        )))
                        .child(
                            div()
                                .w(px(23.0))
                                .text_right()
                                .child(format!("{:+.0}", channel.trim_db)),
                        ),
                )
            })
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
            .child(
                div()
                    .flex()
                    .when(multi, |row| row.items_end().gap_3())
                    .when(!multi, |row| row.flex_col().gap_0p5())
                    .justify_center()
                    .child(self.render_filter(side, channel.transport.filter(), cx))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_center()
                            .gap_1()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .when(internal, |row| {
                                row.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .w(px(37.0))
                                        .child(div().h(px(46.0)).child(self.mixer_slider(
                                            Fader::Gain(side),
                                            channel.gain,
                                            cx,
                                        )))
                                        .child(div().whitespace_nowrap().child("Level")),
                                )
                            })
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
                    ),
            )
    }
}
