#[cfg(test)]
#[path = "tests.rs"]
mod tests;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{self, Read},
    path::Path,
    time::{Duration, Instant},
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
    DeckCue(Side),
    Load(Side),
    HotCue(Side, u8),
    Gain(Side),
    Tempo(Side),
    Crossfader,
    Jog(Side, RelativeCc),
    JogTouch(Side),
    JogPlatter(Side, RelativeCc),
    Browse(RelativeCc),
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
            | Self::DeckCue(side)
            | Self::Load(side)
            | Self::HotCue(side, _)
            | Self::Gain(side)
            | Self::Tempo(side)
            | Self::Jog(side, _)
            | Self::JogTouch(side)
            | Self::JogPlatter(side, _)
            | Self::MemoryCue(side, _)
            | Self::ManualLoop(side, _)
            | Self::ExitLoop(side)
            | Self::Sync(side)
            | Self::Master(side)
            | Self::SetPadMode(side, _)
            | Self::ActivePad(side, _) => Some(side),
            Self::Crossfader | Self::Browse(_) => None,
        }
    }

    fn continuous(self) -> bool {
        matches!(self, Self::Gain(_) | Self::Tempo(_) | Self::Crossfader)
            || self.relative().is_some()
    }

    fn relative(self) -> Option<RelativeCc> {
        match self {
            Self::Jog(_, encoding) | Self::JogPlatter(_, encoding) | Self::Browse(encoding) => {
                Some(encoding)
            }
            _ => None,
        }
    }

    fn feedback_capable(self) -> bool {
        matches!(
            self,
            Self::Play(_)
                | Self::DeckCue(_)
                | Self::Load(_)
                | Self::HotCue(_, _)
                | Self::Sync(_)
                | Self::Master(_)
                | Self::SetPadMode(_, _)
        )
    }

    pub(super) fn same_target(self, other: Self) -> bool {
        match (self, other) {
            (Self::Jog(a, _), Self::Jog(b, _))
            | (Self::JogPlatter(a, _), Self::JogPlatter(b, _)) => a == b,
            (Self::Browse(_), Self::Browse(_)) => true,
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
    #[serde(default, skip_serializing_if = "is_false")]
    high_resolution: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    feedback_velocity: Option<u8>,
}

fn is_false(value: &bool) -> bool {
    !value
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

    fn for_control(&self, control: Control) -> Option<Binding> {
        self.bindings
            .iter()
            .copied()
            .find(|binding| binding.owns(control))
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
        self.bindings
            .retain(|old| !old.action.same_target(binding.action) && !old.overlaps(binding));
        self.bindings.push(binding);
    }

    pub(super) fn unbind(&mut self, action: Action) {
        self.bindings
            .retain(|binding| !binding.action.same_target(action));
    }
}

impl Binding {
    fn new(control: Control, action: Action) -> Self {
        Self {
            control,
            action,
            high_resolution: false,
            feedback_velocity: None,
        }
    }

    fn fine_control(self) -> Option<Control> {
        self.high_resolution.then(|| Control {
            number: self.control.number + 32,
            ..self.control
        })
    }

    fn owns(self, control: Control) -> bool {
        self.control == control || self.fine_control() == Some(control)
    }

    fn overlaps(self, other: Self) -> bool {
        self.owns(other.control)
            || other
                .fine_control()
                .is_some_and(|control| self.owns(control))
    }

    fn reserve_controls(self, controls: &mut HashSet<Control>) -> bool {
        controls.insert(self.control)
            && self
                .fine_control()
                .is_none_or(|control| controls.insert(control))
    }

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
            || (self.high_resolution
                && (!matches!(self.action, Action::Tempo(_)) || control.number > 31))
            || self
                .feedback_velocity
                .is_some_and(|velocity| !self.action.feedback_capable() || velocity > 127)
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
            if !binding.reserve_controls(&mut controls) || validated.contains(binding.action) {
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
            if !binding.reserve_controls(&mut controls) {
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
    Hold(Action, bool),
}

#[derive(Default)]
pub(super) struct Mapper {
    pub(super) bindings: Bindings,
    pub(super) learning: Option<Action>,
    pressed: HashSet<Control>,
    held: HashMap<Control, Action>,
    tempo_msb: HashMap<Control, (u8, Instant)>,
}

impl Mapper {
    pub(super) fn cancel_inputs(&mut self, events: &mut Vec<InputEvent>) {
        self.pressed.clear();
        self.tempo_msb.clear();
        self.release_held(events);
    }

    pub(super) fn release_held(&mut self, events: &mut Vec<InputEvent>) {
        events.extend(
            self.held
                .drain()
                .map(|(control, action)| Self::release(control, action)),
        );
    }

    fn release(control: Control, action: Action) -> InputEvent {
        match action {
            Action::ActivePad(_, _) => InputEvent::PadRelease(control),
            _ => InputEvent::Hold(action, false),
        }
    }

    pub(super) fn forget_disconnected(
        &mut self,
        is_connected: impl Fn(i32) -> bool,
        events: &mut Vec<InputEvent>,
    ) {
        self.pressed.retain(|control| is_connected(control.source));
        self.tempo_msb
            .retain(|control, _| is_connected(control.source));
        self.held.retain(|&control, action| {
            let connected = is_connected(control.source);
            if !connected {
                events.push(Self::release(control, *action));
            }
            connected
        });
    }

    pub(super) fn update_bindings(&mut self, bindings: Bindings) {
        self.pressed
            .retain(|&control| bindings.for_control(control).is_some());
        self.tempo_msb.clear();
        self.bindings = bindings;
    }

    #[cfg(target_os = "macos")]
    pub(super) fn rearm(&mut self, message: Message) {
        if !message.is_pressed() {
            self.pressed.remove(&message.control);
        }
    }

    pub(super) fn receive(&mut self, message: Message) -> Option<InputEvent> {
        self.receive_at(message, Instant::now())
    }

    fn receive_at(&mut self, message: Message, now: Instant) -> Option<InputEvent> {
        let control = message.control;
        let pressed = message.is_pressed();
        if !pressed {
            self.pressed.remove(&control);
            if let Some(action) = self.held.remove(&control) {
                return Some(Self::release(control, action));
            }
        }

        if let Some(action) = self.learning {
            self.tempo_msb.clear();
            let matches_control = if let Some(encoding) = action.relative() {
                control.kind == Kind::Cc && encoding.steps(message.value) != 0
            } else if action.continuous() {
                control.kind == Kind::Cc
            } else {
                pressed && self.pressed.insert(control)
            };
            if matches_control {
                self.learning = None;
                return Some(InputEvent::Learn(Binding::new(control, action)));
            }
            return None;
        }

        let binding = self.bindings.for_control(control)?;
        let action = binding.action;
        if binding.high_resolution {
            return self.tempo_position(binding, message, now);
        }
        if let Some(encoding) = action.relative() {
            let steps = encoding.steps(message.value);
            return (steps != 0).then_some(InputEvent::Run(action, f32::from(steps)));
        }
        if action.continuous() {
            return Some(InputEvent::Run(
                action,
                position(u16::from(message.value), 128),
            ));
        }
        if !pressed || !self.pressed.insert(control) {
            return None;
        }
        Some(match action {
            Action::ActivePad(side, slot) => {
                self.held.insert(control, action);
                InputEvent::PadPress(side, slot, control)
            }
            Action::DeckCue(_) | Action::JogTouch(_) => {
                self.held.insert(control, action);
                InputEvent::Hold(action, true)
            }
            _ => InputEvent::Run(action, 1.0),
        })
    }

    fn tempo_position(
        &mut self,
        binding: Binding,
        message: Message,
        now: Instant,
    ) -> Option<InputEvent> {
        // Take each MSB once, and discard old partial samples across MIDI polls.
        const MAX_PAIR_GAP: Duration = Duration::from_millis(50);
        if message.control == binding.control {
            self.tempo_msb.insert(binding.control, (message.value, now));
            return None;
        }
        let (msb, received) = self.tempo_msb.remove(&binding.control)?;
        if now.saturating_duration_since(received) > MAX_PAIR_GAP {
            return None;
        }
        let value = (u16::from(msb) << 7) | u16::from(message.value);
        Some(InputEvent::Run(binding.action, position(value, 16_384)))
    }
}

fn position(value: u16, resolution: u16) -> f32 {
    // Preserve both endpoints and the exact center detent.
    let midpoint = resolution / 2;
    if value < midpoint {
        f32::from(value) / f32::from(resolution)
    } else {
        0.5 + f32::from(value - midpoint) / f32::from(resolution - 2)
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
    lights: BTreeMap<u32, u8>,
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
            let velocity = binding.feedback_velocity.unwrap_or(127);
            if velocity == 0 || !binding.action.feedback_capable() {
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
                .or_insert_with(|| Some(if state(binding.action) { velocity } else { 0 }));
        }
        let lights: BTreeMap<_, _> = candidates
            .into_iter()
            .filter_map(|(address, light)| Some((address, light?)))
            .collect();
        let mut updates = Vec::new();
        for (&address, &was_lit) in &self.lights {
            if was_lit != 0 && !lights.contains_key(&address) {
                updates.push(Self::word(address, 0, note_off));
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

    fn word(address: u32, velocity: u8, note_off: NoteRelease) -> u32 {
        if velocity != 0 {
            address | u32::from(velocity)
        } else if (address >> 20) & 0xf == 9 && note_off == NoteRelease::Explicit {
            address & !(1 << 20)
        } else {
            address
        }
    }
}
