use std::{fs, io, path::Path};

use gpui::{
    Context, Entity, FocusHandle, IntoElement, KeyDownEvent, OperatingSystem, Window, div,
    prelude::*, px, rgb,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{
    LINE, MUTED, PreviewDeck, SELECTED, WARNING, WELL, header_button, performance::Side,
    text_field::TextField,
};

mod shortcuts;
use shortcuts::{Action, Binding, Command, Key};

const FILE: &str = "desktop-preferences.json";

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AutoCue {
    #[default]
    Off,
    FirstSound,
    MemoryCue,
}

impl AutoCue {
    pub(super) fn frame(
        self,
        audio: &super::PreviewAudio,
        preparation: Option<&crate::TrackPreparation>,
    ) -> usize {
        match self {
            Self::Off => 0,
            Self::FirstSound => audio.first_audible_frame(),
            Self::MemoryCue => preparation
                .into_iter()
                .flat_map(|prep| &prep.marks)
                .filter(|mark| mark.slot.is_none() && mark.start_us >= 0)
                .map(|mark| audio.frame_at_us(mark.start_us))
                .filter(|&frame| frame < audio.frames)
                .min()
                .unwrap_or_else(|| audio.first_audible_frame()),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::FirstSound => "First sound",
            Self::MemoryCue => "First memory point",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Off => Self::FirstSound,
            Self::FirstSound => Self::MemoryCue,
            Self::MemoryCue => Self::Off,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
struct Settings {
    auto_cue: AutoCue,
    quantize_on_load: bool,
    quantized_loop_exit: bool,
    hot_cue_snap: bool,
    analyze_import_bpm: bool,
    analyze_import_key: bool,
    bindings: Vec<Binding>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_cue: AutoCue::default(),
            quantize_on_load: true,
            quantized_loop_exit: true,
            hot_cue_snap: false,
            analyze_import_bpm: false,
            analyze_import_key: false,
            bindings: shortcuts::defaults(),
        }
    }
}

impl Settings {
    fn lookup(&self, key: &Key) -> Option<Command> {
        self.bindings
            .iter()
            .find(|binding| &binding.key == key)
            .map(|binding| binding.command)
    }

    fn assign(
        &mut self,
        command: Command,
        key: Option<Key>,
        os: OperatingSystem,
    ) -> Result<(), String> {
        if let Some(key) = &key {
            if key.reserved() {
                return Err(format!(
                    "{} is a Wavebox navigation shortcut",
                    key.label(os)
                ));
            }
            if let Some(conflict) = self.lookup(key).filter(|other| *other != command) {
                let deck = conflict.deck.map_or("Selected deck", Side::deck);
                return Err(format!(
                    "{} is assigned to {} on {deck}",
                    key.label(os),
                    conflict.action.label()
                ));
            }
        }
        self.bindings.retain(|binding| binding.command != command);
        if let Some(key) = key {
            self.bindings.push(Binding { command, key });
        }
        Ok(())
    }
}

pub(super) struct Preferences {
    settings: Settings,
    pub open: bool,
    search: Entity<TextField>,
    capture_focus: FocusHandle,
    capture: Option<Command>,
    scope: Option<Side>,
    held: Vec<(String, Side, Action)>,
    message: Option<String>,
}

impl Preferences {
    pub fn new(catalog: &Path, window: &mut Window, cx: &mut Context<PreviewDeck>) -> Self {
        let (settings, message) = match read(catalog, FILE) {
            Ok(settings) => (settings, None),
            Err(error) => (
                Settings::default(),
                Some(format!("Could not read preferences: {error}")),
            ),
        };
        Self {
            settings,
            message,
            open: false,
            search: cx.new(|cx| {
                TextField::new(
                    "shortcut-search",
                    "TrackFilter",
                    "Search shortcuts",
                    window,
                    cx,
                )
            }),
            capture_focus: cx.focus_handle(),
            capture: None,
            scope: None,
            held: Vec::new(),
        }
    }

    pub fn analyze_on_import(&self) -> (bool, bool) {
        (
            self.settings.analyze_import_bpm,
            self.settings.analyze_import_key,
        )
    }

    pub fn auto_cue(&self) -> AutoCue {
        self.settings.auto_cue
    }
    pub fn quantize_on_load(&self) -> bool {
        self.settings.quantize_on_load
    }
    pub fn quantized_loop_exit(&self) -> bool {
        self.settings.quantized_loop_exit
    }
    pub fn hot_cue_snap(&self) -> bool {
        self.settings.hot_cue_snap
    }
}

impl PreviewDeck {
    fn save_preferences(&mut self) {
        self.preferences.message = write(&self.library.path, FILE, &self.preferences.settings)
            .err()
            .map(|error| format!("Could not save preferences: {error}"));
    }

    pub(super) fn toggle_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_preferences_keys(cx);
        self.preferences.open = !self.preferences.open;
        self.preferences.capture = None;
        if self.preferences.open {
            self.dismiss_track_menu(cx);
            super::dismiss_menu(self.toolbar_menu.take(), cx);
            self.preferences.capture_focus.focus(window, cx);
        } else {
            self.main.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn focus_preferences_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.preferences
            .search
            .read(cx)
            .focus
            .clone()
            .focus(window, cx);
    }

    pub(super) fn close_preferences(&mut self) {
        self.preferences.open = false;
        self.preferences.capture = None;
    }

    pub(super) fn preferences_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(command) = self.preferences.capture {
            if event.is_held {
                return true;
            }
            self.preferences.capture = None;
            if event.keystroke.key != "escape" {
                let key = Key::from(&event.keystroke);
                match self
                    .preferences
                    .settings
                    .assign(command, Some(key), cx.platform_info().os)
                {
                    Ok(()) => self.save_preferences(),
                    Err(error) => self.preferences.message = Some(error),
                }
            }
            cx.notify();
            return true;
        }
        if self.preferences.open
            || !self.performance.active
            || window
                .context_stack()
                .iter()
                .any(|context| context.contains("TextEntry"))
        {
            return false;
        }
        let Some(command) = self
            .preferences
            .settings
            .bindings
            .iter()
            .find(|binding| binding.key.matches(&event.keystroke))
            .map(|binding| binding.command)
        else {
            return false;
        };
        let side = command.deck.unwrap_or(self.performance.target);
        if event.is_held || !self.performance.available_decks().contains(&side) {
            return true;
        }
        match command.action {
            Action::Play => self.toggle_performance(side, cx),
            Action::Cue => self.press_keyboard_cue(side, cx),
            Action::Load => self.load_performance(side, cx),
            Action::Loop => self.toggle_performance_loop_at(side, cx),
            Action::TempoDown | Action::TempoUp => {
                self.performance.select_deck(side);
                self.adjust_performance_tempo(
                    if command.action == Action::TempoUp {
                        0.0001
                    } else {
                        -0.0001
                    },
                    cx,
                );
            }
            Action::Pad(slot) if slot < 8 => {
                self.trigger_keyboard_pad(side, usize::from(slot), window, cx)
            }
            Action::Pad(_) => return false,
        }
        if matches!(command.action, Action::Cue | Action::Pad(_)) {
            self.preferences
                .held
                .push((event.keystroke.key.clone(), side, command.action));
        }
        true
    }

    pub(super) fn preferences_key_up(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(index) = self
            .preferences
            .held
            .iter()
            .position(|(name, _, _)| name == key)
        else {
            return false;
        };
        let (_, side, action) = self.preferences.held.swap_remove(index);
        self.release_preference_action(side, action, cx);
        true
    }

    pub(super) fn release_preferences_keys(&mut self, cx: &mut Context<Self>) {
        for (_, side, action) in std::mem::take(&mut self.preferences.held) {
            self.release_preference_action(side, action, cx);
        }
    }

    fn release_preference_action(&mut self, side: Side, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Cue => self.release_keyboard_cue(side, cx),
            Action::Pad(slot) if self.performance.release_key_slice(side, usize::from(slot)) => {
                cx.notify()
            }
            _ => {}
        }
    }

    pub(super) fn render_preferences(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let prefs = &self.preferences;
        let filter = prefs.search.read(cx).text.trim().to_lowercase();
        let scope = prefs.scope;
        div()
            .id("desktop-preferences")
            .track_focus(&prefs.capture_focus)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .bg(rgb(WELL))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_lg().child("Preferences"))
                    .child(header_button("close-preferences", "Done").on_click(
                        cx.listener(|deck, _, window, cx| deck.toggle_preferences(window, cx)),
                    )),
            )
            .child(self.preference_playback_controls(cx))
            .child(self.preference_import_analysis(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().child("Keyboard shortcuts"))
                    .child(div().max_w(px(320.0)).flex_1().child(prefs.search.clone()))
                    .child(
                        header_button("shortcuts-defaults", "Restore shortcut defaults")
                            .text_xs()
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.preferences.settings.bindings = shortcuts::defaults();
                                deck.preferences.capture = None;
                                deck.save_preferences();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div().flex().items_center().gap_2().children(
                    [
                        None,
                        Some(Side::A),
                        Some(Side::B),
                        Some(Side::C),
                        Some(Side::D),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, deck)| {
                        header_button(
                            ("shortcut-deck", index),
                            deck.map_or("Selected deck", Side::deck),
                        )
                        .h_6()
                        .text_xs()
                        .when(scope == deck, |button| button.bg(rgb(SELECTED)))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.preferences.scope = deck;
                            view.preferences.capture = None;
                            cx.notify();
                        }))
                    }),
                ),
            )
            .when_some(prefs.message.clone(), |panel, message| {
                panel.child(div().text_xs().text_color(rgb(WARNING)).child(message))
            })
            .children(Action::ALL.into_iter().filter_map(|action| {
                let label = action.label();
                let command = Command {
                    deck: scope,
                    action,
                };
                let binding = prefs
                    .settings
                    .bindings
                    .iter()
                    .find(|binding| binding.command == command);
                let key = binding.map(|binding| binding.key.label(cx.platform_info().os));
                if !label.to_lowercase().contains(&filter)
                    && !key.as_ref().is_some_and(|key| key.contains(&filter))
                {
                    return None;
                }
                let capturing = prefs.capture == Some(command);
                Some(
                    div()
                        .id(gpui::SharedString::from(label.clone()))
                        .flex()
                        .gap_2()
                        .items_center()
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .pt_2()
                        .child(div().flex_1().text_sm().child(label))
                        .child(
                            header_button(
                                "bind",
                                if capturing {
                                    "Press a shortcut…".into()
                                } else {
                                    key.unwrap_or_else(|| "Assign shortcut".into())
                                },
                            )
                            .h_6()
                            .text_xs()
                            .when(capturing, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(
                                move |deck, _, window, cx| {
                                    deck.preferences.capture_focus.focus(window, cx);
                                    deck.preferences.capture = Some(command);
                                    deck.preferences.message = None;
                                    cx.notify();
                                },
                            )),
                        )
                        .when(binding.is_some(), |row| {
                            row.child(
                                header_button("clear", "Clear")
                                    .h_6()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .on_click(cx.listener(move |deck, _, _, cx| {
                                        let _ = deck.preferences.settings.assign(
                                            command,
                                            None,
                                            cx.platform_info().os,
                                        );
                                        deck.preferences.capture = None;
                                        deck.save_preferences();
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            }))
    }

    fn preference_import_analysis(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (bpm, key) = self.preferences.analyze_on_import();
        type SettingToggle = fn(&mut Settings) -> &mut bool;
        let toggles: [(&str, &str, bool, SettingToggle); 2] = [
            ("analyze-import-bpm", "BPM", bpm, |settings| {
                &mut settings.analyze_import_bpm
            }),
            ("analyze-import-key", "Key", key, |settings| {
                &mut settings.analyze_import_key
            }),
        ];
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().text_sm().child("Analyze after import"))
            .children(toggles.map(|(id, label, enabled, field)| {
                header_button(id, label)
                    .h_6()
                    .text_xs()
                    .when(enabled, |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        *field(&mut deck.preferences.settings) = !enabled;
                        deck.save_preferences();
                        cx.notify();
                    }))
            }))
    }

    fn preference_playback_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.preferences.settings;
        let auto_cue = settings.auto_cue;
        type SettingToggle = fn(&mut Settings) -> &mut bool;
        let toggles: [(&str, &str, bool, SettingToggle); 3] = [
            (
                "quantize-default",
                "Quantize new tracks",
                settings.quantize_on_load,
                |settings| &mut settings.quantize_on_load,
            ),
            (
                "quantize-exit",
                "Quantize loop exit",
                settings.quantized_loop_exit,
                |settings| &mut settings.quantized_loop_exit,
            ),
            (
                "quantize-hot-cue",
                "Snap new hot cues",
                settings.hot_cue_snap,
                |settings| &mut settings.hot_cue_snap,
            ),
        ];
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(
                header_button(
                    "desktop-auto-cue",
                    format!("Auto Cue · {}", auto_cue.label()),
                )
                .h_6()
                .text_xs()
                .on_click(cx.listener(move |deck, _, _, cx| {
                    deck.preferences.settings.auto_cue = auto_cue.next();
                    deck.save_preferences();
                    cx.notify();
                })),
            )
            .children(toggles.map(|(id, label, enabled, field)| {
                header_button(id, label)
                    .h_6()
                    .text_xs()
                    .when(enabled, |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        *field(&mut deck.preferences.settings) = !enabled;
                        deck.save_preferences();
                        cx.notify();
                    }))
            }))
    }
}

pub(super) fn read<T: Default + DeserializeOwned>(catalog: &Path, name: &str) -> io::Result<T> {
    match fs::read(catalog.with_added_extension(name)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

pub(super) fn write<T: Serialize>(catalog: &Path, name: &str, value: &T) -> io::Result<()> {
    if !catalog.try_exists()? {
        return Ok(());
    }
    write_json(&catalog.with_added_extension(name), value, false)
}

pub(super) fn write_json(
    path: &Path,
    value: &impl Serialize,
    create_parent: bool,
) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if create_parent {
        fs::create_dir_all(parent)?;
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file_mut(), value).map_err(io::Error::other)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Keystroke;

    #[test]
    fn shortcuts_reject_conflicts_across_decks_and_keep_the_previous_binding() {
        let mut settings = Settings::default();
        let key = |label| Key::from(&Keystroke::parse(label).unwrap());
        let play_a = Command {
            deck: Some(Side::A),
            action: Action::Play,
        };
        let play_b = Command {
            deck: Some(Side::B),
            action: Action::Play,
        };
        let os = OperatingSystem::Mac;
        settings.assign(play_a, Some(key("cmd-j")), os).unwrap();
        assert!(settings.assign(play_b, Some(key("cmd-j")), os).is_err());
        assert!(settings.assign(play_b, Some(key("enter")), os).is_err());
        assert_eq!(settings.lookup(&key("cmd-j")), Some(play_a));
        assert_eq!(settings.lookup(&key("space")).unwrap().deck, None);
        settings.assign(play_a, None, os).unwrap();
        assert_eq!(settings.lookup(&key("cmd-j")), None);
    }
}
