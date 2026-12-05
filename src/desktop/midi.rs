mod model;
#[cfg(target_os = "macos")]
mod native;

#[cfg(target_os = "macos")]
pub(super) use app::Midi;
#[cfg(target_os = "macos")]
pub(super) use model::{Action, Control as PadControl};

#[cfg(target_os = "macos")]
mod app {
    use std::{
        collections::BTreeMap,
        path::Path,
        time::{Duration, Instant},
    };

    use gpui::{Context, IntoElement, PathPromptOptions, div, prelude::*, px, rgb};

    use super::{
        model::{
            Action, Binding, Bindings, Feedback, InputEvent, Mapper, NoteRelease, Profile,
            RelativeCc,
        },
        native::{Destination, DestinationId, Input, SourceInfo},
    };
    use crate::desktop::{
        LINE, MUTED, PreviewDeck, SELECTED, WARNING, WELL, header_button,
        performance::{ManualLoopAction, MemoryStep, PadMode, Side},
        preparation::HOT_SLOTS,
    };

    pub(in crate::desktop) struct Midi {
        input: Option<Input>,
        input_error: Option<i32>,
        next_scan: Option<Instant>,
        mapper: Mapper,
        sources: Vec<SourceInfo>,
        destinations: Vec<Destination>,
        destination: Option<DestinationId>,
        feedback: Feedback,
        note_off: NoteRelease,
        choose_output: bool,
        open: bool,
        more_mappings: bool,
        enabled: bool,
        window_active: bool,
        pub(in crate::desktop) jogging: [bool; Side::ALL.len()],
        saving: bool,
        profile_busy: bool,
        profile: Option<ProfileImport>,
        load_failed: bool,
        message: Option<String>,
    }

    struct ProfileImport {
        profile: Profile,
        sources: BTreeMap<i32, i32>,
    }

    impl Midi {
        pub(in crate::desktop) fn new(path: &Path) -> Self {
            let mut midi = Self {
                input: None,
                input_error: None,
                next_scan: None,
                mapper: Mapper::default(),
                sources: Vec::new(),
                destinations: Vec::new(),
                destination: None,
                feedback: Feedback::default(),
                note_off: NoteRelease::default(),
                choose_output: false,
                open: false,
                more_mappings: false,
                enabled: true,
                window_active: false,
                jogging: [false; Side::ALL.len()],
                saving: false,
                profile_busy: false,
                profile: None,
                load_failed: false,
                message: None,
            };
            match Bindings::load(path) {
                Ok(bindings) => midi.mapper.bindings = bindings,
                Err(error) => {
                    midi.message = Some(format!("Could not read MIDI mappings: {error}"));
                    midi.load_failed = true;
                }
            }
            midi
        }

        pub(in crate::desktop) fn set_window_active(&mut self, active: bool) {
            self.window_active = active;
        }

        fn pause(&mut self, events: &mut Vec<InputEvent>) {
            if let Some(input) = &mut self.input {
                input.active(false);
            }
            self.mapper.cancel_inputs(events);
            self.mapper.learning = None;
            self.next_scan = None;
        }

        pub(in crate::desktop) fn stop_feedback(&mut self) {
            self.select_feedback(None);
        }

        fn select_feedback(&mut self, destination: Option<DestinationId>) {
            if self.destination == destination {
                return;
            }
            if let Some((previous, input)) = self.destination.zip(self.input.as_mut()) {
                let words = self
                    .feedback
                    .update(&Bindings::default(), self.note_off, |_| false);
                let _ = input.send_feedback(previous, &words);
            }
            self.destination = destination;
            self.feedback = Feedback::default();
            self.choose_output = false;
        }

        fn poll(&mut self, events: &mut Vec<InputEvent>) -> bool {
            let mut changed = false;
            if self.input.is_none() && self.input_error.is_none() {
                match Input::open() {
                    Ok(input) => self.input = Some(input),
                    Err(status) => self.input_error = Some(status),
                }
                changed = true;
            }
            let Some(input) = &mut self.input else {
                return changed;
            };
            input.active(self.enabled);
            let now = Instant::now();
            let mut disconnected = Vec::new();
            if self.next_scan.is_none_or(|next| now >= next) {
                self.next_scan = Some(now + Duration::from_secs(1));
                disconnected = input.refresh_sources();
                self.mapper.forget_disconnected(
                    |id| input.has_source(id) && !disconnected.contains(&id),
                    events,
                );
                let sources = input.sources();
                if sources != self.sources {
                    if let Some(import) = &mut self.profile {
                        import
                            .sources
                            .retain(|_, id| sources.iter().any(|source| source.id == *id));
                    }
                    self.sources = sources;
                    changed = true;
                }
                let destinations = input.destinations();
                if destinations != self.destinations {
                    self.destinations = destinations;
                    if self
                        .destination
                        .is_some_and(|id| !self.destinations.iter().any(|out| out.id == id))
                    {
                        self.destination = None;
                        self.feedback = Feedback::default();
                        self.message = Some("MIDI feedback output disconnected".into());
                    }
                    changed = true;
                }
            }
            if input.overflowed() {
                input.messages().for_each(drop);
                self.mapper.cancel_inputs(events);
                self.mapper.learning = None;
                self.message = Some("MIDI input overflowed. Try the control again.".into());
                return true;
            }
            for message in input
                .messages()
                .filter(|message| !disconnected.contains(&message.source()))
            {
                if self.saving {
                    self.mapper.rearm(message);
                } else if let Some(event) = self.mapper.receive(message) {
                    let learned = matches!(event, InputEvent::Learn(_));
                    events.push(event);
                    if learned {
                        break;
                    }
                }
            }
            changed
        }
    }

    impl PreviewDeck {
        pub(in crate::desktop) fn pause_midi(&mut self, cx: &mut Context<Self>) {
            let mut releases = Vec::new();
            self.midi.pause(&mut releases);
            self.release_midi_controls(releases, cx);
        }

        fn release_midi_controls(&mut self, releases: Vec<InputEvent>, cx: &mut Context<Self>) {
            for event in releases {
                if let InputEvent::Hold(action, false) = event {
                    self.apply_midi_hold(action, false, cx);
                }
            }
            if self.performance.release_midi_slices() {
                cx.notify();
            }
        }

        pub(in crate::desktop) fn tick_midi(&mut self, cx: &mut Context<Self>) {
            if !self.performance.active {
                return;
            }
            let mut events = Vec::new();
            let changed = self.midi.poll(&mut events);
            let mut events = events.into_iter().peekable();
            while let Some(event) = events.next() {
                match event {
                    InputEvent::Run(
                        action @ (Action::Jog(_, _) | Action::JogPlatter(_, _)),
                        mut steps,
                    ) => {
                        while let Some(InputEvent::Run(next, delta)) = events.peek() {
                            if *next != action {
                                break;
                            }
                            steps += delta;
                            events.next();
                        }
                        if steps != 0.0 {
                            self.apply_performance_midi(action, steps, cx);
                        }
                    }
                    InputEvent::Run(action, value) => {
                        self.apply_performance_midi(action, value, cx)
                    }
                    InputEvent::PadPress(side, slot, control) => {
                        self.trigger_midi_pad(side, slot, control, self.midi.window_active, cx);
                    }
                    InputEvent::PadRelease(control) => {
                        if self.performance.release_midi_slice(control) {
                            cx.notify();
                        }
                    }
                    InputEvent::Hold(action, pressed) => self.apply_midi_hold(action, pressed, cx),
                    InputEvent::Learn(binding) => self.save_midi_mapping(Some(binding), cx),
                }
            }
            if self.send_midi_feedback() || changed {
                cx.notify();
            }
        }

        fn send_midi_feedback(&mut self) -> bool {
            let midi = &mut self.midi;
            let Some((destination, input)) = midi.destination.zip(midi.input.as_mut()) else {
                return false;
            };
            let words = midi
                .feedback
                .update(&midi.mapper.bindings, midi.note_off, |action| {
                    self.performance.midi_feedback_state(action)
                });
            if let Err(error) = input.send_feedback(destination, &words) {
                midi.destination = None;
                midi.feedback = Feedback::default();
                midi.message = Some(error);
                return true;
            }
            false
        }

        fn save_midi_mapping(&mut self, binding: Option<Binding>, cx: &mut Context<Self>) {
            if self.midi.saving || self.midi.load_failed {
                return;
            }
            let mut bindings = self.midi.mapper.bindings.clone();
            match binding {
                Some(binding) => bindings.bind(binding),
                None => {
                    let Some(action) = self.midi.mapper.learning.take() else {
                        return;
                    };
                    bindings.unbind(action);
                }
            }
            self.save_midi_bindings(bindings, false, cx);
        }

        fn save_midi_bindings(
            &mut self,
            bindings: Bindings,
            imported: bool,
            cx: &mut Context<Self>,
        ) {
            let path = self.library.path.clone();
            let mut releases = Vec::new();
            self.midi.mapper.release_held(&mut releases);
            self.release_midi_controls(releases, cx);
            self.midi.saving = true;
            self.midi.message = None;
            cx.spawn(async move |view, cx| {
                let (bindings, result) = cx
                    .background_executor()
                    .spawn(async move {
                        let result = bindings.save(&path);
                        (bindings, result)
                    })
                    .await;
                let _ = view.update(cx, |deck, cx| {
                    deck.midi.saving = false;
                    match result {
                        Ok(()) => {
                            deck.midi.mapper.update_bindings(bindings);
                            if imported {
                                deck.midi.profile = None;
                                deck.midi.message = Some("Imported MIDI profile".into());
                            }
                        }
                        Err(error) => {
                            deck.midi.mapper.cancel_inputs(&mut Vec::new());
                            deck.midi.message =
                                Some(format!("Could not save MIDI mapping: {error}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        }

        fn import_midi_profile(&mut self, cx: &mut Context<Self>) {
            if self.midi.saving || self.midi.load_failed || self.midi.profile_busy {
                return;
            }
            self.midi.profile_busy = true;
            self.midi.mapper.learning = None;
            self.midi.message = None;
            let chooser = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Import a Wavebox MIDI profile".into()),
            });
            cx.spawn(async move |view, cx| {
                let result = match chooser.await {
                    Ok(Ok(Some(mut paths))) => match paths.pop() {
                        Some(path) => cx
                            .background_executor()
                            .spawn(async move { Profile::load(&path) })
                            .await
                            .map(Some)
                            .map_err(|error| error.to_string()),
                        None => Ok(None),
                    },
                    Ok(Ok(None)) => Ok(None),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                let _ = view.update(cx, |deck, cx| {
                    deck.midi.profile_busy = false;
                    match result {
                        Ok(Some(profile)) => {
                            deck.midi.profile = Some(ProfileImport {
                                profile,
                                sources: BTreeMap::new(),
                            });
                        }
                        Ok(None) => {}
                        Err(error) => {
                            deck.midi.message =
                                Some(format!("Could not import MIDI profile: {error}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        }

        fn export_midi_profile(&mut self, cx: &mut Context<Self>) {
            let midi = &mut self.midi;
            if midi.saving || midi.profile_busy || midi.mapper.bindings.is_empty() {
                return;
            }
            let profile = Profile::new(&midi.mapper.bindings, |id| {
                midi.sources
                    .iter()
                    .find(|source| source.id == id)
                    .map(|source| source.name.clone())
            });
            let catalog = self.library.path.clone();
            let folder = catalog
                .parent()
                .filter(|path| path.is_dir())
                .unwrap_or_else(|| Path::new("."));
            let chooser = cx.prompt_for_new_path(folder, Some("wavebox-midi-profile.json"));
            midi.profile_busy = true;
            midi.message = None;
            cx.spawn(async move |view, cx| {
                let result = match chooser.await {
                    Ok(Ok(Some(mut path))) => {
                        if path.extension().is_none() {
                            path.set_extension("json");
                        }
                        cx.background_executor()
                            .spawn(async move { profile.export(&path, &catalog) })
                            .await
                            .map(|()| true)
                            .map_err(|error| error.to_string())
                    }
                    Ok(Ok(None)) => Ok(false),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                let _ = view.update(cx, |deck, cx| {
                    deck.midi.profile_busy = false;
                    deck.midi.message = match result {
                        Ok(true) => Some("Exported MIDI profile".into()),
                        Ok(false) => None,
                        Err(error) => Some(format!("Could not export MIDI profile: {error}")),
                    };
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        }

        fn apply_midi_profile(&mut self, cx: &mut Context<Self>) {
            let midi = &mut self.midi;
            if midi.saving || midi.load_failed || midi.profile_busy {
                return;
            }
            let (Some(import), Some(input)) = (&midi.profile, &mut midi.input) else {
                return;
            };
            let _ = input.refresh_sources();
            let result = if import.sources.values().all(|id| input.has_source(*id)) {
                import.profile.merge(&midi.mapper.bindings, &import.sources)
            } else {
                Err(std::io::Error::other("A selected MIDI input disconnected"))
            };
            match result {
                Ok(bindings) => {
                    midi.mapper.learning = None;
                    self.save_midi_bindings(bindings, true, cx);
                }
                Err(error) => {
                    midi.message = Some(error.to_string());
                    cx.notify();
                }
            }
        }

        fn render_midi_profile(&self, cx: &mut Context<Self>) -> gpui::Div {
            let midi = &self.midi;
            let busy = midi.saving || midi.profile_busy;
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .when(!busy && !midi.load_failed, |row| {
                            row.child(
                                header_button("midi-profile-import", "Import profile")
                                    .h_6()
                                    .text_xs()
                                    .on_click(cx.listener(|deck, _, _, cx| deck.import_midi_profile(cx))),
                            )
                        })
                        .when(!busy && !midi.mapper.bindings.is_empty(), |row| {
                            row.child(
                                header_button("midi-profile-export", "Export profile")
                                    .h_6()
                                    .text_xs()
                                    .on_click(cx.listener(|deck, _, _, cx| deck.export_midi_profile(cx))),
                            )
                        }),
                )
                .when_some(midi.profile.as_ref(), |panel, import| {
                    let status = if midi.sources.is_empty() {
                        "Connect a MIDI input to apply this profile."
                    } else {
                        "Choose an input for each profile source. Applying replaces conflicting mappings."
                    };
                    panel
                        .child(div().text_xs().text_color(rgb(MUTED)).child(status))
                        .child(
                            div()
                                .id("midi-profile-sources")
                                .max_h(px(144.0))
                                .overflow_y_scroll()
                                .children(import.profile.sources.iter().enumerate().map(
                                    |(index, (&reference, name))| {
                                        div()
                                            .id(("midi-profile-source", index))
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_1()
                                            .text_xs()
                                            .child(format!("{name} ({reference}) →"))
                                            .children(midi.sources.iter().enumerate().map(|(index, input)| {
                                                let id = input.id;
                                                header_button(
                                                    ("midi-profile-input", index),
                                                    format!("{} ({id})", input.name),
                                                )
                                                .h_6()
                                                .text_xs()
                                                .when(import.sources.get(&reference) == Some(&id), |button| {
                                                    button.bg(rgb(SELECTED))
                                                })
                                                .on_click(cx.listener(move |deck, _, _, cx| {
                                                    if !deck.midi.saving && !deck.midi.profile_busy
                                                        && let Some(import) = &mut deck.midi.profile
                                                    {
                                                        import.sources.insert(reference, id);
                                                        deck.midi.message = None;
                                                        cx.notify();
                                                    }
                                                }))
                                            }))
                                    },
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .when(!busy, |row| {
                                    row.child(
                                        header_button("midi-profile-cancel", "Cancel import")
                                            .h_6()
                                            .text_xs()
                                            .on_click(cx.listener(|deck, _, _, cx| {
                                                deck.midi.profile = None;
                                                deck.midi.message = None;
                                                cx.notify();
                                            })),
                                    )
                                    .when(import.sources.len() == import.profile.sources.len(), |row| {
                                        row.child(
                                            header_button("midi-profile-apply", "Apply profile")
                                                .h_6()
                                                .text_xs()
                                                .on_click(cx.listener(|deck, _, _, cx| {
                                                    deck.apply_midi_profile(cx)
                                                })),
                                        )
                                    })
                                }),
                        )
                })
        }

        fn render_additional_mappings(&self, side: Side, cx: &mut Context<Self>) -> gpui::Div {
            let controls = [
                ("CUE", Action::DeckCue(side)),
                ("Load", Action::Load(side)),
                ("Prev cue", Action::MemoryCue(side, MemoryStep::Previous)),
                ("Next cue", Action::MemoryCue(side, MemoryStep::Next)),
                ("Loop in", Action::ManualLoop(side, ManualLoopAction::In)),
                ("Loop out", Action::ManualLoop(side, ManualLoopAction::Out)),
                ("Reloop", Action::ManualLoop(side, ManualLoopAction::Reloop)),
                ("Exit loop", Action::ExitLoop(side)),
                ("Sync", Action::Sync(side)),
                ("Master", Action::Master(side)),
                ("Hot cue mode", Action::SetPadMode(side, PadMode::HotCues)),
                ("Slicer mode", Action::SetPadMode(side, PadMode::Slicer)),
                (
                    "Beat jump mode",
                    Action::SetPadMode(side, PadMode::BeatJump),
                ),
                (
                    "Beat loop mode",
                    Action::SetPadMode(side, PadMode::BeatLoop),
                ),
                (
                    "Key Shift mode",
                    Action::SetPadMode(side, PadMode::KeyShift),
                ),
                ("Pad FX mode", Action::SetPadMode(side, PadMode::PadFx)),
            ];
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1()
                .children(
                    controls
                        .into_iter()
                        .enumerate()
                        .map(|(index, (label, action))| {
                            self.midi_button(("midi-extra-action", index), label, action, cx)
                        }),
                )
                .children((0..HOT_SLOTS.len()).map(|slot| {
                    self.midi_button(
                        ("midi-active-pad", slot),
                        format!("Pad {}", slot + 1),
                        Action::ActivePad(side, slot as u8),
                        cx,
                    )
                }))
        }

        pub(in crate::desktop) fn render_midi(&self, cx: &mut Context<Self>) -> impl IntoElement {
            let midi = &self.midi;
            let count = midi.sources.len();
            let status = match (midi.input_error, count) {
                (Some(status), _) => format!("CoreMIDI unavailable ({status})"),
                (_, 0) => "No MIDI inputs".into(),
                (_, 1) => "1 MIDI input".into(),
                (_, count) => format!("{count} MIDI inputs"),
            };
            div()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(rgb(LINE))
                .bg(rgb(WELL))
                .px_3()
                .py_1()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(
                            header_button("midi-toggle", "MIDI")
                                .h_6()
                                .text_xs()
                                .when(midi.open, |button| button.bg(rgb(SELECTED)))
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    deck.midi.open = !deck.midi.open;
                                    if !deck.midi.open {
                                        deck.midi.mapper.learning = None;
                                        deck.midi.choose_output = false;
                                    }
                                    cx.notify();
                                })),
                        )
                        .when(midi.open, |row| {
                            row.child(div().text_color(rgb(MUTED)).child(status)).child(
                                header_button(
                                    "midi-enable",
                                    if midi.enabled {
                                        "Mute input"
                                    } else {
                                        "Enable input"
                                    },
                                )
                                .h_6()
                                .text_xs()
                                .on_click(cx.listener(
                                    |deck, _, _, cx| {
                                        deck.midi.enabled = !deck.midi.enabled;
                                        if !deck.midi.enabled {
                                            deck.pause_midi(cx);
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .when(midi.open, |row| {
                            row.child(
                                header_button(
                                    "midi-mapping-page",
                                    if midi.more_mappings {
                                        "Basic mappings"
                                    } else {
                                        "More mappings"
                                    },
                                )
                                .h_6()
                                .text_xs()
                                .on_click(cx.listener(
                                    |deck, _, _, cx| {
                                        deck.midi.more_mappings = !deck.midi.more_mappings;
                                        deck.midi.mapper.learning = None;
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                )
                .when(midi.open, |panel| {
                    let learning = midi.mapper.learning;
                    let prompt = match (learning, midi.saving) {
                        (_, true) => "Saving MIDI mapping…",
                        (Some(Action::Gain(_) | Action::Tempo(_) | Action::Crossfader), _) => {
                            "Move a MIDI fader or knob"
                        }
                        (Some(Action::Jog(_, _)), _) => {
                            "Choose the jog encoding, then turn the control"
                        }
                        (Some(_), _) => "Press a MIDI button or pad",
                        _ => "Select a control to learn a MIDI mapping",
                    };
                    panel
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(prompt)
                                .when_some(learning, |row, action| {
                                    row.child(
                                        header_button("midi-cancel", "Cancel")
                                            .h_6()
                                            .text_xs()
                                            .on_click(cx.listener(|deck, _, _, cx| {
                                                deck.midi.mapper.learning = None;
                                                cx.notify();
                                            })),
                                    )
                                    .when(
                                        midi.mapper.bindings.contains(action),
                                        |row| {
                                            row.child(
                                                header_button("midi-clear", "Clear mapping")
                                                    .h_6()
                                                    .text_xs()
                                                    .on_click(cx.listener(|deck, _, _, cx| {
                                                        deck.save_midi_mapping(None, cx)
                                                    })),
                                            )
                                        },
                                    )
                                }),
                        )
                        .when_some(learning, |panel, action| {
                            let Action::Jog(side, selected) = action else {
                                return panel;
                            };
                            panel.child(
                                div().flex().gap_1().children(
                                    [
                                        (
                                            "midi-jog-twos",
                                            "Two’s complement",
                                            RelativeCc::TwosComplement,
                                        ),
                                        (
                                            "midi-jog-offset",
                                            "Binary offset",
                                            RelativeCc::BinaryOffset,
                                        ),
                                        (
                                            "midi-jog-sign",
                                            "Sign/magnitude",
                                            RelativeCc::SignMagnitude,
                                        ),
                                    ]
                                    .map(
                                        |(id, label, encoding)| {
                                            header_button(id, label)
                                                .h_6()
                                                .text_xs()
                                                .when(selected == encoding, |button| {
                                                    button.bg(rgb(SELECTED))
                                                })
                                                .on_click(cx.listener(move |deck, _, _, cx| {
                                                    if let Some(input) = &deck.midi.input {
                                                        input.messages().for_each(drop);
                                                    }
                                                    deck.midi.mapper.learning =
                                                        Some(Action::Jog(side, encoding));
                                                    cx.notify();
                                                }))
                                        },
                                    ),
                                ),
                            )
                        })
                        .children(self.performance.shown_decks().map(|side| {
                            let id = ["midi-deck-a", "midi-deck-b", "midi-deck-c", "midi-deck-d"]
                                [side as usize];
                            let row = div()
                                .id(id)
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_xs()
                                .child(div().flex_none().w(px(52.0)).child(side.deck()));
                            if midi.more_mappings {
                                return row.child(self.render_additional_mappings(side, cx));
                            }
                            row.child(self.midi_button(
                                "midi-play",
                                "Play/Pause",
                                Action::Play(side),
                                cx,
                            ))
                            .children(HOT_SLOTS.iter().enumerate().map(|(slot, &label)| {
                                const IDS: [&str; 8] = [
                                    "midi-hot-a",
                                    "midi-hot-b",
                                    "midi-hot-c",
                                    "midi-hot-d",
                                    "midi-hot-e",
                                    "midi-hot-f",
                                    "midi-hot-g",
                                    "midi-hot-h",
                                ];
                                self.midi_button(
                                    IDS[slot],
                                    label,
                                    Action::HotCue(side, slot as u8),
                                    cx,
                                )
                            }))
                            .child(self.midi_button("midi-gain", "Gain", Action::Gain(side), cx))
                            .child(self.midi_button("midi-tempo", "Tempo", Action::Tempo(side), cx))
                            .child(self.midi_button(
                                "midi-jog",
                                "Jog",
                                Action::Jog(side, RelativeCc::TwosComplement),
                                cx,
                            ))
                        }))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .items_center()
                                .child(self.midi_button(
                                    "midi-crossfader",
                                    "Crossfader",
                                    Action::Crossfader,
                                    cx,
                                ))
                                .child(self.render_feedback_menu(cx)),
                        )
                        .child(self.render_midi_profile(cx))
                        .when_some(midi.message.clone(), |panel, message| {
                            panel.child(div().text_xs().text_color(rgb(WARNING)).child(message))
                        })
                })
        }

        fn render_feedback_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
            let midi = &self.midi;
            let label = midi
                .destinations
                .iter()
                .find(|output| Some(output.id) == midi.destination)
                .map_or_else(
                    || "Feedback off".into(),
                    |output| format!("Feedback · {}", output.name),
                );
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1()
                .child(
                    header_button("midi-feedback-toggle", label)
                        .h_6()
                        .text_xs()
                        .when(midi.choose_output, |button| button.bg(rgb(SELECTED)))
                        .on_click(cx.listener(|deck, _, _, cx| {
                            deck.midi.choose_output = !deck.midi.choose_output;
                            cx.notify();
                        })),
                )
                .when(midi.choose_output, |row| {
                    row.when(midi.destination.is_some(), |row| {
                        row.child(
                            header_button("midi-feedback-off", "Turn feedback off")
                                .h_6()
                                .text_xs()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    deck.midi.select_feedback(None);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(midi.destinations.is_empty(), |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("No MIDI outputs"),
                        )
                    })
                    .children(midi.destinations.iter().enumerate().map(|(index, output)| {
                        let id = output.id;
                        div().id(("midi-feedback-choice", index)).child(
                            header_button("midi-feedback-destination", output.name.clone())
                                .h_6()
                                .text_xs()
                                .when(Some(id) == midi.destination, |button| {
                                    button.bg(rgb(SELECTED))
                                })
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.midi.select_feedback(Some(id));
                                    deck.midi.choose_output = false;
                                    cx.notify();
                                })),
                        )
                    }))
                    .when(!midi.destinations.is_empty(), |row| {
                        let label = match midi.note_off {
                            NoteRelease::ZeroVelocity => "Off sends Note On 0",
                            NoteRelease::Explicit => "Off sends Note Off",
                        };
                        row.child(
                            header_button("midi-feedback-encoding", label)
                                .h_6()
                                .text_xs()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    deck.midi.note_off = match deck.midi.note_off {
                                        NoteRelease::ZeroVelocity => NoteRelease::Explicit,
                                        NoteRelease::Explicit => NoteRelease::ZeroVelocity,
                                    };
                                    deck.midi.feedback = Feedback::default();
                                    cx.notify();
                                })),
                        )
                    })
                })
        }

        fn midi_button(
            &self,
            id: impl Into<gpui::ElementId>,
            label: impl Into<String>,
            action: Action,
            cx: &mut Context<Self>,
        ) -> gpui::Stateful<gpui::Div> {
            let midi = &self.midi;
            let label = label.into();
            let waiting = midi
                .mapper
                .learning
                .is_some_and(|selected| selected.same_target(action));
            let mapped = midi.mapper.bindings.contains(action);
            let label = if waiting {
                format!("{label}…")
            } else if mapped {
                format!("{label} ✓")
            } else {
                label
            };
            header_button(id, label)
                .h_6()
                .px_2()
                .text_xs()
                .when(waiting, |button| button.bg(rgb(SELECTED)))
                .on_click(cx.listener(move |deck, _, _, cx| {
                    let midi = &mut deck.midi;
                    if !midi.saving && !midi.load_failed {
                        if let Some(input) = &midi.input {
                            input.messages().for_each(drop);
                        }
                        midi.mapper.learning =
                            Some(midi.mapper.bindings.action_for(action).unwrap_or(action));
                        midi.message = None;
                        cx.notify();
                    }
                }))
        }
    }
}
