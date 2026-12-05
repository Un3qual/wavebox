use std::{fs, io, path::Path};

use gpui::{Context, Div, MouseButton, div, prelude::*, rgb};
use serde::{Deserialize, Serialize};

use crate::desktop::{
    LINE, MUTED, PreviewDeck, SELECTED, WARNING,
    audio::{EchoDivision, EffectKind, FxPreset},
    header_button,
    style::ControlHint,
};

use super::{Channel, LoadedTrack, Performance, Side, pads::SlicerHold};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum FxPad {
    Effect(FxPreset),
    Release,
}

impl FxPad {
    const fn effect(kind: EffectKind, division: EchoDivision, depth: u8) -> Self {
        Self::Effect(FxPreset::new(kind, division, depth))
    }

    fn label(self) -> &'static str {
        match self {
            Self::Effect(effect) => effect.kind.label(),
            Self::Release => "Release",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Effect(effect) if effect.kind != EffectKind::Phaser => Self::Effect(FxPreset {
                kind: effect.kind.next(),
                ..effect
            }),
            Self::Effect(_) => Self::Release,
            Self::Release => Self::effect(EffectKind::Echo, EchoDivision::Half, 75),
        }
    }

    fn available(self, channel: &Channel, loaded: &LoadedTrack) -> bool {
        match self {
            Self::Effect(effect) => {
                !effect.kind.needs_tempo()
                    || loaded
                        .track
                        .bpm
                        .is_some_and(|bpm| bpm.is_finite() && bpm > 0.0)
            }
            Self::Release => channel.transport.is_playing(),
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct FxBanks([[FxPad; 8]; 2]);

impl Default for FxBanks {
    fn default() -> Self {
        use EchoDivision::{Half, One, Quarter, Two};
        use EffectKind::{Echo, Flanger, Phaser, PingPong, Reverb, Trans};
        let fx = FxPad::effect;
        Self([
            [
                fx(Echo, Half, 70),
                fx(PingPong, One, 70),
                fx(Reverb, One, 55),
                fx(Trans, Quarter, 100),
                fx(Flanger, One, 75),
                fx(Phaser, Two, 75),
                fx(Echo, Two, 55),
                FxPad::Release,
            ],
            [
                fx(Trans, Half, 100),
                fx(Trans, One, 100),
                fx(Flanger, Half, 70),
                fx(Phaser, One, 85),
                fx(PingPong, Quarter, 75),
                fx(Reverb, One, 85),
                fx(Echo, One, 80),
                FxPad::Release,
            ],
        ])
    }
}

impl FxBanks {
    fn load(catalog: &Path) -> io::Result<Self> {
        match fs::read(catalog.with_added_extension("pad-fx.json")) {
            Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn save(&self, catalog: &Path) -> io::Result<()> {
        if !catalog.try_exists()? {
            return Ok(());
        }
        let path = catalog.with_added_extension("pad-fx.json");
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(temp.as_file_mut(), self).map_err(io::Error::other)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct FxDeck {
    bank: usize,
    held: Vec<(SlicerHold, FxPad)>,
    editor: Option<usize>,
}

impl Channel {
    pub(super) fn release_fx_pads(&mut self, released: impl Fn(SlicerHold) -> bool) -> bool {
        let mut end_release = false;
        let previous = self.fx.held.len();
        self.fx.held.retain(|(hold, pad)| {
            if !released(*hold) {
                return true;
            }
            end_release |= matches!(pad, FxPad::Release);
            false
        });
        if previous == self.fx.held.len() {
            return false;
        }
        if end_release {
            self.transport.release_fx(false);
        }
        self.apply_fx_pads();
        true
    }

    fn apply_fx_pads(&self) {
        self.transport
            .set_pad_fx(self.fx.held.iter().filter_map(|(_, pad)| match pad {
                FxPad::Effect(effect) => Some(*effect),
                FxPad::Release => None,
            }));
    }

    fn press_fx_pad(&mut self, hold: SlicerHold, pad: FxPad) -> bool {
        let Some(loaded) = self.loaded.as_ref().filter(|_| self.load.is_none()) else {
            return false;
        };
        if self.fx.editor.is_some()
            || self.fx.held.iter().any(|(active, _)| *active == hold)
            || !pad.available(self, loaded)
        {
            return false;
        }
        if matches!(pad, FxPad::Release) {
            self.fx.held.clear();
            self.transport.set_effect_enabled(false);
            self.transport.release_fx(true);
        } else if self
            .fx
            .held
            .iter()
            .any(|(_, active)| matches!(active, FxPad::Release))
        {
            return false;
        }
        self.fx.held.push((hold, pad));
        self.apply_fx_pads();
        true
    }
}

impl Performance {
    pub(super) fn clear_fx_editor(&mut self, side: Side) {
        let channel = &mut self.channels[side as usize];
        channel.release_fx_pads(|_| true);
        channel.fx.editor = None;
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn restore_pad_fx(&mut self) {
        match FxBanks::load(&self.library.path) {
            Ok(banks) => self.performance.fx_banks = banks,
            Err(error) => {
                self.performance.fx_error = Some(format!("Could not read Pad FX presets: {error}"))
            }
        }
    }

    pub(super) fn trigger_fx_pad(&mut self, side: Side, hold: SlicerHold, cx: &mut Context<Self>) {
        if !self.performance.active || !self.performance.layout.enables(side) {
            return;
        }
        self.performance.select_deck(side);
        let channel = &mut self.performance.channels[side as usize];
        let Some(&pad) = self.performance.fx_banks.0[channel.fx.bank].get(hold.slot()) else {
            return;
        };
        if channel.press_fx_pad(hold, pad) {
            cx.notify();
        }
    }

    fn edit_fx_pad(&mut self, bank: usize, slot: usize, edit: impl FnOnce(FxPad) -> FxPad) {
        for channel in &mut self.performance.channels {
            channel.release_fx_pads(|_| true);
        }
        let pad = &mut self.performance.fx_banks.0[bank][slot];
        *pad = edit(*pad);
        self.performance.fx_error = self
            .performance
            .fx_banks
            .save(&self.library.path)
            .err()
            .map(|error| format!("Could not save Pad FX presets: {error}"));
    }

    pub(super) fn render_fx_pads(
        &self,
        side: Side,
        loaded: &LoadedTrack,
        cx: &mut Context<Self>,
    ) -> Div {
        let channel = &self.performance.channels[side as usize];
        let bank = channel.fx.bank;
        let pads = self.performance.fx_banks.0[bank];
        let editing = channel.fx.editor;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .children([0, 1].map(|index| {
                        header_button(("fx-bank", index), format!("Bank {}", index + 1))
                            .h_5()
                            .px_1()
                            .text_xs()
                            .when(bank == index, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.performance.clear_fx_editor(side);
                                deck.performance.channels[side as usize].fx.bank = index;
                                cx.notify();
                            }))
                    }))
                    .child(
                        header_button(
                            "edit-fx-slots",
                            if editing.is_some() { "Done" } else { "Edit FX" },
                        )
                        .h_5()
                        .px_1()
                        .text_xs()
                        .on_click(cx.listener(move |deck, _, _, cx| {
                            deck.performance.clear_fx_editor(side);
                            deck.performance.channels[side as usize].fx.editor =
                                editing.is_none().then_some(0);
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .children(pads.into_iter().enumerate().map(|(slot, pad)| {
                        let enabled = channel.load.is_none() && pad.available(channel, loaded);
                        let held = channel.fx.held.iter().any(|(hold, _)| hold.slot() == slot);
                        let label = match pad {
                            FxPad::Effect(effect) if effect.kind == EffectKind::PingPong => "Ping",
                            _ => pad.label(),
                        };
                        header_button(("effect-pad", slot), label)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .h_7()
                            .px_1()
                            .text_xs()
                            .tooltip(move |_, cx| cx.new(|_| ControlHint(pad.label())).into())
                            .when(held || editing == Some(slot), |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .when(!enabled && editing.is_none(), |button| button.opacity(0.45))
                            .when(editing.is_some(), |button| {
                                button.on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.performance.channels[side as usize].fx.editor = Some(slot);
                                    cx.notify();
                                }))
                            })
                            .when(enabled && editing.is_none(), |button| {
                                button.on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |deck, _, window, cx| {
                                        deck.table_focus.focus(window);
                                        deck.trigger_fx_pad(side, SlicerHold::Pointer(slot), cx);
                                    }),
                                )
                            })
                    })),
            )
            .when_some(editing, |panel, slot| {
                let pad = pads[slot];
                let editor = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .child(
                        div()
                            .text_color(rgb(MUTED))
                            .child(format!("Pad {}", slot + 1)),
                    )
                    .child(
                        header_button("fx-preset-kind", pad.label())
                            .h_5()
                            .px_1()
                            .text_xs()
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.edit_fx_pad(bank, slot, FxPad::next);
                                cx.notify();
                            })),
                    );
                let mut editor = editor;
                if let FxPad::Effect(effect) = pad {
                    editor = editor
                        .child(
                            header_button(
                                "fx-preset-beats",
                                format!("{} beat", effect.division.label()),
                            )
                            .h_5()
                            .px_1()
                            .text_xs()
                            .on_click(cx.listener(
                                move |deck, _, _, cx| {
                                    deck.edit_fx_pad(bank, slot, |_| {
                                        FxPad::Effect(FxPreset {
                                            division: effect.division.next(),
                                            ..effect
                                        })
                                    });
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            header_button("fx-preset-depth", format!("{}%", effect.depth))
                                .h_5()
                                .px_1()
                                .text_xs()
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    let depth = if effect.depth >= 100 {
                                        25
                                    } else {
                                        (effect.depth + 25).min(100)
                                    };
                                    deck.edit_fx_pad(bank, slot, |_| {
                                        FxPad::Effect(FxPreset { depth, ..effect })
                                    });
                                    cx.notify();
                                })),
                        );
                }
                panel.child(editor.border_t_1().border_color(rgb(LINE)))
            })
            .when_some(self.performance.fx_error.clone(), |panel, error| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(WARNING))
                        .truncate()
                        .child(error),
                )
            })
    }
}
