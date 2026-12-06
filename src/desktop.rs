mod artwork;
mod audio;
mod audio_settings;
mod beatgrid;
mod browser;
mod cue_banks;
mod library;
mod loops;
mod metadata;
#[cfg(any(target_os = "macos", test))]
mod midi;
mod performance;
mod preferences;
mod preparation;
mod recording;
mod smart_rules;
mod style;
mod text_field;
mod toolbar_menu;
mod track_analysis;
mod track_update;
mod wave_colors;
mod wave_pointer;
mod waveform;

use std::{
    cell::Cell,
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::ExitCode,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{
    App, Application, Bounds, Context, Entity, FocusHandle, FontWeight, KeyBinding, KeyDownEvent,
    KeyUpEvent, MouseButton, Pixels, ScrollStrategy, TitlebarOptions, UniformListScrollHandle,
    Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, actions, canvas, div, fill,
    point, prelude::*, px, relative, rgb, rgba, size, uniform_list,
};

use crate::{
    CatalogTrack, CueBankPoint, MusicalKey, SmartPlaylistRules, TrackColor, TrackPreparation,
    catalog_playlists, catalog_track_preparation,
    fixture::{FIXTURE_TRACKS, FixtureTrack},
};
use audio::{AudioOutput, PreviewAudio, Transport, WaveMotion};
use browser::{Browser, SelectGesture, SortColumn, TableColumns, TableDensity, parse_bpm_bound};
use library::{BrowseRows, Library, PlaylistTree};
use performance::{Performance, Side};
use preparation::{Editor, paint_preparation};
use smart_rules::SmartRuleEditor;
use text_field::TextField;
use toolbar_menu::{OpenMenu, ToolbarMenu};
use track_update::PendingLoad;
use wave_colors::{WaveColors, WaveView, paint_playhead};
use wave_pointer::{WaveDeck, WavePointer, bind_wave_pointer};
use waveform::{WaveRange, Waveform};

use style::{
    ACCENT, FOREGROUND, HOVER, Icon, Icons, LINE, MUTED, SELECTED, SURFACE, WARNING, WELL, glass,
    header_button, icon, icon_button, icon_label, play_button,
};

actions!(
    preview,
    [
        TogglePlayback,
        LoadTrack,
        FocusSearch,
        FocusTracks,
        AuditionTrack,
        ToggleMixerPanel,
        ToggleWaveformPanel,
        ApplyTempo,
        ApplyCueDetails,
        CreateCueBank,
        CreatePlaylist,
        PreviousTrack,
        NextTrack,
        ExtendPreviousTrack,
        ExtendNextTrack,
        OpenPreferences,
        Quit
    ]
);

/// Open the Wavebox preparation deck with the default catalog.
pub fn run_preview_deck() -> ExitCode {
    run_catalog_deck(library::default_catalog_path())
}

/// Open the preparation deck with a specific catalog.
pub fn run_catalog_deck(catalog: PathBuf) -> ExitCode {
    let result = Rc::new(Cell::new(ExitCode::SUCCESS));
    let exit = result.clone();
    let app = Application::new().with_assets(Icons);
    app.run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new(
                "space",
                TogglePlayback,
                Some("PreviewDeck && !PerformanceWorkspace && !PreferencesWorkspace && !TextEntry"),
            ),
            KeyBinding::new("enter", LoadTrack, Some("TrackTable || SetQueue")),
            KeyBinding::new("up", PreviousTrack, Some("TrackTable || SetQueue")),
            KeyBinding::new("down", NextTrack, Some("TrackTable || SetQueue")),
            KeyBinding::new("shift-up", ExtendPreviousTrack, Some("TrackTable")),
            KeyBinding::new("shift-down", ExtendNextTrack, Some("TrackTable")),
            KeyBinding::new("cmd-f", FocusSearch, Some("PreviewDeck")),
            KeyBinding::new(
                "cmd-l",
                FocusTracks,
                Some("PreviewDeck && !PreferencesWorkspace"),
            ),
            KeyBinding::new("cmd-enter", AuditionTrack, Some("TrackTable")),
            KeyBinding::new("cmd-shift-m", ToggleMixerPanel, Some("BoothWorkspace")),
            KeyBinding::new("cmd-shift-w", ToggleWaveformPanel, Some("BoothWorkspace")),
            KeyBinding::new("cmd-,", OpenPreferences, Some("PreviewDeck")),
            KeyBinding::new("escape", FocusTracks, Some("TrackSearch")),
            KeyBinding::new("down", FocusTracks, Some("TrackSearch")),
            KeyBinding::new("enter", FocusTracks, Some("TrackSearch")),
            KeyBinding::new("escape", FocusTracks, Some("TrackFilter")),
            KeyBinding::new("enter", FocusTracks, Some("TrackFilter")),
            KeyBinding::new("enter", ApplyTempo, Some("GridTempo")),
            KeyBinding::new("enter", ApplyCueDetails, Some("CueLabel")),
            KeyBinding::new("enter", CreateCueBank, Some("CueBankName")),
            KeyBinding::new("enter", CreatePlaylist, Some("PlaylistName")),
            KeyBinding::new("escape", FocusTracks, Some("GridTempo")),
            KeyBinding::new("escape", FocusTracks, Some("CueLabel")),
            KeyBinding::new("escape", FocusTracks, Some("CueBankName")),
            KeyBinding::new("cmd-q", Quit, None),
        ]);
        text_field::bind(cx);
        let bounds = Bounds::centered(None, size(px(1120.0), px(720.0)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.0), px(560.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Wavebox".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: cfg!(target_os = "macos")
                        .then(|| point(px(16.0), px(20.0))),
                }),
                window_background: if cfg!(target_os = "macos") {
                    WindowBackgroundAppearance::Blurred
                } else {
                    WindowBackgroundAppearance::Opaque
                },
                ..Default::default()
            },
            |window, cx| {
                let deck = cx.new(|cx| {
                    let deck = PreviewDeck::new(catalog, cx);
                    cx.observe_window_bounds(window, |deck, _, cx| {
                        if deck.toolbar_menu.take().is_some() {
                            cx.notify();
                        }
                    })
                    .detach();
                    cx.observe_window_activation(window, |deck, window, cx| {
                        let active = window.is_window_active();
                        #[cfg(target_os = "macos")]
                        deck.midi.set_window_active(active);
                        if !active {
                            deck.finish_performance_resize();
                            deck.release_preferences_keys(cx);
                            let waveform = deck.finish_wave();
                            if deck.performance.cancel_interaction()
                                | deck.release_held_fx()
                                | waveform
                                | deck.toolbar_menu.take().is_some()
                            {
                                cx.notify();
                            }
                        }
                    })
                    .detach();
                    cx.on_blur(&deck.table_focus, window, |deck, _, cx| {
                        if deck.performance.release_all_slices() {
                            cx.notify();
                        }
                    })
                    .detach();
                    deck
                });
                #[cfg(target_os = "macos")]
                deck.update(cx, |deck, _| {
                    deck.midi.set_window_active(window.is_window_active());
                });
                window.focus(&deck.read(cx).table_focus);
                let deck_for_close = deck.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    deck_for_close
                        .update(cx, |deck, cx| deck.close_recording(cx))
                        .unwrap_or(true)
                });
                deck
            },
        );
        let window = match window {
            Ok(window) => window,
            Err(error) => {
                eprintln!("Opening Wavebox failed: {error}");
                exit.set(ExitCode::FAILURE);
                cx.quit();
                return;
            }
        };
        cx.on_action(move |_: &Quit, cx| {
            if window
                .update(cx, |deck, _, cx| deck.close_recording(cx))
                .unwrap_or(true)
            {
                cx.quit();
            }
        });
        cx.on_window_closed(|cx| cx.quit()).detach();
        cx.activate(true);
    });
    result.get()
}

#[derive(Clone)]
struct TrackRow {
    id: TrackId,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    genre: Option<String>,
    comment: Option<String>,
    rating: Option<i32>,
    color: Option<TrackColor>,
    my_tags: Vec<String>,
    artwork: Option<artwork::CoverSlot>,
    bpm: Option<f64>,
    source_bpm: Option<f64>,
    key: Option<MusicalKey>,
    date_added: Option<String>,
    media: Media,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TrackId {
    Fixture(i64),
    Catalog(i64),
    Sample(u64),
}

struct LocalTrackLoad {
    audio: PreviewAudio,
    preparation: crate::catalog::Result<Option<TrackPreparation>>,
}

fn decode_local_track(
    catalog: &Path,
    id: TrackId,
    path: &Path,
) -> crate::catalog::Result<LocalTrackLoad> {
    let audio = PreviewAudio::from_file(path)?;
    // Decode and preparation errors are handled separately. A pending performance
    // load may already have newer preparation data.
    let preparation = match id {
        TrackId::Catalog(id) => catalog_track_preparation(catalog, id).map(Some),
        TrackId::Fixture(_) | TrackId::Sample(_) => Ok(None),
    };
    Ok(LocalTrackLoad { audio, preparation })
}

#[derive(Clone)]
enum Media {
    Fixture(u16),
    Local(PathBuf),
    Sample,
    Unavailable {
        reason: &'static str,
        location: String,
    },
}

impl From<CatalogTrack> for TrackRow {
    fn from(track: CatalogTrack) -> Self {
        let title = track.display_title().to_owned();
        let color = track.color();
        let my_tags = track.my_tags().to_vec();
        let path = track.local_path.map(PathBuf::from);
        let media = match path {
            Some(path) if path.is_file() => Media::Local(path),
            Some(path) => Media::Unavailable {
                reason: "Missing file",
                location: path.display().to_string(),
            },
            None => Media::Unavailable {
                reason: "Unavailable location",
                location: track.location,
            },
        };
        Self {
            id: TrackId::Catalog(track.id),
            title,
            artist: track.artist,
            album: track.album,
            genre: track.genre,
            comment: track.comment,
            rating: track.rating,
            color,
            my_tags,
            artwork: None,
            bpm: track.bpm,
            source_bpm: track.source_bpm,
            key: track.key_code.and_then(MusicalKey::from_code),
            date_added: track.date_added,
            media,
        }
    }
}

impl TrackRow {
    fn fixture(track: FixtureTrack) -> Self {
        Self {
            id: TrackId::Fixture(track.id),
            title: track.title.into(),
            artist: None,
            album: None,
            genre: None,
            comment: None,
            rating: None,
            color: None,
            my_tags: Vec::new(),
            artwork: None,
            bpm: Some(120.0),
            source_bpm: Some(120.0),
            key: None,
            date_added: None,
            media: Media::Fixture(track.tone_hz),
        }
    }
}

#[derive(Clone, Copy)]
enum PreviewStart {
    CueBank(CueBankPoint, u64),
    Inline(f32, u64),
}

struct LoadedTrack {
    track: TrackRow,
    audio: PreviewAudio,
    preparation: Option<Arc<TrackPreparation>>,
}

struct FilterFields {
    min_bpm: Entity<TextField>,
    max_bpm: Entity<TextField>,
    key: Entity<TextField>,
    genre: Entity<TextField>,
    min_rating: Entity<TextField>,
    comment: Entity<TextField>,
    my_tag: Entity<TextField>,
    color: Entity<TextField>,
}

impl FilterFields {
    fn new(cx: &mut Context<PreviewDeck>) -> Self {
        Self {
            min_bpm: cx.new(|cx| TextField::new("filter-min-bpm", "TrackFilter", "Min", cx)),
            max_bpm: cx.new(|cx| TextField::new("filter-max-bpm", "TrackFilter", "Max", cx)),
            key: cx.new(|cx| TextField::new("filter-mix-key", "TrackFilter", "8A", cx)),
            genre: cx.new(|cx| TextField::new("filter-genre", "TrackFilter", "Genre", cx)),
            min_rating: cx.new(|cx| TextField::new("filter-min-rating", "TrackFilter", "1–5", cx)),
            comment: cx
                .new(|cx| TextField::new("filter-comment", "TrackFilter", "Contains text", cx)),
            my_tag: cx.new(|cx| TextField::new("filter-my-tag", "TrackFilter", "Tag name", cx)),
            color: cx
                .new(|cx| TextField::new("filter-track-color", "TrackFilter", "e.g. Blue", cx)),
        }
    }

    fn fields(&self) -> [&Entity<TextField>; 8] {
        [
            &self.min_bpm,
            &self.max_bpm,
            &self.key,
            &self.genre,
            &self.min_rating,
            &self.comment,
            &self.my_tag,
            &self.color,
        ]
    }

    fn filled(&self, cx: &App) -> bool {
        self.fields()
            .iter()
            .any(|field| !field.read(cx).text.trim().is_empty())
    }

    fn set(&self, rules: &SmartPlaylistRules, cx: &mut Context<PreviewDeck>) {
        for (field, value) in self.fields().into_iter().zip([
            rules.min_bpm.map(|bpm| bpm.to_string()),
            rules.max_bpm.map(|bpm| bpm.to_string()),
            rules
                .key_code
                .and_then(MusicalKey::from_code)
                .map(|key| key.to_string()),
            rules.genre.clone(),
            rules.min_rating.map(|rating| rating.to_string()),
            rules.comment.clone(),
            rules.my_tag.clone(),
            rules.color.map(|color| color.name().to_owned()),
        ]) {
            field.update(cx, |input, cx| {
                input.set_text(value.unwrap_or_default(), cx)
            });
        }
    }

    fn values(&self, cx: &App) -> SmartPlaylistRules {
        let text = |field: &Entity<TextField>| {
            let text = field.read(cx).text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        };
        SmartPlaylistRules {
            min_bpm: parse_bpm_bound(&self.min_bpm.read(cx).text),
            max_bpm: parse_bpm_bound(&self.max_bpm.read(cx).text),
            key_code: MusicalKey::parse_camelot(&self.key.read(cx).text).map(MusicalKey::code),
            genre: text(&self.genre),
            min_rating: self
                .min_rating
                .read(cx)
                .text
                .trim()
                .parse()
                .ok()
                .filter(|rating| (1..=5).contains(rating)),
            comment: text(&self.comment),
            my_tag: text(&self.my_tag),
            color: TrackColor::from_name(&self.color.read(cx).text),
            ..Default::default()
        }
    }

    fn rules(
        &self,
        query: &str,
        mix_reference: Option<MusicalKey>,
        cx: &App,
    ) -> Result<SmartPlaylistRules, &'static str> {
        let mut rules = self.values(cx);
        if (!self.min_bpm.read(cx).text.trim().is_empty() && rules.min_bpm.is_none())
            || (!self.max_bpm.read(cx).text.trim().is_empty() && rules.max_bpm.is_none())
        {
            return Err("Enter a positive BPM");
        }
        if rules
            .min_bpm
            .zip(rules.max_bpm)
            .is_some_and(|(min, max)| min > max)
        {
            return Err("Minimum BPM exceeds maximum");
        }
        if !self.key.read(cx).text.trim().is_empty() && rules.key_code.is_none() {
            return Err("Enter a Camelot key such as 8A");
        }
        if !self.min_rating.read(cx).text.trim().is_empty() && rules.min_rating.is_none() {
            return Err("Enter a minimum rating between 1 and 5");
        }
        if !self.color.read(cx).text.trim().is_empty() && rules.color.is_none() {
            return Err("Enter a palette color such as Blue");
        }
        rules.query = query.trim().to_owned();
        rules.key_code = rules.key_code.or(mix_reference.map(MusicalKey::code));
        Ok(rules)
    }

    fn render(&self) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child("BPM")
            .child(div().w(px(70.0)).child(self.min_bpm.clone()))
            .child("–")
            .child(div().w(px(70.0)).child(self.max_bpm.clone()))
            .child("Mix key")
            .child(div().w(px(53.0)).child(self.key.clone()))
    }

    fn render_metadata(&self) -> gpui::Div {
        div()
            .flex()
            .h_9()
            .items_center()
            .gap_2()
            .px_3()
            .child("Genre")
            .child(div().w_24().child(self.genre.clone()))
            .child("Min stars")
            .child(div().w_12().child(self.min_rating.clone()))
            .child("Comments")
            .child(div().w_32().min_w_0().child(self.comment.clone()))
            .child("My Tag")
            .child(div().w_24().min_w_0().child(self.my_tag.clone()))
            .child("Color")
            .child(div().w_20().min_w_0().child(self.color.clone()))
    }
}

struct TrackFilters {
    open: bool,
    fields: FilterFields,
    editor: Option<SmartRuleEditor>,
}

impl TrackFilters {
    fn new(cx: &mut Context<PreviewDeck>) -> Self {
        let fields = FilterFields::new(cx);
        for field in fields.fields() {
            cx.observe(field, |deck, _, cx| deck.update_track_filters(cx))
                .detach();
        }
        Self {
            open: false,
            fields,
            editor: None,
        }
    }

    fn visible_fields(&self) -> impl Iterator<Item = &Entity<TextField>> {
        self.editor.iter().flat_map(SmartRuleEditor::fields).chain(
            self.fields
                .fields()
                .into_iter()
                .filter(|_| self.editor.is_none()),
        )
    }

    fn focused(&self, window: &Window, cx: &App) -> bool {
        self.visible_fields()
            .any(|field| field.read(cx).focus.is_focused(window))
    }

    fn composing(&self, cx: &App) -> bool {
        self.visible_fields()
            .any(|field| field.read(cx).composing())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrackPane {
    Main,
    Split,
}

impl TableDensity {
    fn pane(self) -> TrackPane {
        if self == Self::Split {
            TrackPane::Split
        } else {
            TrackPane::Main
        }
    }

    fn number_width(self) -> Pixels {
        px(match self {
            Self::Full => TRACK_NUMBER_WIDTH,
            Self::Split => 24.0,
            Self::Compact | Self::Title => 23.0,
        })
    }
}

struct PreviewDeck {
    library: Library,
    toolbar_menu: Option<OpenMenu>,
    cue_banks: cue_banks::CueBanks,
    playlist: String,
    browser: Browser,
    columns: TableColumns,
    harmonic_enabled: bool,
    filters: TrackFilters,
    metadata: metadata::MetadataEditor,
    loaded: Option<LoadedTrack>,
    load: Option<PendingLoad>,
    transport: Transport,
    wave_pointer: Option<WavePointer>,
    preview_wave: WaveRange,
    wave_colors: WaveColors,
    output: AudioOutput,
    audio_settings: audio_settings::AudioSettings,
    performance: Performance,
    played: BTreeSet<TrackId>,
    resizing_performance: bool,
    preferences: preferences::Preferences,
    #[cfg(target_os = "macos")]
    midi: midi::Midi,
    recording: recording::Recording,
    table_focus: FocusHandle,
    search: Entity<TextField>,
    editor: Editor,
    scroll: UniformListScrollHandle,
    error: Option<String>,
}

const TRACK_NUMBER_WIDTH: f32 = 36.0;
const LIBRARY_WIDTH: f32 = 184.0;
const TRACK_INFO_WIDTH: f32 = 218.0;
const SECONDARY_PANE_MIN_WIDTH: f32 = 258.0;
const SECONDARY_PANE_MAX_WIDTH: f32 = 470.0;

impl PreviewDeck {
    fn new(catalog: PathBuf, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| TextField::new("track-search", "TrackSearch", "Search tracks", cx));
        cx.observe(&search, |deck, search, cx| {
            let text = &search.read(cx).text;
            if !deck.browser.filter(text) {
                return;
            }
            if let Some(row) = deck.browser.selected_visible() {
                deck.scroll.scroll_to_item(row, ScrollStrategy::Top);
            }
            cx.notify();
        })
        .detach();

        let mut browser = Browser::default();
        browser.replace(FIXTURE_TRACKS.map(TrackRow::fixture).into());
        let performance = Performance::default();
        let (audio_settings, output) = audio_settings::AudioSettings::load(&catalog);
        let output = output.with_headphone_controls(performance.headphone_controls());
        let columns = TableColumns::load(&catalog).unwrap_or_else(|error| {
            let mut columns = TableColumns::default();
            columns.error = Some(format!("Could not read columns: {error}"));
            columns
        });
        let preferences = preferences::Preferences::new(&catalog, cx);
        let mut deck = Self {
            #[cfg(target_os = "macos")]
            midi: midi::Midi::new(&catalog),
            library: Library::new(catalog, cx),
            toolbar_menu: None,
            cue_banks: cue_banks::CueBanks::new(cx),
            playlist: "Fixture tracks".into(),
            browser,
            columns,
            harmonic_enabled: false,
            filters: TrackFilters::new(cx),
            metadata: metadata::MetadataEditor::new(cx),
            loaded: None,
            load: None,
            transport: Transport::default(),
            wave_pointer: None,
            preview_wave: WaveRange::default(),
            wave_colors: WaveColors::default(),
            output,
            audio_settings,
            performance,
            played: BTreeSet::new(),
            resizing_performance: false,
            preferences,
            recording: recording::Recording::default(),
            table_focus: cx.focus_handle(),
            search,
            editor: Editor::new(cx),
            scroll: UniformListScrollHandle::new(),
            error: None,
        };
        if deck.library.path.exists() {
            deck.restore_library_pins();
            deck.restore_performance_pad_orders();
            deck.restore_pad_fx();
            deck.restore_fx_units(cx);
            deck.restore_crossfader_settings();
            deck.restore_performance_workspace();
            match crate::catalog::catalog_native_folders(&deck.library.path) {
                Ok(folders) => deck.library.organizer.folders = folders,
                Err(error) => {
                    deck.library.message = Some(format!("Could not read Wavebox folders: {error}"))
                }
            }
            match catalog_playlists(&deck.library.path) {
                Ok(playlists) => {
                    deck.library.playlists = playlists;
                    if let Some(playlist) = deck.library.playlists.first() {
                        deck.open_playlist(playlist.id, cx);
                    } else {
                        deck.open_all_tracks(cx);
                    }
                }
                Err(error) => {
                    deck.library.message = Some(format!("Could not open catalog: {error}"))
                }
            }
        }
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                if view
                    .update(cx, |deck, cx| {
                        #[cfg(target_os = "macos")]
                        deck.tick_midi(cx);
                        let changed = deck.tick_audio(cx);
                        if deck.tick_recording(cx) || changed {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        deck
    }

    fn tick_audio(&mut self, cx: &mut Context<Self>) -> bool {
        let master_peak = self.output.take_master_peak();
        let Some(error) = self.output.take_error() else {
            return if self.performance.active {
                let changed = self.tick_automix(cx)
                    | self.tick_performance(master_peak)
                    | self.tick_library_audition();
                let before = self.played.len();
                self.played.extend(
                    self.performance
                        .session_plays(self.output.route().is_external()),
                );
                changed || self.played.len() != before
            } else {
                self.loaded
                    .as_ref()
                    .is_some_and(|loaded| self.transport.tick(loaded.audio.frames))
            };
        };
        self.wave_pointer = None;
        if self.performance.active {
            self.stop_library_audition();
            self.stop_recording();
            self.performance.output_failed(&error);
        } else if self.loaded.is_some() {
            self.transport.park();
            self.error = Some(format!("Audio output unavailable: {error}"));
        }
        true
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.performance.active {
            self.toggle_performance(self.performance.target, cx);
            return;
        }
        self.finish_wave_for(WaveDeck::Preview);
        if let Some(LoadedTrack { audio, .. }) = &self.loaded {
            self.error = self
                .transport
                .toggle(audio, &mut self.output)
                .err()
                .map(|error| format!("Playback failed: {error}"));
            cx.notify();
        }
    }

    fn seek(&mut self, fraction: f32, cx: &mut Context<Self>) {
        self.finish_wave_for(WaveDeck::Preview);
        if let Some(LoadedTrack { audio, .. }) = &self.loaded {
            self.error = self
                .transport
                .seek(fraction, audio, &mut self.output)
                .err()
                .map(|error| format!("Seek failed: {error}"));
            cx.notify();
        }
    }

    fn replace_tracks(&mut self, playlist: String, tracks: BrowseRows, cx: &mut Context<Self>) {
        let BrowseRows { rows, rules } = tracks;
        self.metadata.close();
        self.use_split_track_inspector(false);
        self.playlist = playlist;
        self.filters.editor = None;
        if let Some(related) = self.library.related_tracks() {
            self.browser.replace_related(
                rows,
                related.reference_id(),
                related.rules(),
                related.saved_filter(),
                related.scope_filter(),
                related.ranking(),
            );
        } else if let Some(rules) = rules {
            self.harmonic_enabled = false;
            self.search
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            self.filters.fields.set(&SmartPlaylistRules::default(), cx);
            self.filters.open = true;
            self.browser.replace_smart(rows, rules);
        } else {
            self.browser.replace(rows);
        }
        self.refresh_collection_categories();
        if let Some(id) = self.library.take_related_selection()
            && let Some(row) = self
                .browser
                .matches
                .iter()
                .copied()
                .find(|&row| self.browser.tracks[row].id == id)
        {
            self.browser.select_positions(&[row]);
        }
        if let Some(row) = self.browser.selected_visible() {
            self.scroll.scroll_to_item(row, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn track_pane(&self, pane: TrackPane) -> (&Browser, &FocusHandle, &UniformListScrollHandle) {
        match pane {
            TrackPane::Main => (&self.browser, &self.table_focus, &self.scroll),
            TrackPane::Split => {
                let split = &self.library.split;
                (&split.browser, &split.focus, &split.scroll)
            }
        }
    }

    fn pane_browser_mut(&mut self, pane: TrackPane) -> &mut Browser {
        match pane {
            TrackPane::Main => &mut self.browser,
            TrackPane::Split => &mut self.library.split.browser,
        }
    }

    fn move_selection(
        &mut self,
        pane: TrackPane,
        direction: isize,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        self.use_split_track_inspector(pane == TrackPane::Split);
        let browser = self.pane_browser_mut(pane);
        let row = if extend {
            browser.extend_selection(direction)
        } else {
            browser.move_selection(direction)
        };
        if let Some(row) = row {
            self.track_pane(pane).2.scroll_to_item(
                row,
                if direction < 0 {
                    ScrollStrategy::Top
                } else {
                    ScrollStrategy::Bottom
                },
            );
        }
        cx.notify();
    }

    fn load_track_from(&mut self, pane: TrackPane, cx: &mut Context<Self>) {
        match pane {
            TrackPane::Main => self.load_selected(cx),
            TrackPane::Split => self.load_split_track(cx),
        }
    }

    fn selected_track(&self) -> Option<TrackRow> {
        self.browser
            .selected
            .and_then(|row| self.browser.tracks.get(row))
            .cloned()
    }

    fn load_selected(&mut self, cx: &mut Context<Self>) {
        if self.performance.active {
            self.load_performance(self.performance.target, cx);
            return;
        }
        let Some(track) = self.selected_track() else {
            return;
        };
        self.load_preview_track(track, cx);
    }

    fn load_preview_track(&mut self, track: TrackRow, cx: &mut Context<Self>) {
        self.load_preview_track_at(track, None, cx);
    }

    fn load_preview_track_at(
        &mut self,
        track: TrackRow,
        point: Option<CueBankPoint>,
        cx: &mut Context<Self>,
    ) {
        let start =
            point.map(|point| PreviewStart::CueBank(point, self.cue_banks.playback_generation));
        self.load_preview(track, start, cx);
    }

    fn load_inline_preview(&mut self, track: TrackRow, fraction: f32, cx: &mut Context<Self>) {
        let start = PreviewStart::Inline(fraction, self.cue_banks.playback_generation);
        self.load_preview(track, Some(start), cx);
    }

    fn load_preview(
        &mut self,
        track: TrackRow,
        start: Option<PreviewStart>,
        cx: &mut Context<Self>,
    ) {
        if self.editor.saving {
            return;
        }
        self.load = None;
        match &track.media {
            Media::Fixture(tone) => {
                let audio = PreviewAudio::fixture(*tone);
                self.accept_loaded(
                    LoadedTrack {
                        track,
                        audio,
                        preparation: None,
                    },
                    cx,
                );
                if let Some(PreviewStart::Inline(fraction, _)) = start {
                    self.launch_inline_preview(fraction, cx);
                }
            }
            Media::Sample => self.error = Some("Load samples from the sampler".into()),
            Media::Unavailable { reason, location } => {
                self.error = Some(if location.is_empty() {
                    (*reason).to_owned()
                } else {
                    format!("{reason} · {location}")
                });
            }
            Media::Local(path) => {
                let path = path.clone();
                let catalog = self.library.path.clone();
                let id = track.id;
                self.error = None;
                let task = cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { decode_local_track(&catalog, id, &path) })
                        .await;
                    let _ = view.update(cx, |deck, cx| {
                        let Some(pending) = deck.load.take_if(|pending| pending.id == id) else {
                            return;
                        };
                        let generation = match start {
                            Some(
                                PreviewStart::CueBank(_, generation)
                                | PreviewStart::Inline(_, generation),
                            ) => Some(generation),
                            None => None,
                        };
                        if generation.is_some_and(|generation| {
                            deck.performance.active
                                || deck.cue_banks.playback_generation != generation
                        }) {
                            cx.notify();
                            return;
                        }
                        if matches!(start, Some(PreviewStart::CueBank(..)))
                            && deck.transport.is_playing()
                        {
                            deck.error = Some("Pause the deck before loading another track".into());
                            cx.notify();
                            return;
                        }
                        match pending.finish(track, result) {
                            Ok(loaded) => {
                                deck.accept_loaded(loaded, cx);
                                match start {
                                    Some(PreviewStart::CueBank(point, _)) => {
                                        deck.launch_preview_bank_point(point)
                                    }
                                    Some(PreviewStart::Inline(fraction, _)) => {
                                        deck.launch_inline_preview(fraction, cx)
                                    }
                                    None => {}
                                }
                            }
                            Err(error) => deck.error = Some(error),
                        }
                        cx.notify();
                    });
                });
                self.load = Some(PendingLoad::new(task, id));
            }
        }
        cx.notify();
    }

    fn launch_inline_preview(&mut self, fraction: f32, cx: &mut Context<Self>) {
        self.finish_wave_for(WaveDeck::Preview);
        if let Some(loaded) = &self.loaded {
            let frames = loaded.audio.frames;
            let frame = audio::frame_at(fraction, frames).min(frames.saturating_sub(1));
            self.error = self
                .transport
                .launch(frame, &loaded.audio, &mut self.output)
                .err()
                .map(|error| format!("Preview failed: {error}"));
            cx.notify();
        }
    }

    fn accept_loaded(&mut self, mut loaded: LoadedTrack, cx: &mut Context<Self>) {
        loaded.track.artwork = self.request_track_artwork(loaded.track.id, cx);
        self.clear_wave(WaveDeck::Preview);
        self.preview_wave = WaveRange::default();
        self.wave_colors.reset_track();
        self.transport.reset();
        self.transport.park_at_cue(
            self.preferences
                .auto_cue()
                .frame(&loaded.audio, loaded.preparation.as_deref()),
        );
        loaded.install_preparation(&mut self.transport);
        self.loaded = Some(loaded);
        self.error = None;
        self.reset_editor(None, cx);
        self.prepare_wave_colors(cx);
    }

    fn waveform(
        &self,
        loaded: &LoadedTrack,
        range: WaveRange,
        played: f64,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.weak_entity();
        let waveform = loaded.audio.waveform.clone();
        let duration_us = loaded.audio.duration_at(loaded.audio.frames).as_micros();
        let preparation = loaded.preparation.clone();
        let appearance = self
            .wave_colors
            .appearance(self.performance.wave_color_mode());
        div()
            .flex_1()
            .min_h(px(98.0))
            .w_full()
            .bg(rgb(WELL))
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(LINE))
            .cursor_grab()
            .when(self.waveform_grabbed(WaveDeck::Preview), |surface| {
                surface.cursor_grabbing()
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        paint_waveform(bounds, &waveform, range, &appearance, window);
                        if let Some(preparation) = preparation.as_deref() {
                            paint_preparation(bounds, preparation, duration_us, range, window);
                        }
                        paint_playhead(window, bounds.into(), range.screen_fraction(played));
                        bind_wave_pointer(
                            window,
                            entity,
                            bounds,
                            WaveDeck::Preview,
                            range,
                            WaveMotion::Scrub,
                        );
                    },
                )
                .size_full(),
            )
    }

    fn render_deck(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let loaded = self.loaded.as_ref();
        let title = loaded.map_or("Preview", |loaded| &loaded.track.title);
        let key = loaded
            .and_then(|loaded| loaded.track.key)
            .map(|key| key.to_string());
        let details = loaded
            .into_iter()
            .flat_map(|loaded| {
                [
                    loaded.track.artist.as_deref(),
                    loaded.track.album.as_deref(),
                ]
            })
            .flatten()
            .chain(key.as_deref())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .when_some(
                loaded.and_then(|loaded| loaded.track.artwork()),
                |header, cover| header.child(artwork::artwork_thumbnail(cover, 30.0)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title.to_owned()),
                    )
                    .when(!details.is_empty(), |column| {
                        column.child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(details),
                        )
                    }),
            );
        let deck = div()
            .flex_none()
            .h(px(206.0))
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .gap_1();
        let Some(loaded) = loaded else {
            let message = self.error.as_deref().unwrap_or(if self.load.is_some() {
                "Loading track…"
            } else {
                "Double-click a track to preview it."
            });
            return deck.h(px(92.0)).child(header.h_7()).child(
                div()
                    .text_color(rgb(if self.error.is_some() { WARNING } else { MUTED }))
                    .text_sm()
                    .truncate()
                    .child(message.to_owned()),
            );
        };
        let audio = &loaded.audio;
        let frame = self.transport.frame();
        let playing = self.transport.is_playing();
        let played = frame as f64 / audio.frames as f64;
        let range = self.preview_wave.follow(played);
        let duration = audio.duration_at(audio.frames).as_secs_f64();
        let header = header
            .child(
                div()
                    .flex_none()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!(
                        "{} / {}",
                        clock(audio.duration_at(frame), true),
                        clock(audio.duration_at(audio.frames), false)
                    )),
            )
            .child(
                play_button("play-pause", playing)
                    .on_click(cx.listener(|deck, _, _, cx| deck.toggle(cx))),
            )
            .child(
                icon_button("to-start", Icon::Start, "Go to start")
                    .on_click(cx.listener(|deck, _, _, cx| deck.seek(0.0, cx))),
            )
            .when(self.transport.loop_frames().is_some(), |bar| {
                bar.child(
                    icon_button("stop-preview-loop", Icon::ExitLoop, "Exit loop")
                        .text_color(rgb(ACCENT))
                        .on_click(cx.listener(|deck, _, _, cx| deck.leave_loop(cx))),
                )
            })
            .child(self.wave_color_controls(cx))
            .child(
                icon_button("toggle-preparation", Icon::Sliders, "Preparation tools")
                    .when(self.editor.open, |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.editor.open = !deck.editor.open;
                        if !deck.editor.open {
                            deck.set_grid_metronome(WaveDeck::Preview, 0);
                        }
                        cx.notify();
                    })),
            );

        deck.child(header)
            .child(self.waveform(loaded, range, played, cx))
            .child(
                div()
                    .relative()
                    .h_4()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .children((0..=4).filter_map(|i| {
                        let x = f64::from(i) / 4.0;
                        let position = range.start + x * range.span;
                        if !(-1e-9..=1.0 + 1e-9).contains(&position) {
                            return None;
                        }
                        let time = Duration::from_secs_f64(position.clamp(0.0, 1.0) * duration);
                        let label = clock(time, range.span * duration < 8.0);
                        Some(div().absolute().top_0().child(label).map(|label| {
                            match i {
                                0 => label.left_0(),
                                4 => label.right_0(),
                                _ => label
                                    .left(relative(x as f32))
                                    .w(px(88.0))
                                    .ml(px(-44.0))
                                    .text_center(),
                            }
                        }))
                    })),
            )
            .child(self.full_track_waveform(
                WaveDeck::Preview,
                Some(loaded),
                &self.transport,
                &self.wave_colors,
                cx,
            ))
            .when_some(
                self.error
                    .as_deref()
                    .or(self.load.is_some().then_some("Loading track…")),
                |panel, message| {
                    panel.child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(WARNING))
                            .child(message.to_owned()),
                    )
                },
            )
    }

    fn key_reference(&self) -> Option<MusicalKey> {
        if self.performance.active {
            self.performance.harmonic_reference()
        } else {
            self.loaded.as_ref().and_then(|loaded| loaded.track.key)
        }
    }

    fn update_track_filters(&mut self, cx: &mut Context<Self>) {
        if !self.filters.fields.key.read(cx).text.trim().is_empty() {
            self.harmonic_enabled = false;
        }
        let mut filters = self.filters.fields.values(cx);
        filters.key_code = self.harmonic_filter_key(cx).map(MusicalKey::code);
        if self.browser.filter_fields(filters)
            && let Some(row) = self.browser.selected_visible()
        {
            self.scroll.scroll_to_item(row, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn harmonic_filter_key(&self, cx: &App) -> Option<MusicalKey> {
        if self.harmonic_enabled {
            self.key_reference()
        } else {
            MusicalKey::parse_camelot(&self.filters.fields.key.read(cx).text)
        }
    }

    fn current_smart_rules(&self, cx: &App) -> Result<SmartPlaylistRules, &'static str> {
        let mix_reference = self
            .harmonic_enabled
            .then(|| self.key_reference())
            .flatten();
        self.filters
            .fields
            .rules(&self.search.read(cx).text, mix_reference, cx)
    }

    fn track_filters(&self, cx: &mut Context<Self>) -> gpui::Div {
        if let Some(editor) = &self.filters.editor {
            return editor.render(cx);
        }
        let panel = div()
            .flex_none()
            .flex()
            .flex_col()
            .text_xs()
            .text_color(rgb(MUTED))
            .border_b_1()
            .border_color(rgb(LINE));
        let row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h_10()
            .px_3();
        let smart_rules = self
            .library
            .active_playlist()
            .and_then(|playlist| playlist.smart_rules.as_ref());
        let has_filters = self.filters.fields.filled(cx)
            || !self.search.read(cx).text.trim().is_empty()
            || (self.harmonic_enabled && self.key_reference().is_some());
        let rules = self.current_smart_rules(cx);
        panel
            .child(
                row.child(self.filters.fields.render())
                    .when(self.filters.fields.filled(cx), |row| {
                        row.child(
                            header_button("clear-track-filters", "Clear")
                                .px_2()
                                .on_click(cx.listener(|deck, _, window, cx| {
                                    deck.filters.fields.set(&SmartPlaylistRules::default(), cx);
                                    deck.table_focus.focus(window);
                                })),
                        )
                    })
                    .when_some(smart_rules, |row, rules| {
                        let rules = rules.clone();
                        row.child(
                            header_button("edit-smart-rules", "Edit rules")
                                .px_2()
                                .on_click(cx.listener(move |deck, _, window, cx| {
                                    if !deck.library.busy {
                                        deck.filters.editor =
                                            Some(SmartRuleEditor::open(&rules, false, window, cx));
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(
                        smart_rules.is_none()
                            && !self.performance.active
                            && self.library.related_tracks().is_none(),
                        |row| {
                            row.when_some(rules.as_ref().ok(), |row, _| {
                                row.child(
                                    header_button(
                                        "save-smart-playlist",
                                        if has_filters {
                                            "Save as smart playlist…"
                                        } else {
                                            "New smart playlist…"
                                        },
                                    )
                                    .px_2()
                                    .on_click(cx.listener(
                                        |deck, _, window, cx| {
                                            if !deck.library.busy
                                                && !deck.search.read(cx).composing()
                                                && !deck.filters.composing(cx)
                                                && let Ok(rules) = deck.current_smart_rules(cx)
                                            {
                                                deck.filters.editor = Some(SmartRuleEditor::open(
                                                    &rules, true, window, cx,
                                                ));
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                            })
                        },
                    )
                    .when_some(rules.err(), show_filter_error),
            )
            .child(self.filters.fields.render_metadata())
    }

    fn sort_heading(
        &self,
        pane: TrackPane,
        column: Option<SortColumn>,
        label: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let direction = column.map_or("", |column| self.track_pane(pane).0.sort_arrow(column));
        div()
            .id(gpui::SharedString::from(format!("sort-{label}")))
            .h_6()
            .flex()
            .items_center()
            .cursor_pointer()
            .truncate()
            .when(!direction.is_empty(), |heading| {
                heading.text_color(rgb(ACCENT))
            })
            .hover(|heading| heading.text_color(rgb(FOREGROUND)))
            .child(format!("{label}{direction}"))
            .on_click(cx.listener(move |deck, _, window, cx| {
                deck.pane_browser_mut(pane).sort(column);
                let (browser, focus, scroll) = deck.track_pane(pane);
                if let Some(row) = browser.selected_visible() {
                    scroll.scroll_to_item(row, ScrollStrategy::Center);
                }
                focus.focus(window);
                cx.notify();
            }))
    }

    fn browser_view_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .child(self.split_browser_toggle(cx))
            .when(!self.performance.active, |menu| {
                menu.child(self.track_inspector_toggle(cx))
            })
            .child(self.my_tag_toggle(cx))
            .child(self.toolbar_toggle(
                "track-columns",
                "Track columns",
                self.columns.open,
                |deck, _, _| deck.columns.open = !deck.columns.open,
                cx,
            ))
    }

    fn can_export_playlists(&self) -> bool {
        self.library
            .playlists
            .iter()
            .any(|playlist| !playlist.is_collection())
    }

    fn has_track_actions(&self) -> bool {
        self.key_reference().is_some()
            || (!self.performance.active
                && (self.library.playlist_id().is_some()
                    || self.has_metadata_selection()
                    || self.can_export_playlists()))
    }

    fn track_actions_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .when_some(self.key_reference(), |menu, key| {
                menu.child(self.toolbar_toggle(
                    "filter-harmonic",
                    format!("Mix in key {key}"),
                    self.harmonic_enabled,
                    |deck, _, cx| {
                        deck.harmonic_enabled = !deck.harmonic_enabled;
                        if deck.harmonic_enabled {
                            deck.filters
                                .fields
                                .key
                                .update(cx, |input, cx| input.set_text(String::new(), cx));
                        }
                    },
                    cx,
                ))
            })
            .when(!self.performance.active, |menu| {
                menu.when(self.library.playlist_id().is_some(), |menu| {
                    menu.child(self.playlist_actions(cx))
                })
                .when(self.has_metadata_selection(), |menu| {
                    menu.child(self.toolbar_item(
                        "edit-track-metadata",
                        "Edit track metadata…",
                        |deck, _, cx| deck.open_metadata(cx),
                        cx,
                    ))
                })
                .when(
                    self.library.playlist_id().is_some() && self.browser.track_count() > 0,
                    |menu| {
                        menu.child(self.toolbar_item(
                            "batch-analysis",
                            "Analyze playlist…",
                            |deck, _, cx| deck.toggle_analysis_panel(cx),
                            cx,
                        ))
                    },
                )
                .when(
                    self.library.playlist_id().is_some() && !self.has_native_playlist(),
                    |menu| {
                        menu.child(self.toolbar_item(
                            "missing-media",
                            "Find missing files…",
                            |deck, _, cx| deck.show_missing_media(cx),
                            cx,
                        ))
                    },
                )
                .when(self.can_export_playlists(), |menu| {
                    menu.child(self.toolbar_item(
                        "export-usb",
                        "Export or sync playlists…",
                        |deck, _, cx| deck.toggle_usb_options(cx),
                        cx,
                    ))
                })
            })
    }

    fn browser_load_controls(&self, compact: bool, cx: &mut Context<Self>) -> gpui::Div {
        let buttons = div().flex().flex_none().items_center().gap_0p5();
        if self.performance.active {
            buttons
                .child(div().pl_1().text_xs().text_color(rgb(MUTED)).child("Load"))
                .children(self.performance.shown_decks().map(|side| {
                    let id =
                        ["load-deck-a", "load-deck-b", "load-deck-c", "load-deck-d"][side as usize];
                    header_button(id, side.label())
                        .h_7()
                        .px_2()
                        .text_xs()
                        .when(self.performance.target == side, |button| {
                            button.bg(rgb(SELECTED))
                        })
                        .on_click(cx.listener(move |deck, _, window, cx| {
                            deck.table_focus.focus(window);
                            deck.load_performance(side, cx);
                        }))
                }))
        } else {
            buttons.child(
                header_button("load-track", if compact { "Load" } else { "Load track" })
                    .h_7()
                    .px_2()
                    .text_xs()
                    .when(self.browser.selected.is_none(), |button| {
                        button.text_color(rgb(MUTED))
                    })
                    .when(self.browser.selected.is_some(), |button| {
                        button.bg(rgb(SELECTED))
                    })
                    .on_click(cx.listener(|deck, _, window, cx| {
                        deck.table_focus.focus(window);
                        deck.load_selected(cx);
                    })),
            )
        }
    }

    fn render_tracks(
        &self,
        viewport_width: Pixels,
        tree: &PlaylistTree<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tracks = self.browser.track_count();
        let secondary = self.library.split.open() || self.local_files_visible();
        let inspector = self.track_inspector_visible();
        let split = secondary || inspector;
        let mut table_width = viewport_width - px(LIBRARY_WIDTH);
        if secondary {
            table_width -= (viewport_width / 3.0)
                .clamp(px(SECONDARY_PANE_MIN_WIDTH), px(SECONDARY_PANE_MAX_WIDTH));
        }
        if inspector {
            table_width -= px(TRACK_INFO_WIDTH);
        }
        let density = TableDensity::for_width(table_width);
        let smart = self
            .library
            .active_playlist()
            .is_some_and(|playlist| playlist.smart_rules.is_some());
        let related = self.library.related_tracks().is_some();
        let stacked = split || viewport_width < px(880.0);
        let title = || {
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(self.playlist.clone())
        };
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .when(stacked, |table| {
                table.child(
                    div()
                        .h(px(41.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .child(title().w_1_2())
                        .child(div().flex_1().min_w_0().child(self.search.clone())),
                )
            })
            .child(
                div()
                    .id("tracks-toolbar")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .min_h(px(39.0))
                    .flex_none()
                    .bg(rgb(WELL))
                    .when(stacked, |toolbar| {
                        toolbar
                            .flex_wrap()
                            .py_1()
                            .child(self.browser_load_controls(true, cx))
                    })
                    .when(!stacked, |toolbar| {
                        toolbar.h(px(39.0)).child(title().flex_1()).child(
                            div()
                                .w(relative(0.30))
                                .max_w(px(280.0))
                                .min_w_0()
                                .child(self.search.clone()),
                        )
                    })
                    .child(
                        header_button("track-filters", "Filters")
                            .h_7()
                            .px_2()
                            .text_xs()
                            .when(
                                self.filters.open || self.filters.fields.filled(cx),
                                |button| button.bg(rgb(SELECTED)),
                            )
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.filters.open = !deck.filters.open;
                                if !deck.filters.open {
                                    if deck.filters.focused(window, cx) {
                                        deck.table_focus.focus(window);
                                    }
                                    deck.filters.editor = None;
                                }
                                cx.notify();
                            })),
                    )
                    .child(self.toolbar_menu_button(ToolbarMenu::BrowserView, cx))
                    .when(self.has_track_actions(), |toolbar| {
                        toolbar.child(self.toolbar_menu_button(ToolbarMenu::TrackActions, cx))
                    })
                    .child(self.queue_toggle(cx))
                    .when(!stacked, |toolbar| {
                        toolbar.child(self.browser_load_controls(false, cx))
                    }),
            )
            .when(self.folder_columns_visible(), |table| {
                table.child(self.render_folder_columns(tree, cx))
            })
            .when(self.my_tags_visible(), |table| {
                table.child(self.render_my_tags(cx))
            })
            .when(self.filters.open, |table| {
                table.child(self.track_filters(cx))
            })
            .when(self.columns.open, |table| {
                table.child(self.render_column_controls(cx))
            })
            .when(related, |table| {
                table.child(self.related_track_controls(cx))
            })
            .when(
                !self.performance.active && self.metadata.is_open(),
                |table| table.child(self.metadata_panel(cx)),
            )
            .when(
                self.library.organizer.open
                    && self.library.playlist_id().is_some()
                    && !self.performance.active,
                |table| table.child(self.playlist_organizer(cx)),
            )
            .child(self.render_track_heading(density, cx))
            .child(self.primary_audio_drop_target(
                self.render_track_list(
                    density,
                    if tracks == 0 && related {
                        "No tracks meet the related criteria"
                    } else if tracks == 0 && smart {
                        "No tracks match these rules"
                    } else if tracks == 0 && self.library.playlist_id().is_some() {
                        "This playlist is empty"
                    } else if tracks == 0 {
                        "No tracks in the library"
                    } else {
                        "No matching tracks"
                    },
                    cx,
                ),
                cx,
            ))
            .child(
                self.track_list_footer(
                    Self::track_footer(&self.browser, None)
                        .id("track-list-footer")
                        .gap_2()
                        .when_some(self.library_audition_error(), |row, error| {
                            row.child(
                                div()
                                    .truncate()
                                    .text_color(rgb(WARNING))
                                    .child(error.to_owned()),
                            )
                        }),
                    cx,
                ),
            )
            .when(self.queue_is_open(), |table| {
                table.child(self.queue_panel(cx))
            })
    }

    fn track_footer(browser: &Browser, error: Option<&str>) -> gpui::Div {
        let text = error.map_or_else(
            || {
                let matches = browser.matches.len();
                let total = browser.track_count();
                if matches == total {
                    format!("{total} tracks")
                } else {
                    format!("{matches} of {total} tracks")
                }
            },
            str::to_owned,
        );
        div()
            .h_6()
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .border_t_1()
            .border_color(rgb(LINE))
            .text_xs()
            .text_color(rgb(MUTED))
            .child(text)
    }

    fn render_track_heading(&self, density: TableDensity, cx: &mut Context<Self>) -> gpui::Div {
        let pane = density.pane();
        let split = pane == TrackPane::Split;
        let preview = density == TableDensity::Full && self.inline_preview_visible();
        let number = |cx: &mut Context<Self>| {
            self.sort_heading(pane, None, "#", cx)
                .w(density.number_width())
                .flex_none()
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .h_6()
            .px_3()
            .text_xs()
            .text_color(rgb(MUTED))
            .bg(rgb(SURFACE))
            .when(!split, |row| {
                row.border_b_1()
                    .border_color(rgb(LINE))
                    .relative()
                    .child(self.track_column_resize_events(cx))
            })
            .when(!split, |row| row.child(number(cx)))
            .when(preview, |row| row.child(div().w_6().flex_none()))
            .children(self.columns.table_columns(density).map(|column| {
                if matches!(density, TableDensity::Title | TableDensity::Split) {
                    self.columns
                        .table_cell(column, density)
                        .id(("track-column", column as usize))
                        .child(self.sort_heading(pane, Some(column), column.label(), cx))
                } else {
                    self.resizable_track_heading(column, cx)
                }
            }))
            .when(preview, |row| {
                row.child(
                    div()
                        .w(px(library::STRIP_WIDTH))
                        .flex_none()
                        .child("Preview"),
                )
            })
            .when(density == TableDensity::Full, |row| {
                row.child(div().w(px(78.0)).child("Status"))
            })
            .when(split, |row| row.child(number(cx)))
            .when(!split, |row| row.child(div().w_6().flex_none()))
    }

    fn render_track_list(
        &self,
        density: TableDensity,
        empty: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let pane = density.pane();
        let (browser, focus, scroll) = self.track_pane(pane);
        let count = browser.matches.len();
        let rows = div()
            .id(match pane {
                TrackPane::Main => "track-table-focus",
                TrackPane::Split => "split-table-focus",
            })
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .key_context("TrackTable")
            .track_focus(focus)
            .focus(|style| style.border_color(rgb(ACCENT)))
            .border_l_1()
            .border_color(rgb(LINE))
            .on_action(
                cx.listener(move |deck, _: &LoadTrack, _, cx| deck.load_track_from(pane, cx)),
            )
            .on_action(
                cx.listener(move |deck, _: &AuditionTrack, _, cx| match pane {
                    TrackPane::Main => deck.audition_selected_track(cx),
                    TrackPane::Split => deck.audition_split_track(cx),
                }),
            )
            .on_action(cx.listener(move |deck, _: &PreviousTrack, _, cx| {
                deck.move_selection(pane, -1, false, cx)
            }))
            .on_action(cx.listener(move |deck, _: &NextTrack, _, cx| {
                deck.move_selection(pane, 1, false, cx)
            }))
            .on_action(cx.listener(move |deck, _: &ExtendPreviousTrack, _, cx| {
                deck.move_selection(pane, -1, true, cx)
            }))
            .on_action(cx.listener(move |deck, _: &ExtendNextTrack, _, cx| {
                deck.move_selection(pane, 1, true, cx)
            }));
        if count == 0 {
            return rows.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(MUTED))
                    .text_sm()
                    .child(empty),
            );
        }
        rows.child(
            uniform_list(
                match pane {
                    TrackPane::Main => "tracks",
                    TrackPane::Split => "split-tracks",
                },
                count,
                cx.processor(move |deck, range: std::ops::Range<usize>, _, cx| {
                    if density == TableDensity::Full {
                        deck.request_inline_previews(range.clone(), cx);
                    }
                    let browser = deck.track_pane(pane).0;
                    range
                        .filter_map(|visible| browser.matches.get(visible).copied())
                        .map(|index| deck.render_track_row(index, density, cx))
                        .collect()
                }),
            )
            .track_scroll(scroll.clone())
            .w_full()
            .flex_1()
            .min_h_0(),
        )
    }

    fn render_track_row(
        &self,
        index: usize,
        density: TableDensity,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let pane = density.pane();
        let split = pane == TrackPane::Split;
        let (browser, _, _) = self.track_pane(pane);
        let track = &browser.tracks[index];
        let compact = density != TableDensity::Full;
        let selected = browser.is_selected(index);
        let generation = browser.generation;
        let played = !split && self.performance.active && self.played.contains(&track.id);
        let number = || {
            div()
                .w(density.number_width())
                .flex_none()
                .truncate()
                .text_xs()
                .text_color(rgb(if split {
                    MUTED
                } else {
                    track.color.map_or(MUTED, TrackColor::display_rgb)
                }))
                .child(browser.row_number(index).to_string())
        };
        let row = div()
            .id(gpui::SharedString::from(format!(
                "track-{generation}-{index}"
            )))
            .flex()
            .w_full()
            .items_center()
            .h_7()
            .text_sm()
            .when(self.columns.larger_rows(), |row| row.h_9().text_base())
            .px_3()
            .border_b_1()
            .border_color(rgb(LINE))
            .cursor_pointer()
            .when(selected, |row| row.bg(rgb(SELECTED)))
            .hover(|row| row.bg(rgb(if selected { SELECTED } else { HOVER })))
            .when(!split, |row| row.child(number()))
            .when(!compact && self.inline_preview_visible(), |row| {
                row.child(self.render_library_cover(track.id))
            })
            .children(self.columns.table_columns(density).map(|column| {
                self.columns
                    .table_cell(column, density)
                    .when(!split || column == SortColumn::Title, |cell| cell.pr_2())
                    .overflow_hidden()
                    .truncate()
                    .when(column != SortColumn::Title, |cell| {
                        cell.text_xs().text_color(rgb(MUTED))
                    })
                    .when(played && !selected && column == SortColumn::Title, |cell| {
                        cell.text_color(rgb(MUTED))
                    })
                    .child(column.text(track))
            }))
            .when(!compact && self.inline_preview_visible(), |row| {
                row.child(self.render_inline_preview(index, cx))
            })
            .when(!compact, |row| {
                let assignment = if self.performance.active {
                    self.performance.row_status(track.id)
                } else if self
                    .loaded
                    .as_ref()
                    .is_some_and(|loaded| loaded.track.id == track.id)
                {
                    "Loaded".into()
                } else {
                    String::new()
                };
                let loaded = !assignment.is_empty();
                let status = match (&track.media, loaded) {
                    (_, true) => assignment,
                    (
                        Media::Unavailable {
                            reason: "Missing file",
                            ..
                        },
                        _,
                    ) => "Missing file".into(),
                    (Media::Unavailable { .. }, _) => "Unavailable".into(),
                    (_, false) if played => "Played".into(),
                    _ => String::new(),
                };
                row.child(
                    div()
                        .w(px(78.0))
                        .text_xs()
                        .text_color(rgb(if loaded {
                            ACCENT
                        } else if played {
                            MUTED
                        } else {
                            WARNING
                        }))
                        .child(status),
                )
            })
            .when(split, |row| row.child(number()))
            .on_click(
                cx.listener(move |deck, event: &gpui::ClickEvent, window, cx| {
                    let modifiers = event.modifiers();
                    let gesture = if modifiers.shift {
                        SelectGesture::Range
                    } else if modifiers.secondary() {
                        SelectGesture::Toggle
                    } else {
                        SelectGesture::Single
                    };
                    let Some(load) = deck.pane_browser_mut(pane).click(
                        index,
                        generation,
                        event.click_count(),
                        gesture,
                    ) else {
                        return;
                    };
                    deck.track_pane(pane).1.focus(window);
                    deck.use_split_track_inspector(split);
                    if load {
                        deck.load_track_from(pane, cx);
                    }
                    cx.notify();
                }),
            );
        self.render_track_actions(pane, row, index, cx)
    }
}

fn show_filter_error(row: gpui::Div, message: &str) -> gpui::Div {
    row.child(
        div()
            .min_w_0()
            .truncate()
            .text_color(rgb(WARNING))
            .child(message.to_owned()),
    )
}

impl Render for PreviewDeck {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.browser.filter_harmonic(self.harmonic_filter_key(cx))
            && let Some(row) = self.browser.selected_visible()
        {
            self.scroll.scroll_to_item(row, ScrollStrategy::Top);
        }
        let waveform_height = if window.viewport_size().height < px(600.0) {
            px(24.0)
        } else {
            px(43.0)
        };
        let view = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(if cfg!(target_os = "macos") {
                rgba(0x111112e8)
            } else {
                rgba(0x111112ff)
            })
            .text_color(rgb(FOREGROUND))
            .key_context(if self.preferences.open {
                "PreviewDeck PreferencesWorkspace"
            } else if self.performance.active {
                "PreviewDeck PerformanceWorkspace BoothWorkspace"
            } else {
                "PreviewDeck"
            })
            .capture_any_mouse_up(cx.listener(|deck, event: &gpui::MouseUpEvent, _, cx| {
                if event.button == MouseButton::Left {
                    deck.finish_performance_resize();
                }
                if event.button == MouseButton::Left
                    && (deck.performance.release_bend()
                        | deck.performance.release_pointer_slices()
                        | deck.performance.release_pointer_cues()
                        | deck.release_held_fx())
                {
                    cx.notify();
                }
            }))
            .on_mouse_move(
                cx.listener(|deck, event: &gpui::MouseMoveEvent, window, cx| {
                    if deck.resizing_performance {
                        deck.resize_performance_panel(
                            event.position.y,
                            window.viewport_size().height,
                        );
                        cx.notify();
                    }
                }),
            )
            .on_action(
                cx.listener(|deck, _: &ToggleMixerPanel, _, cx| deck.toggle_workspace_mixer(cx)),
            )
            .on_action(cx.listener(|deck, _: &ToggleWaveformPanel, _, cx| {
                deck.toggle_workspace_waveforms(cx)
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|deck, _, _, cx| {
                    if deck.performance.release_pointer_slices() {
                        cx.notify();
                    }
                }),
            )
            .on_action(cx.listener(|deck, _: &TogglePlayback, window, cx| {
                if deck.search.read(cx).focus.is_focused(window)
                    || deck.library.split.search_focused(window, cx)
                    || deck.filters.focused(window, cx)
                    || deck.editor.tempo.read(cx).focus.is_focused(window)
                    || deck.editor.cue_label.read(cx).focus.is_focused(window)
                    || deck.cue_banks.name.read(cx).focus.is_focused(window)
                    || deck.library.name.read(cx).focus.is_focused(window)
                {
                    cx.propagate();
                } else {
                    deck.toggle(cx);
                }
            }))
            .on_action(cx.listener(|deck, _: &FocusSearch, window, cx| {
                if deck.preferences.open {
                    deck.focus_preferences_search(window, cx);
                } else if !deck.library.split.focus_search_from_table(window, cx) {
                    deck.search.read(cx).focus.focus(window);
                }
            }))
            .on_action(cx.listener(|deck, _: &FocusTracks, window, cx| {
                if deck.search.read(cx).composing()
                    || deck.library.split.search_composing(cx)
                    || deck.filters.composing(cx)
                    || deck.editor.tempo.read(cx).composing()
                    || deck.editor.cue_label.read(cx).composing()
                    || deck.cue_banks.name.read(cx).composing()
                {
                    cx.propagate();
                } else if !deck.library.split.focus_table_from_search(window, cx) {
                    deck.table_focus.focus(window);
                }
            }))
            .on_action(cx.listener(|deck, _: &CreatePlaylist, _, cx| deck.create_playlist(cx)))
            .on_action(cx.listener(|deck, _: &ApplyTempo, _, cx| {
                if deck.editor.tempo.read(cx).composing() {
                    cx.propagate();
                } else {
                    deck.apply_tempo(cx);
                }
            }))
            .on_action(cx.listener(|deck, _: &ApplyCueDetails, _, cx| {
                if deck.editor.cue_label.read(cx).composing() {
                    cx.propagate();
                } else {
                    deck.apply_mark_details(cx);
                }
            }))
            .on_action(cx.listener(|deck, _: &CreateCueBank, _, cx| {
                if deck.cue_banks.name.read(cx).composing() {
                    cx.propagate();
                } else {
                    deck.add_cue_bank(cx);
                }
            }))
            .on_action(cx.listener(|deck, _: &OpenPreferences, window, cx| {
                deck.toggle_preferences(window, cx)
            }))
            .on_key_down(cx.listener(|deck, event: &KeyDownEvent, window, cx| {
                if deck.preferences_key_down(event, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape"
                    && (deck.library.track_menu.take().is_some()
                        | deck.toolbar_menu.take().is_some())
                {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_key_up(cx.listener(|deck, event: &KeyUpEvent, _, cx| {
                if deck.preferences_key_up(&event.keystroke.key, cx) {
                    cx.stop_propagation();
                }
            }))
            .children(self.render_track_menu(cx))
            .children(self.render_toolbar_menu(window.viewport_size().height, cx))
            .child(self.render_mode_bar(window.viewport_size().width < px(960.0), cx));
        if self.preferences.open {
            return view.child(self.render_preferences(cx));
        }
        let tree = self.library.playlist_tree();
        view.when(self.performance.active, |view| {
            let height = window.viewport_size().height;
            let performance = div()
                .id("performance-panel-scroll")
                .flex_none()
                .max_h(self.performance_height_limit(height))
                .overflow_y_scroll()
                .child(self.render_performance(waveform_height, height, cx));
            view.child(performance).child(self.performance_divider(cx))
        })
        .when(self.recording_visible(), |view| {
            view.child(self.recording_panel(cx))
        })
        .when(!self.performance.active, |view| {
            view.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .bg(glass())
                    .child(self.render_deck(cx))
                    .when(self.editor.open, |workspace| {
                        workspace.child(self.render_editor(cx))
                    }),
            )
        })
        .when(
            !self.performance.active
                && self
                    .library
                    .analysis
                    .visible(self.library.playlist_id().is_some()),
            |workspace| workspace.child(self.analysis_panel(cx)),
        )
        .when(self.cue_banks.open, |view| {
            view.child(self.render_cue_banks(cx))
        })
        .when_some(
            self.library
                .sync_plan
                .as_ref()
                .filter(|_| !self.performance.active),
            |workspace, plan| workspace.child(self.sync_preview(plan, cx)),
        )
        .when(
            !self.performance.active && !self.library.usb_check_issues.is_empty(),
            |workspace| workspace.child(self.usb_check_issues(cx)),
        )
        .when(
            !self.performance.active && self.library.usb_adoption.is_some(),
            |workspace| workspace.child(self.usb_adoption_panel(cx)),
        )
        .when(
            !self.performance.active && self.library.rekordbox_report.is_some(),
            |workspace| workspace.child(self.rekordbox_migration_panel(cx)),
        )
        .when_some(self.library.message.clone(), |view, message| {
            view.child(
                div()
                    .px_4()
                    .py_1()
                    .text_xs()
                    .text_color(rgb(WARNING))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().truncate().child(message))
                    .when_some(self.library.exported.clone(), |row, path| {
                        row.child(
                            header_button("show-usb-export", "Show export folder")
                                .h_6()
                                .on_click(move |_, _, cx| cx.reveal_path(&path)),
                        )
                    }),
            )
        })
        .child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .border_t_1()
                .border_color(rgb(LINE))
                .flex()
                .child(self.library_panel(&tree, cx))
                .when(
                    !self.performance.active && self.library.duplicates.is_some(),
                    |library| library.child(self.duplicate_review_panel(cx)),
                )
                .when_some(
                    self.library
                        .device_review
                        .as_ref()
                        .filter(|_| !self.performance.active && self.library.duplicates.is_none()),
                    |library, device| library.child(self.device_review_panel(device, cx)),
                )
                .when_some(
                    self.library
                        .missing
                        .as_deref()
                        .filter(|_| !self.performance.active && self.library.duplicates.is_none()),
                    |library, tracks| library.child(self.missing_media_panel(tracks, cx)),
                )
                .when(
                    (self.library.missing.is_none()
                        && self.library.device_review.is_none()
                        && self.library.duplicates.is_none())
                        || self.performance.active,
                    |library| {
                        library
                            .child(self.render_tracks(window.viewport_size().width, &tree, cx))
                            .when(self.library.split.open(), |browser| {
                                browser.child(self.render_split_browser(&tree, cx))
                            })
                            .when(self.local_files_visible(), |browser| {
                                browser.child(self.render_local_files(cx))
                            })
                            .when(self.track_inspector_visible(), |browser| {
                                browser.child(self.render_track_inspector(cx))
                            })
                    },
                ),
        )
    }
}

fn paint_waveform(
    bounds: Bounds<Pixels>,
    waveform: &Waveform,
    range: WaveRange,
    appearance: &wave_colors::Appearance,
    window: &mut Window,
) {
    let width = bounds.size.width;
    let height = bounds.size.height;
    appearance.paint(window, bounds.into(), waveform, range, WaveView::Detail);
    for index in 1..8 {
        let x = bounds.left() + width * (index as f32 / 8.0);
        window.paint_quad(fill(
            Bounds::new(point(x, bounds.top()), size(px(1.0), height)),
            rgba(0xa0a0ab35),
        ));
    }
}

fn clock(position: Duration, fractional: bool) -> String {
    let millis = position.as_millis();
    let minutes = millis / 60_000;
    let seconds = millis / 1_000 % 60;
    if fractional {
        format!("{minutes}:{seconds:02}.{:03}", millis % 1_000)
    } else {
        format!("{minutes}:{seconds:02}")
    }
}
