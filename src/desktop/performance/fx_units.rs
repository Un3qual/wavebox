use std::{fs, io, path::Path, time::Duration};

use gpui::{Context, Div, div, prelude::*, rgb};
use serde::{Deserialize, Serialize};

use crate::desktop::{
    LINE, MUTED, PreviewDeck, SELECTED, WARNING, WELL,
    audio::{EchoDivision, EffectKind, FxPreset, RackControl, ReleaseFx, ReleaseKind},
    header_button,
};

use super::Side;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Target {
    A,
    B,
    C,
    D,
    Sampler,
    Master,
}

impl Target {
    const ALL: [Self; 6] = [
        Self::A,
        Self::B,
        Self::C,
        Self::D,
        Self::Sampler,
        Self::Master,
    ];

    fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    fn label(self) -> &'static str {
        self.deck().map_or_else(
            || {
                if self == Self::Sampler {
                    "Sampler"
                } else {
                    "Master"
                }
            },
            Side::deck,
        )
    }

    fn deck(self) -> Option<Side> {
        Side::ALL.get(self as usize).copied()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Preset {
    effect: FxPreset,
    release: ReleaseFx,
}

impl Preset {
    const fn new(kind: EffectKind, division: EchoDivision, depth: u8) -> Self {
        Self {
            effect: FxPreset::new(kind, division, depth),
            release: ReleaseFx {
                kind: ReleaseKind::Echo,
                beats: EchoDivision::Half,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Unit {
    target: Target,
    preset: Preset,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Settings {
    units: [Unit; 2],
    presets: [Preset; 3],
}

impl Default for Settings {
    fn default() -> Self {
        use EchoDivision::{Half, One, Quarter};
        use EffectKind::{Echo, Reverb, Trans};
        let presets = [
            Preset::new(Echo, Half, 55),
            Preset::new(Reverb, One, 60),
            Preset::new(Trans, Quarter, 75),
        ];
        Self {
            units: [
                Unit {
                    target: Target::A,
                    preset: presets[0],
                },
                Unit {
                    target: Target::B,
                    preset: presets[1],
                },
            ],
            presets,
        }
    }
}

impl Settings {
    fn load(catalog: &Path) -> io::Result<Self> {
        let path = catalog.with_added_extension("fx-units.json");
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn save(&self, catalog: &Path) -> io::Result<()> {
        if !catalog.try_exists()? {
            return Ok(());
        }
        let path = catalog.with_added_extension("fx-units.json");
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(temp.as_file_mut(), self).map_err(io::Error::other)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Units {
    settings: Settings,
    open: bool,
    enabled: [bool; 2],
    preset_slot: [usize; 2],
    release_id: [u64; 6],
    status: Option<String>,
}

impl Units {
    fn effects_for(&self, target: Target) -> impl Iterator<Item = FxPreset> {
        self.settings
            .units
            .into_iter()
            .zip(self.enabled)
            .filter_map(move |(unit, enabled)| {
                (enabled && unit.target == target).then_some(unit.preset.effect)
            })
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn restore_fx_units(&mut self) {
        match Settings::load(&self.library.path) {
            Ok(settings) => self.performance.fx_units.settings = settings,
            Err(error) => {
                self.performance.fx_units.status = Some(format!("Could not load FX units: {error}"))
            }
        }
    }

    fn fx_target(&self, target: Target) -> Option<&RackControl> {
        match target {
            Target::Master => Some(self.output.master_fx()),
            Target::Sampler => Some(self.output.sampler_fx()),
            deck => self.performance.channels[deck.deck()? as usize]
                .transport
                .rack_control(),
        }
    }

    fn fx_bpm(&self, target: Target) -> f64 {
        let performance = &self.performance;
        let side = target
            .deck()
            .or(performance.sync_master)
            .unwrap_or(performance.target);
        performance.channels[side as usize]
            .loaded
            .as_ref()
            .and_then(|loaded| loaded.track.bpm)
            .map(|bpm| bpm * f64::from(performance.speed(side)))
            .filter(|bpm| bpm.is_finite() && (20.0..=400.0).contains(bpm))
            .unwrap_or(120.0)
    }

    fn update_fx_routing(&self) {
        for target in Target::ALL {
            if let Some(rack) = self.fx_target(target) {
                rack.set_presets(self.performance.fx_units.effects_for(target));
            }
        }
        self.output.set_bus_fx_tempo(self.fx_bpm(Target::Master));
    }

    fn change_fx_settings(&mut self, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.performance.fx_units.settings);
        self.update_fx_routing();
        self.performance.fx_units.status = self
            .performance
            .fx_units
            .settings
            .save(&self.library.path)
            .err()
            .map(|error| format!("Could not save FX units: {error}"));
    }

    fn fire_release_fx(&mut self, index: usize, cx: &mut Context<Self>) {
        let Unit { target, preset } = self.performance.fx_units.settings.units[index];
        let release = preset.release;
        if let Some(side) = target.deck() {
            self.performance.channels[side as usize]
                .transport
                .set_effect_enabled(false);
        }
        let units = &mut self.performance.fx_units;
        for (unit, enabled) in units.settings.units.iter().zip(&mut units.enabled) {
            if unit.target == target {
                *enabled = false;
            }
        }
        let release_id = &mut units.release_id[target as usize];
        *release_id = release_id.wrapping_add(1);
        let id = *release_id;
        self.update_fx_routing();
        if let Some(rack) = self.fx_target(target) {
            rack.set_release(Some(release));
        }
        let repeats = if release.kind == ReleaseKind::Echo {
            4.0
        } else {
            1.5
        };
        let duration =
            Duration::from_secs_f64(60.0 * release.beats.beats() / self.fx_bpm(target) * repeats);
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(duration).await;
            let _ = view.update(cx, |deck, cx| {
                if deck.performance.fx_units.release_id[target as usize] == id {
                    if let Some(rack) = deck.fx_target(target) {
                        rack.set_release(None);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn render_fx_units(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let units = &self.performance.fx_units;
        let external = self.output.route().is_external();
        div()
            .id("fx-units")
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .child(
                header_button("fx-units-toggle", "FX units")
                    .h_6()
                    .text_xs()
                    .when(units.open, |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.performance.fx_units.open = !deck.performance.fx_units.open;
                        deck.update_fx_routing();
                        cx.notify();
                    })),
            )
            .when(units.open, |panel| {
                panel
                    .children([0, 1].map(|index| self.render_fx_unit(index, cx)))
                    .when(external, |panel| {
                        panel.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("Master and sampler FX require internal mixing."),
                        )
                    })
                    .when_some(units.status.clone(), |panel, status| {
                        panel.child(div().text_xs().text_color(rgb(WARNING)).child(status))
                    })
            })
    }

    fn render_fx_unit(&self, index: usize, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let units = &self.performance.fx_units;
        let Unit { target, preset } = units.settings.units[index];
        let slot = units.preset_slot[index];
        let enabled = units.enabled[index];
        let available = target
            .deck()
            .map_or(!self.output.route().is_external(), |side| {
                self.performance.layout.enables(side)
            });
        let setting = |name, label: String| header_button(name, label).h_5().px_1().text_xs();
        div()
            .id(("fx-unit", index))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_xs()
            .child(
                div()
                    .text_color(rgb(MUTED))
                    .child(format!("FX {}", index + 1)),
            )
            .child(
                setting("fx-unit-target", target.label().into()).on_click(cx.listener(
                    move |deck, _, _, cx| {
                        deck.change_fx_settings(|settings| {
                            settings.units[index].target = target.next()
                        });
                        cx.notify();
                    },
                )),
            )
            .child(
                setting("fx-unit-active", if enabled { "On" } else { "Off" }.into())
                    .when(enabled, |button| button.bg(rgb(SELECTED)))
                    .when(!available, |button| button.opacity(0.45))
                    .when(available, |button| {
                        button.on_click(cx.listener(move |deck, _, _, cx| {
                            deck.performance.fx_units.enabled[index] = !enabled;
                            deck.update_fx_routing();
                            cx.notify();
                        }))
                    }),
            )
            .child(
                setting("fx-unit-kind", preset.effect.kind.label().into()).on_click(cx.listener(
                    move |deck, _, _, cx| {
                        deck.change_fx_settings(|settings| {
                            settings.units[index].preset.effect.kind = preset.effect.kind.next()
                        });
                        cx.notify();
                    },
                )),
            )
            .child(
                setting(
                    "fx-unit-beats",
                    format!("{} beat", preset.effect.division.label()),
                )
                .on_click(cx.listener(move |deck, _, _, cx| {
                    deck.change_fx_settings(|settings| {
                        settings.units[index].preset.effect.division = preset.effect.division.next()
                    });
                    cx.notify();
                })),
            )
            .child(
                setting("fx-unit-depth", format!("{}%", preset.effect.depth)).on_click(
                    cx.listener(move |deck, _, _, cx| {
                        deck.change_fx_settings(|settings| {
                            settings.units[index].preset.effect.depth =
                                if preset.effect.depth >= 100 {
                                    10
                                } else {
                                    (preset.effect.depth + 10).min(100)
                                };
                        });
                        cx.notify();
                    }),
                ),
            )
            .child(
                setting("fx-unit-release-kind", preset.release.kind.label().into()).on_click(
                    cx.listener(move |deck, _, _, cx| {
                        deck.change_fx_settings(|settings| {
                            settings.units[index].preset.release.kind = preset.release.kind.next()
                        });
                        cx.notify();
                    }),
                ),
            )
            .child(
                setting(
                    "fx-unit-release-beats",
                    format!("{} beat tail", preset.release.beats.label()),
                )
                .on_click(cx.listener(move |deck, _, _, cx| {
                    deck.change_fx_settings(|settings| {
                        settings.units[index].preset.release.beats = preset.release.beats.next()
                    });
                    cx.notify();
                })),
            )
            .child(
                setting("fx-unit-release", "Release FX".into())
                    .when(!available, |button| button.opacity(0.45))
                    .when(available, |button| {
                        button.on_click(
                            cx.listener(move |deck, _, _, cx| deck.fire_release_fx(index, cx)),
                        )
                    }),
            )
            .child(
                setting("fx-unit-preset", format!("Preset {}", slot + 1)).on_click(cx.listener(
                    move |deck, _, _, cx| {
                        deck.performance.fx_units.preset_slot[index] = (slot + 1) % 3;
                        cx.notify();
                    },
                )),
            )
            .child(
                setting("fx-unit-recall", "Recall".into()).on_click(cx.listener(
                    move |deck, _, _, cx| {
                        deck.change_fx_settings(|settings| {
                            settings.units[index].preset = settings.presets[slot]
                        });
                        cx.notify();
                    },
                )),
            )
            .child(
                setting("fx-unit-store", "Save preset".into()).on_click(cx.listener(
                    move |deck, _, _, cx| {
                        deck.change_fx_settings(|settings| {
                            settings.presets[slot] = settings.units[index].preset
                        });
                        cx.notify();
                    },
                )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rack_memory_reopens_assignments_and_effect_presets() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("library.sqlite");
        fs::write(&path, []).unwrap();
        let mut settings = Settings::default();
        settings.units[1].target = Target::Sampler;
        settings.presets[2].release.kind = ReleaseKind::Fade;
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), settings);
    }
}
