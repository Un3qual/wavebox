use gpui::{Keystroke, Modifiers, OperatingSystem};
use serde::{Deserialize, Serialize};

use crate::desktop::performance::Side;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(super) struct Key {
    pub(super) name: String,
    modifiers: Modifiers,
}

impl From<&Keystroke> for Key {
    fn from(stroke: &Keystroke) -> Self {
        Self {
            name: stroke.key.clone(),
            modifiers: stroke.modifiers,
        }
    }
}

impl Key {
    pub(super) fn matches(&self, stroke: &Keystroke) -> bool {
        self.name == stroke.key && self.modifiers == stroke.modifiers
    }

    pub(super) fn label(&self, os: OperatingSystem) -> String {
        Keystroke {
            key: self.name.clone(),
            key_char: None,
            modifiers: self.modifiers,
        }
        .unparse(os)
    }

    pub(super) fn reserved(&self) -> bool {
        matches!(
            self.name.as_str(),
            "" | "enter" | "escape" | "up" | "down" | "tab"
        ) || (self.modifiers.platform
            && (matches!(self.name.as_str(), "f" | "l" | "q" | ",")
                || (self.modifiers.shift && matches!(self.name.as_str(), "m" | "w"))))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Play,
    Cue,
    Load,
    Loop,
    TempoDown,
    TempoUp,
    Pad(u8),
}

impl Action {
    pub(super) const ALL: [Self; 14] = [
        Self::Play,
        Self::Cue,
        Self::Load,
        Self::Loop,
        Self::TempoDown,
        Self::TempoUp,
        Self::Pad(0),
        Self::Pad(1),
        Self::Pad(2),
        Self::Pad(3),
        Self::Pad(4),
        Self::Pad(5),
        Self::Pad(6),
        Self::Pad(7),
    ];

    pub(super) fn label(self) -> String {
        match self {
            Self::Play => "Play or pause".into(),
            Self::Cue => "Deck CUE".into(),
            Self::Load => "Load selected track".into(),
            Self::Loop => "Toggle saved loop".into(),
            Self::TempoDown => "Decrease tempo".into(),
            Self::TempoUp => "Increase tempo".into(),
            Self::Pad(index) => format!("Pad {}", char::from(b'A' + index.min(7))),
        }
    }

    fn default_key(self) -> Option<Key> {
        let (name, alt) = match self {
            Self::Play => ("space".to_owned(), false),
            Self::Loop => ("l".to_owned(), false),
            Self::TempoDown => ("left".to_owned(), true),
            Self::TempoUp => ("right".to_owned(), true),
            Self::Pad(index) => ((index + 1).to_string(), false),
            Self::Cue | Self::Load => return None,
        };
        Some(Key {
            name,
            modifiers: Modifiers {
                alt,
                ..Modifiers::default()
            },
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(super) struct Command {
    pub(super) deck: Option<Side>,
    pub(super) action: Action,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Binding {
    pub(super) command: Command,
    pub(super) key: Key,
}

pub(super) fn defaults() -> Vec<Binding> {
    Action::ALL
        .into_iter()
        .filter_map(|action| {
            let key = action.default_key()?;
            Some(Binding {
                command: Command { deck: None, action },
                key,
            })
        })
        .collect()
}
