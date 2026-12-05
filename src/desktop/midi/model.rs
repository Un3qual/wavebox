#[cfg(test)]
#[path = "tests.rs"]
mod tests;

use std::{collections::HashSet, fs, io, path::Path};

use serde::{Deserialize, Serialize};

use crate::desktop::performance::Side;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum Action {
    Play(Side),
    HotCue(Side, u8),
    Gain(Side),
    Tempo(Side),
    Crossfader,
}

impl Action {
    fn continuous(self) -> bool {
        matches!(self, Self::Gain(_) | Self::Tempo(_) | Self::Crossfader)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Note,
    Cc,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
struct Control {
    source: i32,
    group: u8,
    channel: u8,
    kind: Kind,
    number: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Message {
    control: Control,
    value: u8,
}

impl Message {
    #[cfg(target_os = "macos")]
    pub(super) fn source(self) -> i32 {
        self.control.source
    }

    fn is_pressed(self) -> bool {
        self.value
            >= if self.control.kind == Kind::Note {
                1
            } else {
                64
            }
    }
}

pub(super) fn decode_packet(source: i32, mut words: &[u32]) -> impl Iterator<Item = Message> {
    // A UMP's four-bit message type determines its length, including reserved types.
    const WORD_COUNTS: [usize; 16] = [1, 1, 1, 2, 2, 4, 1, 1, 2, 2, 2, 3, 3, 4, 4, 4];
    std::iter::from_fn(move || {
        while let Some(&word) = words.first() {
            let [message_type, status, number, value] = word.to_be_bytes();
            words = words.get(WORD_COUNTS[usize::from(message_type >> 4)]..)?;
            if message_type >> 4 != 2 || number > 127 || value > 127 {
                continue;
            }
            let (kind, value) = match status >> 4 {
                8 => (Kind::Note, 0),
                9 => (Kind::Note, value),
                11 if number < 120 => (Kind::Cc, value),
                _ => continue,
            };
            return Some(Message {
                control: Control {
                    source,
                    group: message_type & 0x0f,
                    channel: status & 0x0f,
                    kind,
                    number,
                },
                value,
            });
        }
        None
    })
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Binding {
    control: Control,
    action: Action,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Bindings {
    version: u8,
    bindings: Vec<Binding>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            version: 1,
            bindings: Vec::new(),
        }
    }
}

impl Bindings {
    pub(super) fn load(catalog: &Path) -> io::Result<Self> {
        let data = match fs::read(catalog.with_added_extension("midi.json")) {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let saved: Self = serde_json::from_slice(&data).map_err(io::Error::other)?;
        if saved.version != Self::default().version {
            return Err(io::Error::other("Unknown MIDI mapping version"));
        }

        let mut bindings = Self::default();
        for binding in saved.bindings {
            let control = binding.control;
            let valid_number = match control.kind {
                Kind::Cc => control.number < 120,
                Kind::Note => control.number < 128,
            };
            if !valid_number
                || control.group > 15
                || control.channel > 15
                || (binding.action.continuous() && control.kind != Kind::Cc)
                || matches!(binding.action, Action::HotCue(_, slot) if slot >= 8)
            {
                return Err(io::Error::other("Invalid MIDI binding"));
            }
            bindings.bind(binding);
        }
        Ok(bindings)
    }

    pub(super) fn save(&self, catalog: &Path) -> io::Result<()> {
        let path = catalog.with_added_extension("midi.json");
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(file.as_file_mut(), self).map_err(io::Error::other)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }

    pub(super) fn contains(&self, action: Action) -> bool {
        self.bindings.iter().any(|binding| binding.action == action)
    }

    pub(super) fn bind(&mut self, binding: Binding) {
        self.bindings
            .retain(|old| old.action != binding.action && old.control != binding.control);
        self.bindings.push(binding);
    }

    pub(super) fn unbind(&mut self, action: Action) {
        self.bindings.retain(|binding| binding.action != action);
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum InputEvent {
    Learn(Binding),
    Run(Action, f32),
}

#[derive(Default)]
pub(super) struct Mapper {
    pub(super) bindings: Bindings,
    pub(super) learning: Option<Action>,
    pressed: HashSet<Control>,
}

impl Mapper {
    pub(super) fn clear_pressed(&mut self) {
        self.pressed.clear();
    }

    pub(super) fn forget_disconnected(&mut self, is_connected: impl Fn(i32) -> bool) {
        self.pressed.retain(|control| is_connected(control.source));
    }

    pub(super) fn update_bindings(&mut self, bindings: Bindings) {
        self.pressed.retain(|control| {
            bindings
                .bindings
                .iter()
                .any(|binding| binding.control == *control)
        });
        self.bindings = bindings;
    }

    pub(super) fn receive(&mut self, message: Message) -> Option<InputEvent> {
        let control = message.control;
        let pressed = message.is_pressed();
        if !pressed {
            self.pressed.remove(&control);
        }

        if let Some(action) = self.learning {
            if if action.continuous() {
                control.kind == Kind::Cc
            } else {
                pressed && self.pressed.insert(control)
            } {
                self.learning = None;
                return Some(InputEvent::Learn(Binding { control, action }));
            }
            return None;
        }

        let binding = self
            .bindings
            .bindings
            .iter()
            .find(|binding| binding.control == control)?;
        let action = binding.action;
        if action.continuous() {
            let value = f32::from(message.value);
            // Preserve both endpoints and the usual hardware center detent at 64.
            let position = if value < 64.0 {
                value / 128.0
            } else {
                0.5 + (value - 64.0) / 126.0
            };
            return Some(InputEvent::Run(action, position));
        }
        (pressed && self.pressed.insert(control)).then_some(InputEvent::Run(action, 1.0))
    }
}
