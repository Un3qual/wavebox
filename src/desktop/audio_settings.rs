use std::path::Path;

use gpui::{Context, IntoElement, div, prelude::*, px, rgb};

use super::{
    LINE, MUTED, PreviewDeck, SELECTED, WARNING, WELL,
    audio::{
        AudioOutput, InputDevice, OutputBuffer, OutputDevices, OutputPreferences, OutputRoute,
        RecordingInput, buffer_label, pair_label, scan_inputs,
    },
    header_button,
};

#[derive(Default)]
pub(super) struct AudioSettings {
    pub(super) open: bool,
    draft: OutputPreferences,
    devices: OutputDevices,
    inputs: Vec<InputDevice>,
    input_error: Option<String>,
    message: Option<String>,
}

impl AudioSettings {
    pub fn load(catalog: &Path) -> (Self, AudioOutput) {
        let mut settings = Self::default();
        let preferences = OutputPreferences::load(catalog).unwrap_or_else(|error| {
            settings.message = Some(format!("Could not read audio settings: {error}"));
            OutputPreferences::default()
        });
        (settings, AudioOutput::with_preferences(preferences))
    }

    fn refresh_devices(&mut self) {
        match OutputDevices::scan() {
            Ok(devices) => self.devices = devices,
            Err(error) => self.message = Some(format!("Could not list audio devices: {error}")),
        }
        match scan_inputs() {
            Ok(inputs) => {
                self.inputs = inputs;
                self.input_error = None;
            }
            Err(error) => {
                self.inputs.clear();
                self.input_error = Some(format!("Could not list recording inputs: {error}"));
            }
        }
    }
}

impl PreviewDeck {
    fn audio_settings_lock(&self) -> Option<&'static str> {
        if self.recording.in_use() {
            Some("Finish recording before applying audio settings.")
        } else if self.preview.transport.is_playing()
            || self.wave_pointer.is_some()
            || self.performance.audio_in_use()
        {
            Some("Pause playback before applying audio settings.")
        } else {
            None
        }
    }

    fn apply_audio_settings(&mut self, cx: &mut Context<Self>) {
        if self.audio_settings_lock().is_some() {
            return;
        }
        let draft = &self.audio_settings.draft;
        let result = self.output.prepare(draft.clone()).and_then(|output| {
            draft.save(&self.library.path)?;
            Ok(output)
        });
        match result {
            Ok(output) => {
                self.stop_library_audition();
                if output.route() == OutputRoute::ExternalTwo {
                    self.performance.set_four_decks(false);
                }
                self.output = output;
                self.audio_settings.message = None;
                self.performance.clear_output_error();
            }
            Err(error) => {
                self.audio_settings.message =
                    Some(format!("Could not apply audio settings: {error}"));
            }
        }
        cx.notify();
    }

    pub(super) fn render_audio_settings_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = self
            .output
            .active_output()
            .map_or("Audio settings", |output| {
                if output.using_default_fallback {
                    "Audio settings · fallback"
                } else {
                    "Audio settings"
                }
            });
        header_button("audio-settings", label)
            .h_6()
            .text_xs()
            .when(self.audio_settings.open, |button| button.bg(rgb(SELECTED)))
            .on_click(cx.listener(|deck, _, _, cx| {
                let settings = &mut deck.audio_settings;
                settings.open = !settings.open;
                if settings.open {
                    settings.draft = deck.output.preferences().clone();
                    settings.refresh_devices();
                }
                cx.notify();
            }))
    }

    pub(super) fn render_audio_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.audio_settings;
        let default = settings.devices.default.as_deref().unwrap_or("Unavailable");
        let active = self.output.active_output().map_or_else(
            || "Idle".into(),
            |output| {
                let pairs = output.route.pairs();
                let buffer = buffer_label(output.buffer);
                if pairs.is_empty() {
                    format!("{} · {buffer}", output.name)
                } else {
                    format!("{} · {buffer} · {pairs}", output.name)
                }
            },
        );
        let locked = self.audio_settings_lock();
        let missing = settings.draft.device.as_ref().filter(|saved| {
            !settings
                .devices
                .available
                .iter()
                .any(|device| device.id == saved.id)
        });
        let devices = div()
            .id("audio-outputs")
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .max_h(px(96.0))
            .overflow_y_scroll()
            .child(
                header_button(
                    "audio-system-default",
                    format!("System default · {default}"),
                )
                .h_6()
                .flex_none()
                .px_2()
                .text_xs()
                .when(settings.draft.device.is_none(), |button| {
                    button.bg(rgb(SELECTED))
                })
                .on_click(cx.listener(|deck, _, _, cx| {
                    deck.audio_settings.draft.device = None;
                    cx.notify();
                })),
            )
            .children(
                settings
                    .devices
                    .available
                    .iter()
                    .enumerate()
                    .map(|(index, device)| {
                        let selected = settings
                            .draft
                            .device
                            .as_ref()
                            .is_some_and(|saved| saved.id == device.id);
                        let label = if settings
                            .devices
                            .available
                            .iter()
                            .filter(|item| item.name == device.name)
                            .count()
                            > 1
                        {
                            format!("{} · {}", device.name, device.id)
                        } else {
                            device.name.clone()
                        };
                        let device = device.clone();
                        header_button(("audio-device", index), label)
                            .h_6()
                            .flex_none()
                            .px_2()
                            .text_xs()
                            .when(selected, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.audio_settings.draft.device = Some(device.clone());
                                cx.notify();
                            }))
                    }),
            );
        let buffers = div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().text_xs().text_color(rgb(MUTED)).child("Buffer"))
            .children(
                OutputBuffer::OPTIONS
                    .into_iter()
                    .enumerate()
                    .map(|(index, buffer)| {
                        header_button(("audio-buffer", index), buffer.label())
                            .h_6()
                            .px_2()
                            .text_xs()
                            .when(settings.draft.buffer == buffer, |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.audio_settings.draft.buffer = buffer;
                                cx.notify();
                            }))
                    }),
            );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("Current output · {active}")),
                    )
                    .child(
                        header_button("refresh-audio-devices", "Refresh devices")
                            .h_6()
                            .flex_none()
                            .px_2()
                            .text_xs()
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.audio_settings.message = None;
                                deck.audio_settings.refresh_devices();
                                cx.notify();
                            })),
                    )
                    .child(
                        header_button("apply-audio-settings", "Apply")
                            .h_6()
                            .flex_none()
                            .px_2()
                            .text_xs()
                            .when(locked.is_some(), |button| button.opacity(0.45))
                            .when(locked.is_none(), |button| {
                                button.on_click(
                                    cx.listener(|deck, _, _, cx| deck.apply_audio_settings(cx)),
                                )
                            }),
                    ),
            )
            .when_some(locked, |panel, reason| {
                panel.child(div().text_xs().text_color(rgb(MUTED)).child(reason))
            })
            .when_some(settings.message.clone(), |panel, message| {
                panel.child(div().text_xs().text_color(rgb(WARNING)).child(message))
            })
            .when_some(missing, |panel, device| {
                let recovery = match settings.draft.route {
                    OutputRoute::Stereo => "Wavebox can use the system default.",
                    _ => "Reconnect it or choose another compatible device.",
                };
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(WARNING))
                        .child(format!("{} is unavailable. {recovery}", device.name,)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().text_xs().text_color(rgb(MUTED)).child("Routing"))
                    .children(OutputRoute::OPTIONS.into_iter().enumerate().map(
                        |(index, route)| {
                            header_button(("audio-route", index), route.label())
                                .h_6()
                                .px_2()
                                .text_xs()
                                .when(settings.draft.route == route, |button| {
                                    button.bg(rgb(SELECTED))
                                })
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.audio_settings.draft.route = route;
                                    cx.notify();
                                }))
                        },
                    )),
            )
            .when_some(
                settings.draft.route.minimum_channels(),
                |panel, channels| {
                    let route = settings.draft.route;
                    let requirement = if route.is_external() {
                        format!("Select an output device with at least {channels} channels")
                    } else {
                        format!("Requires at least {channels} output channels")
                    };
                    panel.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{} · {requirement}", route.pairs())),
                    )
                },
            )
            .child(buffers)
            .child(devices)
            .when(settings.draft.route.is_external(), |panel| {
                panel.child(self.render_recording_input(cx))
            })
    }

    fn render_recording_input(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.audio_settings;
        let selected = settings.draft.recording_input.as_ref();
        let current = selected.and_then(|choice| {
            settings
                .inputs
                .iter()
                .find(|input| input.device.id == choice.device.id)
        });
        let devices = div()
            .id("recording-input-devices")
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .max_h(px(92.0))
            .overflow_y_scroll()
            .child(
                header_button("recording-input-off", "Off")
                    .h_6()
                    .px_2()
                    .text_xs()
                    .when(selected.is_none(), |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.audio_settings.draft.recording_input = None;
                        cx.notify();
                    })),
            )
            .children(settings.inputs.iter().enumerate().map(|(index, input)| {
                let device = input.device.clone();
                let chosen = selected.is_some_and(|choice| choice.device.id == device.id);
                let duplicate = settings
                    .inputs
                    .iter()
                    .filter(|item| item.device.name == device.name)
                    .count()
                    > 1;
                let label = if duplicate {
                    format!("{} · {}", device.name, device.id)
                } else {
                    device.name.clone()
                };
                header_button(("recording-input-device", index), label)
                    .h_6()
                    .flex_none()
                    .px_2()
                    .text_xs()
                    .when(chosen, |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        let recording = &mut deck.audio_settings.draft.recording_input;
                        if recording
                            .as_ref()
                            .is_none_or(|choice| choice.device.id != device.id)
                        {
                            *recording = Some(RecordingInput {
                                device: device.clone(),
                                pair: 0,
                            });
                        }
                        cx.notify();
                    }))
            }));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .pt_1()
            .child(div().text_xs().child("Mixer return input"))
            .child(devices)
            .when_some(current.zip(selected), |panel, (input, selected)| {
                panel.child(
                    div()
                        .id("recording-input-pairs")
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .max_h(px(58.0))
                        .overflow_y_scroll()
                        .child(div().text_xs().text_color(rgb(MUTED)).child("Channels"))
                        .children((0..input.pairs).map(|pair| {
                            header_button(
                                ("recording-input-pair", usize::from(pair)),
                                pair_label(pair),
                            )
                            .h_6()
                            .px_2()
                            .text_xs()
                            .when(selected.pair == pair, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(
                                move |deck, _, _, cx| {
                                    if let Some(input) =
                                        &mut deck.audio_settings.draft.recording_input
                                    {
                                        input.pair = pair;
                                        cx.notify();
                                    }
                                },
                            ))
                        })),
                )
            })
            .when_some(selected.filter(|_| current.is_none()), |panel, input| {
                panel.child(div().text_xs().text_color(rgb(WARNING)).child(format!(
                    "Recording input {} is unavailable",
                    input.device.name
                )))
            })
            .when_some(settings.input_error.clone(), |panel, error| {
                panel.child(div().text_xs().text_color(rgb(WARNING)).child(error))
            })
    }
}
