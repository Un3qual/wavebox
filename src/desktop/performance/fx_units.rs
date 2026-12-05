use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

use gpui::{Context, Div, MouseButton, div, prelude::*, rgb};
use serde::{Deserialize, Serialize};

use crate::desktop::{
    LINE, MUTED, PreviewDeck, SELECTED, WARNING, WELL,
    audio::{EchoDivision, EffectKind, FxPreset, RackControl, ReleaseFx, ReleaseKind},
    header_button,
    style::ControlHint,
};

use super::{Performance, Side, sampler::TransitionSound};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    second: Option<FxPreset>,
    release: ReleaseFx,
}

impl Preset {
    const fn new(kind: EffectKind, division: EchoDivision, depth: u8) -> Self {
        Self {
            effect: FxPreset::new(kind, division, depth),
            second: None,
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
    #[serde(default)]
    transition: TransitionSettings,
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
            transition: TransitionSettings::default(),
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
struct TapTempo {
    last: Option<Instant>,
    bpm: Option<f64>,
}

impl TapTempo {
    fn tap(&mut self, now: Instant) {
        if let Some(last) = self.last {
            let bpm = 60.0 / now.duration_since(last).as_secs_f64();
            if bpm > 400.0 {
                return;
            }
            if bpm >= 20.0 {
                self.bpm = Some(bpm);
            }
        }
        self.last = Some(now);
    }
}

#[derive(Default)]
pub(super) struct Units {
    settings: Settings,
    pub(super) open: bool,
    enabled: [bool; 2],
    preset_slot: [usize; 2],
    release_id: [u64; 6],
    holds_brake: Option<(Target, u64)>,
    taps: [TapTempo; 6],
    status: Option<String>,
    transition: Transition,
}

impl Units {
    pub(super) fn transition_sounds(&self) -> [Option<TransitionSound>; 2] {
        [
            self.settings.transition.build_sound,
            self.settings.transition.drop_sound,
        ]
    }

    fn effects_for(&self, target: Target) -> impl Iterator<Item = Option<FxPreset>> {
        self.settings
            .units
            .into_iter()
            .zip(self.enabled)
            .flat_map(move |(unit, enabled)| {
                if enabled && unit.target == target {
                    [Some(unit.preset.effect), unit.preset.second]
                } else {
                    [None, None]
                }
            })
            .chain(std::iter::once(
                self.transition.effect(target, &self.settings.transition),
            ))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum TransitionProgram {
    #[default]
    FilterRise,
    DubSweep,
    PulseCut,
}

impl TransitionProgram {
    fn label(self) -> &'static str {
        match self {
            Self::FilterRise => "Filter Rise",
            Self::DubSweep => "Dub Sweep",
            Self::PulseCut => "Pulse Cut",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::FilterRise => Self::DubSweep,
            Self::DubSweep => Self::PulseCut,
            Self::PulseCut => Self::FilterRise,
        }
    }

    fn effect(self) -> FxPreset {
        let (kind, division, max_depth) = match self {
            Self::FilterRise => (EffectKind::Flanger, EchoDivision::One, 75),
            Self::DubSweep => (EffectKind::Echo, EchoDivision::Half, 65),
            Self::PulseCut => (EffectKind::Trans, EchoDivision::Quarter, 85),
        };
        FxPreset::new(kind, division, max_depth)
    }

    fn sweep(self, amount: u8) -> f32 {
        let level = f32::from(amount) * 0.01;
        level
            * match self {
                Self::FilterRise => 0.74,
                Self::DubSweep => -0.8,
                Self::PulseCut => 0.35,
            }
    }

    fn release(self) -> ReleaseFx {
        match self {
            Self::FilterRise => ReleaseFx {
                kind: ReleaseKind::Echo,
                beats: EchoDivision::One,
            },
            Self::DubSweep => ReleaseFx {
                kind: ReleaseKind::Echo,
                beats: EchoDivision::Half,
            },
            Self::PulseCut => ReleaseFx {
                kind: ReleaseKind::Fade,
                beats: EchoDivision::Half,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct TransitionSettings {
    program: TransitionProgram,
    build: FxPreset,
    release: ReleaseFx,
    build_sound: Option<TransitionSound>,
    drop_sound: Option<TransitionSound>,
}

impl Default for TransitionSettings {
    fn default() -> Self {
        let program = TransitionProgram::default();
        Self {
            program,
            build: program.effect(),
            release: program.release(),
            build_sound: None,
            drop_sound: None,
        }
    }
}

#[derive(Default)]
struct Transition {
    active: Option<Side>,
    amount: u8,
    sound_error: Option<String>,
}

impl Transition {
    fn effect(&self, target: Target, settings: &TransitionSettings) -> Option<FxPreset> {
        (self.active.is_some() && self.active == target.deck() && self.amount > 0).then(|| {
            let depth =
                (u16::from(self.amount) * u16::from(settings.build.depth.min(100)) / 100) as u8;
            FxPreset {
                depth,
                ..settings.build
            }
        })
    }
}

impl Performance {
    pub(super) fn cancel_fx_transition(&mut self, only: Option<Side>) -> bool {
        let transition = &mut self.fx_units.transition;
        let Some(side) = transition
            .active
            .filter(|&side| only.is_none_or(|only| side == only))
        else {
            return false;
        };
        transition.active = None;
        transition.amount = 0;
        let target = Target::ALL[side as usize];
        if let Some(rack) = self.channels[side as usize].transport.rack_control() {
            rack.set_sweep(0.0);
            rack.set_presets(self.fx_units.effects_for(target));
        }
        true
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn restore_fx_units(&mut self, cx: &mut Context<Self>) {
        match Settings::load(&self.library.path) {
            Ok(settings) => self.performance.fx_units.settings = settings,
            Err(error) => {
                self.performance.fx_units.status = Some(format!("Could not load FX units: {error}"))
            }
        }
        self.prepare_transition_sounds(cx);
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
        let units = &self.performance.fx_units;
        for target in Target::ALL {
            if let Some(rack) = self.fx_target(target) {
                rack.set_presets(units.effects_for(target));
                rack.set_tapped_bpm(units.taps[target as usize].bpm);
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
        if preset.release.kind == ReleaseKind::VinylBrake {
            let id = self.begin_release_fx(target, preset.release);
            self.performance.fx_units.holds_brake = Some((target, id));
            cx.notify();
        } else {
            self.release_fx_on(target, preset.release, cx);
        }
    }

    fn begin_release_fx(&mut self, target: Target, release: ReleaseFx) -> u64 {
        if let Some(side) = target.deck() {
            self.performance.cancel_fx_transition(Some(side));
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
        id
    }

    fn end_release_fx(&self, target: Target, id: u64) {
        if self.performance.fx_units.release_id[target as usize] == id
            && let Some(rack) = self.fx_target(target)
        {
            rack.set_release(None);
        }
    }

    pub(in crate::desktop) fn release_held_fx(&mut self) -> bool {
        let Some((target, id)) = self.performance.fx_units.holds_brake.take() else {
            return false;
        };
        self.end_release_fx(target, id);
        true
    }

    fn release_fx_on(&mut self, target: Target, release: ReleaseFx, cx: &mut Context<Self>) {
        let id = self.begin_release_fx(target, release);
        let repeats = if release.kind == ReleaseKind::Echo {
            4.0
        } else {
            1.5
        };
        let bpm = self.performance.fx_units.taps[target as usize]
            .bpm
            .unwrap_or_else(|| self.fx_bpm(target));
        let duration = Duration::from_secs_f64(release.duration_seconds(bpm) * repeats);
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(duration).await;
            let _ = view.update(cx, |deck, cx| {
                deck.end_release_fx(target, id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn fx_units_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        header_button("fx-units-toggle", "FX units")
            .h_6()
            .text_xs()
            .when(self.performance.fx_units.open, |button| {
                button.bg(rgb(SELECTED))
            })
            .on_click(cx.listener(|deck, _, _, cx| {
                deck.performance.fx_units.open = !deck.performance.fx_units.open;
                deck.update_fx_routing();
                cx.notify();
            }))
    }

    pub(super) fn render_fx_units(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .children([0, 1].map(|index| self.render_fx_unit(index, cx)))
            .child(self.render_fx_transition(cx))
            .when(external, |panel| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Master and sampler FX require internal mixing."),
                )
            })
            .when_some(
                units
                    .status
                    .clone()
                    .or_else(|| units.transition.sound_error.clone()),
                |panel, status| panel.child(div().text_xs().text_color(rgb(WARNING)).child(status)),
            )
    }

    fn trigger_fx_transition(&mut self, cx: &mut Context<Self>) {
        let settings = self.performance.fx_units.settings.transition;
        let transition = &mut self.performance.fx_units.transition;
        let (stage, sound) = if let Some(side) = transition.active {
            self.performance.cancel_fx_transition(Some(side));
            self.release_fx_on(Target::ALL[side as usize], settings.release, cx);
            (1, settings.drop_sound)
        } else {
            let side = self.performance.target;
            if !self.performance.channels[side as usize]
                .transport
                .is_playing()
            {
                return;
            }
            transition.active = Some(side);
            self.adjust_fx_build(25, cx);
            (0, settings.build_sound)
        };
        self.performance.fx_units.transition.sound_error = self
            .play_transition_sound(stage, sound)
            .err()
            .map(|error| format!("Could not play transition sound: {error}"));
        cx.notify();
    }

    fn adjust_fx_build(&mut self, amount: i16, cx: &mut Context<Self>) {
        let transition = &mut self.performance.fx_units.transition;
        let Some(side) = transition.active else {
            return;
        };
        transition.amount = (i16::from(transition.amount) + amount).clamp(0, 100) as u8;
        let sweep = self
            .performance
            .fx_units
            .settings
            .transition
            .program
            .sweep(transition.amount);
        if let Some(rack) = self.fx_target(Target::ALL[side as usize]) {
            rack.set_sweep(sweep);
        }
        self.update_fx_routing();
        cx.notify();
    }

    fn render_fx_transition(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let units = &self.performance.fx_units;
        let transition = &units.transition;
        let settings = units.settings.transition;
        let active = transition.active.is_some();
        let side = transition.active.unwrap_or(self.performance.target);
        let ready = self.performance.channels[side as usize]
            .transport
            .is_playing();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_xs()
            .child(
                div()
                    .text_color(rgb(MUTED))
                    .child(format!("Transition · {}", side.deck())),
            )
            .child(
                header_button("transition-program", settings.program.label())
                    .h_5()
                    .px_1()
                    .text_xs()
                    .when(!active, |button| {
                        button.on_click(cx.listener(|deck, _, _, cx| {
                            deck.change_fx_settings(|settings| {
                                let settings = &mut settings.transition;
                                let program = settings.program.next();
                                settings.program = program;
                                settings.build = program.effect();
                                settings.release = program.release();
                            });
                            cx.notify();
                        }))
                    }),
            )
            .child(
                header_button(
                    "transition-trigger",
                    if active { "Release" } else { "Build" },
                )
                .h_5()
                .px_1()
                .text_xs()
                .when(active, |button| button.bg(rgb(SELECTED)))
                .when(!ready && !active, |button| button.opacity(0.45))
                .when(ready || active, |button| {
                    button.on_click(cx.listener(|deck, _, _, cx| deck.trigger_fx_transition(cx)))
                }),
            )
            .when(!active, |row| {
                row.child(self.effect_editor(
                    "transition-build-editor",
                    settings.build,
                    |settings| Some(&mut settings.transition.build),
                    cx,
                ))
                .child(self.release_editor(
                    settings.release,
                    |settings| &mut settings.transition.release,
                    cx,
                ))
                .children(
                    [
                        ("Build sound", settings.build_sound),
                        ("Drop sound", settings.drop_sound),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(stage, (label, sound))| {
                        let sampler = &self.performance.sampler;
                        let title = sampler.transition_sound_label(stage, sound);
                        let next = sampler.next_transition_sound(sound);
                        header_button(("transition-sound", stage), format!("{label} · {title}"))
                            .h_5()
                            .px_1()
                            .text_xs()
                            .max_w_48()
                            .truncate()
                            .tooltip(|_, cx| {
                                cx.new(|_| {
                                    ControlHint(
                                        "Open Sampler and choose a one-shot from its active bank",
                                    )
                                })
                                .into()
                            })
                            .when(
                                self.output.route().is_external() || next == sound,
                                |button| button.opacity(0.45),
                            )
                            .when(
                                !self.output.route().is_external() && next != sound,
                                |button| {
                                    button.on_click(cx.listener(move |deck, _, _, cx| {
                                        deck.change_fx_settings(|settings| {
                                            if stage == 0 {
                                                settings.transition.build_sound = next;
                                            } else {
                                                settings.transition.drop_sound = next;
                                            }
                                        });
                                        deck.performance.fx_units.transition.sound_error = None;
                                        deck.prepare_transition_sounds(cx);
                                        cx.notify();
                                    }))
                                },
                            )
                    }),
                )
            })
            .when(active, |row| {
                row.child(
                    header_button("transition-less", "−")
                        .h_5()
                        .px_1()
                        .text_xs()
                        .on_click(cx.listener(|deck, _, _, cx| deck.adjust_fx_build(-25, cx))),
                )
                .child(
                    div()
                        .text_color(rgb(MUTED))
                        .child(format!("{}%", transition.amount)),
                )
                .child(
                    header_button("transition-more", "+")
                        .h_5()
                        .px_1()
                        .text_xs()
                        .on_click(cx.listener(|deck, _, _, cx| deck.adjust_fx_build(25, cx))),
                )
                .child(
                    header_button("transition-cancel", "Cancel")
                        .h_5()
                        .px_1()
                        .text_xs()
                        .on_click(cx.listener(|deck, _, _, cx| {
                            deck.performance.cancel_fx_transition(None);
                            cx.notify();
                        })),
                )
            })
    }

    fn render_fx_unit(&self, index: usize, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let units = &self.performance.fx_units;
        let Unit { target, preset } = units.settings.units[index];
        let slot = units.preset_slot[index];
        let enabled = units.enabled[index];
        let held_release = preset.release.kind == ReleaseKind::VinylBrake;
        let brake_active = units.holds_brake.is_some_and(|(held, _)| held == target);
        let tapped_bpm = units.taps[target as usize].bpm;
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
                setting(
                    "fx-unit-tap",
                    tapped_bpm.map_or_else(|| "Tap".into(), |bpm| format!("Tap {bpm:.1} BPM")),
                )
                .tooltip(|_, cx| {
                    cx.new(|_| {
                        ControlHint("Tap twice or more to set the FX tempo for this destination")
                    })
                    .into()
                })
                .when(!available, |button| button.opacity(0.45))
                .when(available, |button| {
                    button.on_click(cx.listener(move |deck, _, _, cx| {
                        deck.performance.fx_units.taps[target as usize].tap(Instant::now());
                        deck.update_fx_routing();
                        cx.notify();
                    }))
                }),
            )
            .when(tapped_bpm.is_some(), |row| {
                row.child(
                    setting("fx-unit-auto-tempo", "Auto BPM".into()).on_click(cx.listener(
                        move |deck, _, _, cx| {
                            deck.performance.fx_units.taps[target as usize] = TapTempo::default();
                            deck.update_fx_routing();
                            cx.notify();
                        },
                    )),
                )
            })
            .child(self.effect_editor(
                "fx-first-editor",
                preset.effect,
                move |settings| Some(&mut settings.units[index].preset.effect),
                cx,
            ))
            .when_some(preset.second, |row, effect| {
                row.child(div().text_color(rgb(MUTED)).child("→"))
                    .child(self.effect_editor(
                        "fx-second-editor",
                        effect,
                        move |settings| settings.units[index].preset.second.as_mut(),
                        cx,
                    ))
                    .child(
                        setting("fx-unit-reorder", "Swap effects".into()).on_click(cx.listener(
                            move |deck, _, _, cx| {
                                deck.change_fx_settings(|settings| {
                                    let preset = &mut settings.units[index].preset;
                                    if let Some(second) = &mut preset.second {
                                        std::mem::swap(&mut preset.effect, second);
                                    }
                                });
                                cx.notify();
                            },
                        )),
                    )
            })
            .child(
                setting(
                    "fx-unit-second",
                    if preset.second.is_some() {
                        "Remove effect"
                    } else {
                        "Add effect"
                    }
                    .into(),
                )
                .on_click(cx.listener(move |deck, _, _, cx| {
                    deck.change_fx_settings(|settings| {
                        let preset = &mut settings.units[index].preset;
                        preset.second = preset
                            .second
                            .is_none()
                            .then(|| FxPreset::new(EffectKind::Reverb, EchoDivision::One, 35));
                    });
                    cx.notify();
                })),
            )
            .child(self.release_editor(
                preset.release,
                move |settings| &mut settings.units[index].preset.release,
                cx,
            ))
            .child(
                setting(
                    "fx-unit-release",
                    if held_release {
                        "Hold brake"
                    } else {
                        "Release FX"
                    }
                    .into(),
                )
                .when(held_release && brake_active, |button| {
                    button.bg(rgb(SELECTED))
                })
                .when(!available, |button| button.opacity(0.45))
                .when(available && held_release, |button| {
                    button.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |deck, _, _, cx| {
                            deck.fire_release_fx(index, cx);
                        }),
                    )
                })
                .when(available && !held_release, |button| {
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
    fn effect_editor(
        &self,
        editor: &'static str,
        effect: FxPreset,
        get: impl Fn(&mut Settings) -> Option<&mut FxPreset> + Copy + 'static,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let controls = [
            ("fx-kind", effect.kind.label().into(), 0),
            ("fx-beats", format!("{} beat", effect.division.label()), 1),
            ("fx-depth", format!("{}%", effect.depth), 2),
        ];
        div()
            .id(editor)
            .flex()
            .items_center()
            .gap_1()
            .children(controls.map(|(id, label, field)| {
                header_button(id, label)
                    .h_5()
                    .px_1()
                    .text_xs()
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        deck.change_fx_settings(move |settings| {
                            let Some(effect) = get(settings) else { return };
                            match field {
                                0 => effect.kind = effect.kind.next(),
                                1 => effect.division = effect.division.next(),
                                _ => {
                                    effect.depth = if effect.depth >= 100 {
                                        10
                                    } else {
                                        (effect.depth + 10).min(100)
                                    }
                                }
                            }
                        });
                        cx.notify();
                    }))
            }))
    }

    fn release_editor(
        &self,
        release: ReleaseFx,
        get: impl Fn(&mut Settings) -> &mut ReleaseFx + Copy + 'static,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                header_button("fx-unit-release-kind", release.kind.label())
                    .h_5()
                    .px_1()
                    .text_xs()
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        deck.change_fx_settings(move |settings| {
                            get(settings).kind = release.kind.next()
                        });
                        cx.notify();
                    })),
            )
            .child(
                header_button(
                    "fx-unit-release-beats",
                    if release.kind == ReleaseKind::VinylBrake {
                        format!("{} beat stop", release.beats.label())
                    } else {
                        format!("{} beat tail", release.beats.label())
                    },
                )
                .h_5()
                .px_1()
                .text_xs()
                .on_click(cx.listener(move |deck, _, _, cx| {
                    deck.change_fx_settings(move |settings| {
                        get(settings).beats = release.beats.next()
                    });
                    cx.notify();
                })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fx_taps_latch_a_tempo_through_short_bounces_and_long_pauses() {
        let start = Instant::now();
        let mut tempo = TapTempo::default();
        for milliseconds in [0, 500, 510, 4_000] {
            tempo.tap(start + Duration::from_millis(milliseconds));
        }
        assert_eq!(tempo.bpm, Some(120.0));
        tempo.tap(start + Duration::from_millis(4_750));
        assert_eq!(tempo.bpm, Some(80.0));
    }

    #[test]
    fn rack_memory_reopens_assignments_and_effect_presets() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("library.sqlite");
        fs::write(&path, []).unwrap();
        let mut settings = Settings::default();
        settings.units[1].target = Target::Sampler;
        settings.presets[2].release.kind = ReleaseKind::Fade;
        settings.presets[2].second = Some(FxPreset::new(EffectKind::Phaser, EchoDivision::Two, 90));
        settings.transition.build = FxPreset::new(EffectKind::Trans, EchoDivision::Eighth, 65);
        settings.transition.release.kind = ReleaseKind::VinylBrake;
        settings.transition.build_sound = Some(TransitionSound { bank: 1, pad: 2 });
        settings.transition.drop_sound = Some(TransitionSound { bank: 1, pad: 3 });
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), settings);
    }

    #[test]
    fn legacy_settings_reopen_without_extra_stages_or_transition_sounds() {
        let mut saved = serde_json::to_value(Settings::default()).unwrap();
        saved.as_object_mut().unwrap().remove("transition");
        let restored: Settings = serde_json::from_value(saved).unwrap();
        assert_eq!(restored, Settings::default());
    }

    #[test]
    fn saved_extra_effect_is_routed_after_the_original_effect() {
        let mut saved = serde_json::to_value(Settings::default()).unwrap();
        saved["units"][0]["preset"]["second"] =
            serde_json::to_value(FxPreset::new(EffectKind::PingPong, EchoDivision::One, 75))
                .unwrap();
        let mut units = Units {
            settings: serde_json::from_value(saved).unwrap(),
            ..Default::default()
        };
        units.enabled[0] = true;
        let kinds: Vec<_> = units
            .effects_for(Target::A)
            .flatten()
            .map(|fx| fx.kind)
            .collect();
        assert_eq!(kinds, [EffectKind::Echo, EffectKind::PingPong]);
    }

    #[test]
    fn transition_build_combines_with_units_and_releases_after_its_original_deck_changes() {
        let mut performance = Performance::default();
        let units = &mut performance.fx_units;
        units.enabled[0] = true;
        units.transition.active = Some(Side::A);
        units.settings.transition.build = TransitionProgram::PulseCut.effect();
        units.transition.amount = 100;
        let effects: Vec<_> = units
            .effects_for(Target::A)
            .flatten()
            .map(|preset| preset.kind)
            .collect();
        assert_eq!(effects, [EffectKind::Echo, EffectKind::Trans]);
        assert_eq!(units.effects_for(Target::B).flatten().count(), 0);
        assert!(!performance.cancel_fx_transition(Some(Side::B)));
        assert!(performance.cancel_fx_transition(Some(Side::A)));
        assert_eq!(
            performance
                .fx_units
                .effects_for(Target::A)
                .flatten()
                .count(),
            1
        );
    }
}
