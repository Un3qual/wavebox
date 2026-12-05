mod model;
#[cfg(target_os = "macos")]
mod native;

#[cfg(target_os = "macos")]
pub(super) use app::Midi;
#[cfg(target_os = "macos")]
pub(super) use model::Action;

#[cfg(target_os = "macos")]
mod app {
    use std::{
        path::Path,
        time::{Duration, Instant},
    };

    use gpui::{Context, IntoElement, div, prelude::*, px, rgb};

    use super::{
        model::{Action, Binding, Bindings, Feedback, InputEvent, Mapper, NoteRelease, RelativeCc},
        native::{Destination, DestinationId, Input},
    };
    use crate::desktop::{
        LINE, MUTED, PreviewDeck, SELECTED, WARNING, WELL, header_button, preparation::HOT_SLOTS,
    };

    pub(in crate::desktop) struct Midi {
        input: Option<Input>,
        input_error: Option<i32>,
        next_scan: Option<Instant>,
        mapper: Mapper,
        destinations: Vec<Destination>,
        destination: Option<DestinationId>,
        feedback: Feedback,
        note_off: NoteRelease,
        choose_output: bool,
        open: bool,
        enabled: bool,
        saving: bool,
        load_failed: bool,
        message: Option<String>,
    }

    impl Midi {
        pub(in crate::desktop) fn new(path: &Path) -> Self {
            let mut midi = Self {
                input: None,
                input_error: None,
                next_scan: None,
                mapper: Mapper::default(),
                destinations: Vec::new(),
                destination: None,
                feedback: Feedback::default(),
                note_off: NoteRelease::default(),
                choose_output: false,
                open: false,
                enabled: true,
                saving: false,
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

        pub(in crate::desktop) fn pause(&mut self) {
            if let Some(input) = &mut self.input {
                input.active(false);
            }
            self.mapper.clear_pressed();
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

        fn source_count(&self) -> usize {
            self.input.as_ref().map_or(0, Input::source_count)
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
            if self.next_scan.is_none_or(|next| now >= next) {
                self.next_scan = Some(now + Duration::from_secs(1));
                let count = input.source_count();
                input.refresh_sources();
                self.mapper.forget_disconnected(|id| input.has_source(id));
                changed |= count != input.source_count();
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
                self.mapper.clear_pressed();
                self.mapper.learning = None;
                self.message = Some("MIDI input overflowed. Try the control again.".into());
                return true;
            }
            for message in input.messages() {
                if let Some(event) = self.mapper.receive(message).filter(|_| !self.saving) {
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
        pub(in crate::desktop) fn tick_midi(&mut self, cx: &mut Context<Self>) {
            if !self.performance.active {
                return;
            }
            let mut events = Vec::new();
            let changed = self.midi.poll(&mut events);
            let mut events = events.into_iter().peekable();
            while let Some(event) = events.next() {
                match event {
                    InputEvent::Run(action @ Action::Jog(_, _), mut steps) => {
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
            let path = self.library.path.clone();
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
                        Ok(()) => deck.midi.mapper.update_bindings(bindings),
                        Err(error) => {
                            deck.midi.mapper.clear_pressed();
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

        pub(in crate::desktop) fn render_midi(&self, cx: &mut Context<Self>) -> impl IntoElement {
            let midi = &self.midi;
            let count = midi.source_count();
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
                                            deck.midi.pause();
                                        }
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
                        (Some(Action::Play(_) | Action::HotCue(_, _)), _) => {
                            "Press a MIDI button or pad"
                        }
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
                            let label = side.deck();
                            div()
                                .id(id)
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_xs()
                                .child(div().w(px(52.0)).child(label))
                                .child(self.midi_button(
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
                                .child(self.midi_button(
                                    "midi-gain",
                                    "Gain",
                                    Action::Gain(side),
                                    cx,
                                ))
                                .child(self.midi_button(
                                    "midi-tempo",
                                    "Tempo",
                                    Action::Tempo(side),
                                    cx,
                                ))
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
            id: &'static str,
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
