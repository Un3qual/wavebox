#[cfg(test)]
#[path = "tests.rs"]
mod tests;

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{self, Read},
    path::Path,
};

use serde::{Deserialize, Serialize};

use crate::desktop::{
    performance::{ManualLoopAction, MemoryStep, PadMode, Side},
    preparation::HOT_SLOTS,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum Action {
    Play(Side),
    HotCue(Side, u8),
    Gain(Side),
    Tempo(Side),
    Crossfader,
    Jog(Side, RelativeCc),
    MemoryCue(Side, MemoryStep),
    ManualLoop(Side, ManualLoopAction),
    ExitLoop(Side),
    Sync(Side),
    Master(Side),
    SetPadMode(Side, PadMode),
    ActivePad(Side, u8),
}

impl Action {
    #[cfg(target_os = "macos")]
    pub(in crate::desktop) fn side(self) -> Option<Side> {
        match self {
            Self::Play(side)
            | Self::HotCue(side, _)
            | Self::Gain(side)
            | Self::Tempo(side)
            | Self::Jog(side, _)
            | Self::MemoryCue(side, _)
            | Self::ManualLoop(side, _)
            | Self::ExitLoop(side)
            | Self::Sync(side)
            | Self::Master(side)
            | Self::SetPadMode(side, _)
            | Self::ActivePad(side, _) => Some(side),
            Self::Crossfader => None,
        }
    }

    fn continuous(self) -> bool {
        matches!(
            self,
            Self::Gain(_) | Self::Tempo(_) | Self::Crossfader | Self::Jog(_, _)
        )
    }

    pub(super) fn same_target(self, other: Self) -> bool {
        match (self, other) {
            (Self::Jog(a, _), Self::Jog(b, _)) => a == b,
            _ => self == other,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum RelativeCc {
    TwosComplement,
    BinaryOffset,
    SignMagnitude,
}

impl RelativeCc {
    fn steps(self, value: u8) -> i16 {
        let value = i16::from(value);
        match self {
            Self::TwosComplement if value >= 64 => value - 128,
            Self::TwosComplement => value,
            Self::BinaryOffset => value - 64,
            Self::SignMagnitude if value >= 64 => 64 - value,
            Self::SignMagnitude => value,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Note,
    Cc,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub(in crate::desktop) struct Control {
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
            binding.validate()?;
            bindings.bind(binding);
        }
        Ok(bindings)
    }

    pub(super) fn save(&self, catalog: &Path) -> io::Result<()> {
        write_json(&catalog.with_added_extension("midi.json"), self)
    }

    fn action_for_control(&self, control: Control) -> Option<Action> {
        self.bindings
            .iter()
            .find_map(|binding| (binding.control == control).then_some(binding.action))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    pub(super) fn contains(&self, action: Action) -> bool {
        self.action_for(action).is_some()
    }

    pub(super) fn action_for(&self, action: Action) -> Option<Action> {
        self.bindings
            .iter()
            .find_map(|binding| binding.action.same_target(action).then_some(binding.action))
    }

    pub(super) fn bind(&mut self, binding: Binding) {
        self.bindings.retain(|old| {
            !old.action.same_target(binding.action) && old.control != binding.control
        });
        self.bindings.push(binding);
    }

    pub(super) fn unbind(&mut self, action: Action) {
        self.bindings
            .retain(|binding| !binding.action.same_target(action));
    }
}

impl Binding {
    fn validate(self) -> io::Result<()> {
        let control = self.control;
        let valid_number = match control.kind {
            Kind::Cc => control.number < 120,
            Kind::Note => control.number < 128,
        };
        if !valid_number
            || control.group > 15
            || control.channel > 15
            || (self.action.continuous() && control.kind != Kind::Cc)
            || matches!(self.action, Action::HotCue(_, slot) | Action::ActivePad(_, slot) if usize::from(slot) >= HOT_SLOTS.len())
        {
            return Err(io::Error::other("Invalid MIDI binding"));
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    profile_version: u8,
    pub(super) sources: BTreeMap<i32, String>,
    bindings: Vec<Binding>,
}

impl Profile {
    pub(super) fn new(bindings: &Bindings, name: impl Fn(i32) -> Option<String>) -> Self {
        let mut sources = BTreeMap::new();
        for binding in &bindings.bindings {
            let source = binding.control.source;
            sources
                .entry(source)
                .or_insert_with(|| name(source).unwrap_or_else(|| format!("MIDI input {source}")));
        }
        Self {
            profile_version: 1,
            sources,
            bindings: bindings.bindings.clone(),
        }
    }

    pub(super) fn load(path: &Path) -> io::Result<Self> {
        const MAX_BYTES: usize = 256 * 1024;
        let mut data = Vec::new();
        fs::File::open(path)?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() > MAX_BYTES {
            return Err(io::Error::other("MIDI profile is too large"));
        }
        let profile: Self = serde_json::from_slice(&data).map_err(io::Error::other)?;
        if profile.profile_version != 1 {
            return Err(io::Error::other("Unknown MIDI profile version"));
        }
        if profile.bindings.is_empty() {
            return Err(io::Error::other("MIDI profile has no mappings"));
        }

        let mut controls = HashSet::new();
        let mut sources = HashSet::new();
        let mut validated = Bindings::default();
        for &binding in &profile.bindings {
            binding.validate()?;
            if !controls.insert(binding.control) || validated.contains(binding.action) {
                return Err(io::Error::other("MIDI profile has duplicate mappings"));
            }
            sources.insert(binding.control.source);
            validated.bind(binding);
        }
        if profile.sources.len() != sources.len()
            || !profile.sources.keys().all(|id| sources.contains(id))
        {
            return Err(io::Error::other(
                "MIDI profile sources do not match its mappings",
            ));
        }
        Ok(profile)
    }

    pub(super) fn export(&self, path: &Path, catalog: &Path) -> io::Result<()> {
        for protected in [catalog, &catalog.with_added_extension("midi.json")] {
            if path == protected || same_file::is_same_file(path, protected).unwrap_or(false) {
                return Err(io::Error::other(
                    "Choose a separate file for the MIDI profile",
                ));
            }
        }
        write_json(path, self)
    }

    pub(super) fn merge(
        &self,
        existing: &Bindings,
        sources: &BTreeMap<i32, i32>,
    ) -> io::Result<Bindings> {
        let mut controls = HashSet::new();
        let mut merged = existing.clone();
        for mut binding in self.bindings.iter().copied() {
            binding.control.source = *sources
                .get(&binding.control.source)
                .ok_or_else(|| io::Error::other("Choose a MIDI input for every profile source"))?;
            if !controls.insert(binding.control) {
                return Err(io::Error::other(
                    "Two profile mappings use the same MIDI control",
                ));
            }
            merged.bind(binding);
        }
        Ok(merged)
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file_mut(), value).map_err(io::Error::other)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[derive(Debug, PartialEq)]
pub(super) enum InputEvent {
    Learn(Binding),
    Run(Action, f32),
    PadPress(Side, u8, Control),
    PadRelease(Control),
    #[cfg(target_os = "macos")]
    ReleaseAllPads,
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

    pub(super) fn forget_disconnected(
        &mut self,
        is_connected: impl Fn(i32) -> bool,
        events: &mut Vec<InputEvent>,
    ) {
        let bindings = &self.bindings;
        self.pressed.retain(|&control| {
            let connected = is_connected(control.source);
            if !connected
                && matches!(
                    bindings.action_for_control(control),
                    Some(Action::ActivePad(_, _))
                )
            {
                events.push(InputEvent::PadRelease(control));
            }
            connected
        });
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
        if !pressed
            && self.pressed.remove(&control)
            && matches!(
                self.bindings.action_for_control(control),
                Some(Action::ActivePad(_, _))
            )
        {
            return Some(InputEvent::PadRelease(control));
        }

        if let Some(action) = self.learning {
            let matches_control = match action {
                Action::Jog(_, encoding) => {
                    control.kind == Kind::Cc && encoding.steps(message.value) != 0
                }
                _ if action.continuous() => control.kind == Kind::Cc,
                _ => pressed && self.pressed.insert(control),
            };
            if matches_control {
                self.learning = None;
                return Some(InputEvent::Learn(Binding { control, action }));
            }
            return None;
        }

        let action = self.bindings.action_for_control(control)?;
        if let Action::Jog(_, encoding) = action {
            let steps = encoding.steps(message.value);
            return (steps != 0).then_some(InputEvent::Run(action, f32::from(steps)));
        }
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
        if !pressed || !self.pressed.insert(control) {
            return None;
        }
        Some(match action {
            Action::ActivePad(side, slot) => InputEvent::PadPress(side, slot, control),
            _ => InputEvent::Run(action, 1.0),
        })
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum NoteRelease {
    #[default]
    ZeroVelocity,
    Explicit,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
pub(super) struct Feedback {
    lights: BTreeMap<u32, bool>,
}

#[cfg(target_os = "macos")]
impl Feedback {
    pub(super) fn update(
        &mut self,
        bindings: &Bindings,
        note_off: NoteRelease,
        state: impl Fn(Action) -> bool,
    ) -> Vec<u32> {
        let mut candidates = BTreeMap::new();
        for binding in &bindings.bindings {
            if !matches!(
                binding.action,
                Action::Play(_)
                    | Action::HotCue(_, _)
                    | Action::Sync(_)
                    | Action::Master(_)
                    | Action::SetPadMode(_, _)
            ) {
                continue;
            }
            let control = binding.control;
            let status = if control.kind == Kind::Note {
                0x90
            } else {
                0xb0
            };
            let address = u32::from_be_bytes([
                0x20 | control.group,
                status | control.channel,
                control.number,
                0,
            ]);
            // One output address cannot represent two independently mapped states.
            candidates
                .entry(address)
                .and_modify(|light| *light = None)
                .or_insert_with(|| Some(state(binding.action)));
        }
        let lights: BTreeMap<_, _> = candidates
            .into_iter()
            .filter_map(|(address, light)| Some((address, light?)))
            .collect();
        let mut updates = Vec::new();
        for (&address, &was_lit) in &self.lights {
            if was_lit && !lights.contains_key(&address) {
                updates.push(Self::word(address, false, note_off));
            }
        }
        for (&address, &is_lit) in &lights {
            if self.lights.get(&address) != Some(&is_lit) {
                updates.push(Self::word(address, is_lit, note_off));
            }
        }
        self.lights = lights;
        updates
    }

    fn word(address: u32, lit: bool, note_off: NoteRelease) -> u32 {
        if lit {
            address | 127
        } else if (address >> 20) & 0xf == 9 && note_off == NoteRelease::Explicit {
            address & !(1 << 20)
        } else {
            address
        }
    }
}
