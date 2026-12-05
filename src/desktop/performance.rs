#[cfg(target_os = "macos")]
mod ableton;
mod automix;
mod beats;
mod crossfader;
mod cue;
mod decks;
mod doubles;
mod dual_player;
mod filter;
mod fx_units;
mod marks;
mod meter;
mod mixer;
mod pad_fx;
mod pads;
mod pitch;
mod rehearsal;
mod sampler;
mod sync;
mod tempo;
mod workspace_settings;

#[cfg(any(target_os = "macos", test))]
pub(super) use {beats::ManualLoopAction, marks::MemoryStep, pads::PadMode};

use std::{sync::Arc, time::Instant};

use gpui::{
    Bounds, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Task, Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use crate::catalog::{
    crossfader::{CrossfaderAssignment, CrossfaderCurve, CrossfaderPreferences},
    performance_pads::{DEFAULT_ORDER, PadOrders},
};
use crate::{CueBankEntry, CueBankPoint, MusicalKey, TrackPreparation, catalog_track_preparation};

use super::{
    ACCENT, FOREGROUND, Icon, LINE, LoadedTrack, MUTED, Media, PreviewDeck, SELECTED, TrackId,
    TrackRow, WARNING, WELL,
    artwork::{Cover, artwork_thumbnail},
    audio::{EqBand, HeadphoneMix, OutputRoute, PreviewAudio, SyncRate, Transport, WaveMotion},
    beatgrid::{Timeline, bpm_at, paint_timeline},
    clock,
    cue_banks::{capture_bank_entry, play_bank_point},
    glass, header_button, icon, icon_button, icon_label, play_button,
    preparation::{paint_censor_regions, paint_marks},
    style::ControlHint,
    wave_colors::{WaveColors, paint_playhead},
    wave_pointer::{WaveDeck, WaveDeckAudio, bind_wave_pointer},
    waveform::{WaveArea, WaveAxis},
};

const BEND_RANGE: f32 = 0.02;
use decks::DeckLayout;
use dual_player::Workspace;
use filter::FilterDrag;
use meter::Level;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub(super) enum Side {
    #[default]
    A,
    B,
    C,
    D,
}

impl Side {
    const MAIN: [Self; 2] = [Self::A, Self::B];
    const EXTRA: [Self; 2] = [Self::C, Self::D];
    pub(super) const ALL: [Self; 4] = [Self::A, Self::B, Self::C, Self::D];

    fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
            Self::C => Self::D,
            Self::D => Self::C,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D => "D",
        }
    }

    pub(super) fn deck(self) -> &'static str {
        match self {
            Self::A => "Deck A",
            Self::B => "Deck B",
            Self::C => "Deck C",
            Self::D => "Deck D",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Fader {
    Gain(Side),
    Trim(Side),
    Tempo(Side),
    Eq(Side, EqBand),
    EffectMix,
    Crossfader,
    Sampler,
    HeadphoneMix,
    HeadphoneLevel,
}

#[derive(Clone, Copy, PartialEq)]
enum MixerDrag {
    Slider(Fader),
    Filter(FilterDrag),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Bend {
    Slower,
    Faster,
}

struct Channel {
    loaded: Option<LoadedTrack>,
    load: Option<PendingLoad>,
    transport: Transport,
    level: Level,
    recorded_peak: f32,
    cue: cue::Cue,
    fx: pad_fx::FxDeck,
    gain: f32,
    trim_db: f32,
    tempo: f32,
    sync_rate: SyncRate,
    vinyl: bool,
    wave_scale: f64,
    wave_colors: WaveColors,
    selected_loop: usize,
    pad_mode: pads::PadMode,
    keyboard_cue: Option<usize>,
    slice_hold: Option<pads::SlicerHold>,
    manual_loop_in: Option<usize>,
    recalled_memory_cue: Option<usize>,
    beat_count: i32,
    quantize: bool,
    error: Option<String>,
}

struct PendingLoad {
    _task: Task<()>,
    id: TrackId,
    preparation: Option<Arc<TrackPreparation>>,
    key: Option<MusicalKey>,
}

#[cfg(test)]
impl Default for Channel {
    fn default() -> Self {
        Self::new(Side::A)
    }
}

impl Channel {
    fn new(side: Side) -> Self {
        Self {
            loaded: None,
            load: None,
            transport: Transport::for_performance(side),
            level: Level::default(),
            recorded_peak: 0.0,
            cue: cue::Cue::default(),
            fx: pad_fx::FxDeck::default(),
            gain: 1.0,
            trim_db: 0.0,
            tempo: 0.0,
            sync_rate: SyncRate::default(),
            vinyl: false,
            wave_scale: 1.0,
            wave_colors: WaveColors::default(),
            selected_loop: 0,
            pad_mode: pads::PadMode::default(),
            keyboard_cue: None,
            slice_hold: None,
            manual_loop_in: None,
            recalled_memory_cue: None,
            beat_count: 4,
            quantize: true,
            error: None,
        }
    }

    fn apply_auto_gain(&self, enabled: bool) {
        let gain = self
            .loaded
            .as_ref()
            .filter(|_| enabled)
            .map_or(1.0, |loaded| loaded.audio.auto_gain());
        self.transport
            .set_auto_gain(gain * 10.0_f32.powf(self.trim_db / 20.0));
    }

    fn allow_load(&mut self) -> bool {
        if self.transport.is_playing() {
            self.error = Some("Pause deck before loading".into());
            false
        } else {
            true
        }
    }
}

pub(super) struct Performance {
    pub active: bool,
    pub target: Side,
    channels: [Channel; Side::ALL.len()],
    layout: DeckLayout,
    dual_player_return: Option<(DeckLayout, Side)>,
    dual_link_movement: bool,
    wave_axis: WaveAxis,
    browse_view: bool,
    all_deck_controls: bool,
    workspace: workspace_settings::WorkspaceSettings,
    workspace_error: Option<String>,
    crossfader: f32,
    crossfader_preferences: CrossfaderPreferences,
    crossfader_error: Option<String>,
    fx_banks: pad_fx::FxBanks,
    fx_error: Option<String>,
    fx_units: fx_units::Units,
    auto_gain: bool,
    master: Level,
    headphones: Arc<HeadphoneMix>,
    sync_master: Option<Side>,
    #[cfg(target_os = "macos")]
    link: Option<super::audio::LinkStatus>,
    drag: Option<MixerDrag>,
    filter_click: Option<Side>,
    bending: Option<(Side, Bend)>,
    output_error: Option<String>,
    rehearsal: rehearsal::Rehearsal,
    automix: automix::Automix,
    sampler: sampler::Sampler,
    pad_orders: PadOrders,
    pad_edit: Option<(Side, Option<usize>)>,
}

impl Default for Performance {
    fn default() -> Self {
        let mut performance = Self {
            active: false,
            target: Side::A,
            channels: Side::ALL.map(Channel::new),
            layout: DeckLayout::default(),
            dual_player_return: None,
            dual_link_movement: false,
            wave_axis: WaveAxis::default(),
            browse_view: false,
            all_deck_controls: false,
            workspace: workspace_settings::WorkspaceSettings::default(),
            workspace_error: None,
            crossfader: 0.5,
            crossfader_preferences: CrossfaderPreferences::default(),
            crossfader_error: None,
            fx_banks: pad_fx::FxBanks::default(),
            fx_error: None,
            fx_units: fx_units::Units::default(),
            auto_gain: false,
            master: Level::default(),
            headphones: Arc::default(),
            sync_master: None,
            #[cfg(target_os = "macos")]
            link: None,
            drag: None,
            filter_click: None,
            bending: None,
            output_error: None,
            rehearsal: rehearsal::Rehearsal::default(),
            automix: automix::Automix::default(),
            sampler: sampler::Sampler::default(),
            pad_orders: [DEFAULT_ORDER; 2],
            pad_edit: None,
        };
        performance.update_volumes();
        performance
    }
}

#[cfg(target_os = "macos")]
fn midi_jog_frame(frame: usize, frames: usize, rate: u32, steps: isize, playing: bool) -> usize {
    let step_frames = (u64::from(rate) * 5).div_ceil(1_000) as isize;
    let upper = frames.saturating_sub(usize::from(playing));
    frame
        .saturating_add_signed(steps.saturating_mul(step_frames))
        .min(upper)
}

fn sorted_preparation(mut preparation: TrackPreparation) -> Arc<TrackPreparation> {
    preparation.grid.sort_by_key(|anchor| anchor.start_us);
    Arc::new(preparation)
}

impl Performance {
    pub(in crate::desktop) fn wave_color_source(
        &mut self,
        side: Side,
    ) -> Option<(&mut WaveColors, &PreviewAudio)> {
        let channel = &mut self.channels[side as usize];
        channel
            .loaded
            .as_ref()
            .map(|loaded| (&mut channel.wave_colors, &loaded.audio))
    }
    pub(super) fn headphone_controls(&self) -> Arc<HeadphoneMix> {
        self.headphones.clone()
    }

    pub fn zoom_wave(&mut self, side: Side, factor: f64) {
        let scale = &mut self.channels[side as usize].wave_scale;
        *scale = (*scale * factor).clamp(1.0 / 16.0, 4.0);
    }

    pub fn wave_audio(&mut self, side: Side) -> Option<WaveDeckAudio<'_>> {
        if !self.layout.enables(side) {
            return None;
        }
        self.handoff_automix();
        self.cancel_rehearsal();
        let channel = &mut self.channels[side as usize];
        channel.cancel_cue_preview();
        Some(WaveDeckAudio {
            audio: &channel.loaded.as_ref()?.audio,
            transport: &mut channel.transport,
            error: &mut channel.error,
        })
    }

    fn manual_speed(&self, side: Side) -> f32 {
        let bend = match self.bending {
            Some((deck, Bend::Slower)) if deck == side => -BEND_RANGE,
            Some((deck, Bend::Faster)) if deck == side => BEND_RANGE,
            _ => 0.0,
        };
        (1.0 + self.channels[side as usize].tempo) * (1.0 + bend)
    }

    fn update_speed(&mut self, side: Side) {
        let speed = self.speed(side);
        self.channels[side as usize].transport.set_speed(speed);
    }

    fn bend(&mut self, side: Side, direction: Bend) {
        if !self.following(side) && self.channels[side as usize].transport.is_playing() {
            self.release_bend();
            self.bending = Some((side, direction));
            self.update_speed(side);
        }
    }

    pub fn release_bend(&mut self) -> bool {
        if let Some((side, _)) = self.bending.take() {
            self.update_speed(side);
            return true;
        }
        false
    }

    pub fn cancel_interaction(&mut self) -> bool {
        self.filter_click = None;
        self.drag.take().is_some()
            | self.release_bend()
            | self.sampler.release_gates()
            | self.release_all_slices()
            | self.cancel_cue_previews()
    }

    fn channel_gain(&self, side: Side) -> f32 {
        self.channels[side as usize].gain
            * self.crossfader_preferences.curve.gain(
                self.crossfader_preferences.assignments[side as usize],
                self.crossfader,
            )
    }

    fn update_volumes(&mut self) {
        for side in Side::ALL {
            let gain = self.channel_gain(side);
            self.channels[side as usize].transport.set_volume(gain);
        }
    }

    fn set_curve(&mut self, curve: CrossfaderCurve) {
        self.handoff_automix();
        self.crossfader_preferences.curve = curve;
        self.update_volumes();
    }

    fn set_assignment(&mut self, side: Side, assignment: CrossfaderAssignment) {
        self.handoff_automix();
        self.crossfader_preferences.assignments[side as usize] = assignment;
        self.update_volumes();
    }

    fn set_auto_gain(&mut self, enabled: bool) {
        self.auto_gain = enabled;
        for channel in &self.channels {
            channel.apply_auto_gain(enabled);
        }
    }

    pub fn park(&mut self) {
        self.cancel_fx_transition(None);
        self.stop_automix();
        self.cancel_rehearsal();
        self.sampler.park();
        self.cancel_interaction();
        self.release_all_sync();
        self.master = Level::default();
        for channel in &mut self.channels {
            channel.transport.set_metronome(0, &[]);
            channel.transport.park();
            channel.transport.reset_peak();
            channel.level = Level::default();
        }
    }

    pub(super) fn audio_in_use(&self) -> bool {
        self.channels
            .iter()
            .any(|channel| channel.transport.is_playing())
            || self.automix.active()
            || self.rehearsal.active()
            || self.sampler.uses_output()
    }

    pub(super) fn clear_output_error(&mut self) {
        self.output_error = None;
    }

    pub fn output_failed(&mut self, error: &str) {
        self.park();
        self.output_error = Some(format!("Audio output unavailable: {error}"));
    }

    pub fn tick(&mut self, master_peak: f32) -> bool {
        let now = Instant::now();
        let mut changed = self.master.tick(master_peak, now);
        for channel in &mut self.channels {
            channel.recorded_peak = channel.transport.take_peak();
            changed |= channel.level.tick(channel.recorded_peak, now);
            if let Some(loaded) = &channel.loaded {
                changed |= channel.transport.tick(loaded.audio.frames);
            }
        }
        let released = self.release_stopped_master();
        let tempo = self.live_sampler_bpm();
        changed | released | self.sampler.tick(tempo)
    }

    pub(super) fn recording_tracks(&self, pre_fader: bool) -> [Option<&TrackRow>; Side::ALL.len()] {
        Side::ALL.map(|side| {
            let channel = &self.channels[side as usize];
            let peak = if pre_fader {
                channel.recorded_peak
            } else {
                channel.recorded_peak * self.channel_gain(side)
            };
            channel
                .loaded
                .as_ref()
                .filter(|_| {
                    self.layout.enables(side) && channel.transport.is_playing() && peak > 0.0001
                })
                .map(|loaded| &loaded.track)
        })
    }

    pub(super) fn session_plays(&self, external: bool) -> impl Iterator<Item = TrackId> + '_ {
        self.recording_tracks(external)
            .into_iter()
            .enumerate()
            .filter(|(side, _)| !self.channels[*side].cue.auditioning())
            .filter_map(|(_, track)| track.map(|row| row.id))
    }

    fn replace_track(
        &mut self,
        side: Side,
        mut track: TrackRow,
        audio: PreviewAudio,
        preparation: Option<Arc<TrackPreparation>>,
    ) -> bool {
        if !self.channels[side as usize].allow_load() {
            return false;
        }
        self.cancel_fx_transition(Some(side));
        self.cancel_rehearsal();
        self.update_sync_preparation(side);
        if self.bending.is_some_and(|(deck, _)| deck == side) {
            self.release_bend();
        }
        let channel = &mut self.channels[side as usize];
        channel.transport.reset();
        channel.wave_colors.reset_track();
        channel.cue = cue::Cue::default();
        channel.fx = pad_fx::FxDeck::default();
        channel.vinyl |= matches!(track.id, TrackId::Sample(_));
        channel.slice_hold = None;
        channel.level = Level::default();
        channel.selected_loop = 0;
        channel.keyboard_cue = None;
        channel.manual_loop_in = None;
        channel.recalled_memory_cue = None;
        if let Some(prep) = &preparation {
            channel
                .transport
                .set_censor_regions(&audio, &prep.censor_regions);
            track.bpm = prep
                .grid
                .first()
                .map(|anchor| anchor.bpm)
                .or(track.source_bpm);
        }
        channel
            .transport
            .set_echo_preparation(preparation.clone(), track.bpm);
        channel.loaded = Some(LoadedTrack {
            track,
            audio,
            preparation,
        });
        channel.apply_auto_gain(self.auto_gain);
        channel.error = None;
        self.update_sync_preparation(side);
        true
    }

    pub fn row_status(&self, track: TrackId) -> String {
        let assigned = self
            .available_decks()
            .iter()
            .copied()
            .filter(|&side| {
                self.channels[side as usize]
                    .loaded
                    .as_ref()
                    .is_some_and(|loaded| loaded.track.id == track)
            })
            .collect::<Vec<_>>();
        match assigned.as_slice() {
            [] => String::new(),
            [side] => side.deck().into(),
            _ => assigned
                .into_iter()
                .map(Side::label)
                .collect::<Vec<_>>()
                .join(" + "),
        }
    }

    pub(super) fn harmonic_reference(&self) -> Option<MusicalKey> {
        self.sounding_key(self.target)
    }

    pub(super) fn selected_deck_track(&self) -> Option<&TrackRow> {
        self.channels[self.target as usize]
            .loaded
            .as_ref()
            .map(|loaded| &loaded.track)
    }

    pub(super) fn visible_catalog_pair(&self) -> Option<[i64; 2]> {
        if !self.active {
            return None;
        }
        let [a, b] = self.shown_decks();
        match (
            self.channels[a as usize].loaded.as_ref()?.track.id,
            self.channels[b as usize].loaded.as_ref()?.track.id,
        ) {
            (TrackId::Catalog(a), TrackId::Catalog(b)) if a != b => Some([a, b]),
            _ => None,
        }
    }

    pub(super) fn refresh_key(&mut self, id: TrackId, key: MusicalKey) {
        for channel in &mut self.channels {
            if let Some(loaded) = channel
                .loaded
                .as_mut()
                .filter(|loaded| loaded.track.id == id)
            {
                loaded.track.key = Some(key);
            }
            if let Some(pending) = channel.load.as_mut().filter(|pending| pending.id == id) {
                pending.key = Some(key);
            }
        }
    }

    fn toggle_reverse(&mut self, side: Side) {
        let channel = &self.channels[side as usize];
        if channel.loaded.is_none() || channel.load.is_some() {
            return;
        }
        let reverse = !channel.transport.reversing();
        if reverse {
            self.release_sync(side);
            if self.sync_master == Some(side) {
                self.release_all_sync();
                self.sync_master = None;
            }
        }
        self.target = side;
        self.channels[side as usize].transport.set_reverse(reverse);
    }

    pub(super) fn refresh_track_metadata(
        &mut self,
        rows: &std::collections::HashMap<i64, TrackRow>,
    ) {
        for channel in &mut self.channels {
            if let Some(loaded) = &mut channel.loaded
                && let TrackId::Catalog(id) = loaded.track.id
                && let Some(row) = rows.get(&id)
            {
                loaded.track.update_metadata_from(row);
            }
        }
    }

    pub(super) fn show_track_artwork(&mut self, id: TrackId, cover: Option<Cover>) {
        for loaded in self
            .channels
            .iter_mut()
            .filter_map(|channel| channel.loaded.as_mut())
        {
            if loaded.track.id == id {
                loaded.track.show_artwork(cover.clone());
            }
        }
    }

    pub fn refresh_preparation(&mut self, id: TrackId, preparation: &TrackPreparation) {
        let mut sorted = None;
        let mut updated = [false; Side::ALL.len()];
        for (side, channel) in self.channels.iter_mut().enumerate() {
            if let Some(track) = channel
                .loaded
                .as_mut()
                .filter(|loaded| loaded.track.id == id)
            {
                let current = sorted.get_or_insert_with(|| sorted_preparation(preparation.clone()));
                if matches!(id, TrackId::Catalog(_)) {
                    track.track.bpm = current
                        .grid
                        .first()
                        .map(|anchor| anchor.bpm)
                        .or(track.track.source_bpm);
                }
                updated[side] = track
                    .preparation
                    .as_ref()
                    .is_none_or(|old| old.grid != current.grid);
                if updated[side] {
                    channel
                        .transport
                        .set_echo_preparation(Some(current.clone()), track.track.bpm);
                    let click = channel.transport.metronome_level();
                    if click != 0 {
                        channel.transport.set_metronome(click, &current.grid);
                    }
                }
                if track
                    .preparation
                    .as_ref()
                    .is_none_or(|old| old.censor_regions != current.censor_regions)
                {
                    channel
                        .transport
                        .set_censor_regions(&track.audio, &current.censor_regions);
                }
                track.preparation = Some(current.clone());
            }
            if let Some(pending) = channel.load.as_mut().filter(|pending| pending.id == id) {
                let current = sorted.get_or_insert_with(|| sorted_preparation(preparation.clone()));
                pending.preparation = Some(current.clone());
            }
        }
        for side in Side::ALL {
            if updated[side as usize] {
                self.update_sync_preparation(side);
            }
        }
    }

    fn set_fader(&mut self, fader: Fader, value: f32) {
        let value = value.clamp(0.0, 1.0);
        match fader {
            Fader::Gain(side) => self.channels[side as usize].gain = value,
            Fader::Trim(side) => {
                let channel = &mut self.channels[side as usize];
                channel.trim_db = (value - 0.5) * 24.0;
                channel.apply_auto_gain(self.auto_gain);
                return;
            }
            Fader::Crossfader => {
                self.handoff_automix();
                self.crossfader = value;
            }
            Fader::Sampler => return self.sampler.set_level(value),
            Fader::HeadphoneMix => return self.headphones.set_blend(value),
            Fader::HeadphoneLevel => return self.headphones.set_level(value),
            Fader::EffectMix => {
                for channel in &self.channels {
                    channel.transport.set_effect_mix(value);
                }
                return;
            }
            Fader::Eq(side, band) => {
                self.target = side;
                let db = if value < 0.5 {
                    (value - 0.5) * 48.0
                } else {
                    (value - 0.5) * 12.0
                };
                self.channels[side as usize].transport.set_eq(band, db);
                return;
            }
            Fader::Tempo(side) => {
                if self.layout.pair().contains(&side) {
                    self.target = side;
                }
                if !self.following(side) {
                    self.channels[side as usize].tempo =
                        (value * 2.0 - 1.0) * self.tempo_limit(side);
                    self.update_speed(side);
                }
                return;
            }
        }
        self.update_volumes();
    }
}

impl PreviewDeck {
    pub(super) fn grid_deck(&self, target: WaveDeck) -> Option<(&LoadedTrack, &Transport)> {
        match target {
            WaveDeck::Preview if !self.performance.active && self.load.is_none() => {
                Some((self.loaded.as_ref()?, &self.transport))
            }
            WaveDeck::Performance(side)
                if self.performance.active && self.performance.layout.enables(side) =>
            {
                let channel = &self.performance.channels[side as usize];
                if channel.load.is_some() {
                    return None;
                }
                Some((channel.loaded.as_ref()?, &channel.transport))
            }
            _ => None,
        }
    }

    pub(super) fn set_grid_metronome(&mut self, target: WaveDeck, level: u8) {
        let (loaded, transport) = match target {
            WaveDeck::Preview => (self.loaded.as_ref(), &mut self.transport),
            WaveDeck::Performance(side) => {
                let channel = &mut self.performance.channels[side as usize];
                (channel.loaded.as_ref(), &mut channel.transport)
            }
        };
        let grid = loaded
            .and_then(|loaded| loaded.preparation.as_ref())
            .map_or(&[][..], |prep| prep.grid.as_slice());
        transport.set_metronome(level, grid);
    }

    pub(super) fn adjust_performance_tempo(&mut self, delta: f32, cx: &mut Context<Self>) {
        if !self.performance.active {
            cx.propagate();
            return;
        }
        let side = self.performance.target;
        if self.performance.following(side) {
            return;
        }
        let range = self.performance.tempo_limit(side);
        let channel = &mut self.performance.channels[side as usize];
        if channel.loaded.is_some() {
            channel.tempo = (channel.tempo + delta).clamp(-range, range);
            self.performance.update_speed(side);
            cx.notify();
        }
    }

    pub(super) fn switch_performance(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.performance.active != enabled {
            self.stop_library_audition();
            self.close_deck_grid();
            self.set_grid_metronome(WaveDeck::Preview, 0);
            self.cue_banks.playback_generation = self.cue_banks.playback_generation.wrapping_add(1);
            self.wave_pointer = None;
            if self.performance.active {
                #[cfg(target_os = "macos")]
                {
                    self.pause_midi(cx);
                    self.midi.stop_feedback();
                }
                self.stop_recording();
                self.performance.park();
                self.performance.pad_edit = None;
            } else {
                self.transport.park();
            }
            self.performance.cancel_interaction();
            self.performance.active = enabled;
            self.table_focus.focus(window);
            cx.notify();
        }
    }

    pub(super) fn load_performance(&mut self, side: Side, cx: &mut Context<Self>) {
        self.load_performance_track(side, self.selected_track(), cx);
    }

    pub(super) fn load_dropped_performance_track(
        &mut self,
        side: Side,
        track: TrackRow,
        cx: &mut Context<Self>,
    ) {
        if !self.performance.channels[side as usize].allow_load() {
            cx.notify();
            return;
        }
        self.load_performance_track(side, Some(track), cx);
    }

    pub(super) fn load_performance_track(
        &mut self,
        side: Side,
        track: Option<TrackRow>,
        cx: &mut Context<Self>,
    ) {
        self.performance.handoff_automix();
        self.load_performance_track_at(side, track, None, cx);
    }

    fn load_performance_track_at(
        &mut self,
        side: Side,
        track: Option<TrackRow>,
        point: Option<CueBankPoint>,
        cx: &mut Context<Self>,
    ) {
        if !self.performance.active || !self.performance.layout.enables(side) {
            return;
        }
        let recall = point.map(|point| (point, self.cue_banks.playback_generation));
        self.performance.select_deck(side);
        let Some(track) = track else {
            cx.notify();
            return;
        };
        let channel = &mut self.performance.channels[side as usize];
        if !channel.allow_load() {
            cx.notify();
            return;
        }
        channel.load = None;
        channel.error = None;
        match &track.media {
            Media::Fixture(tone) => {
                let audio = PreviewAudio::fixture(*tone);
                self.accept_performance(side, track, audio, None, cx);
            }
            Media::Sample => channel.error = Some("Load samples from the sampler".into()),
            Media::Unavailable { reason, location } => {
                channel.error = Some(format!("{reason} · {location}"));
            }
            Media::Local(path) => {
                let path = path.clone();
                let catalog = self.library.path.clone();
                let track_id = track.id;
                let key = track.key;
                let task = cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let audio = PreviewAudio::from_file(&path)?;
                            let prep = match track_id {
                                TrackId::Catalog(id) => {
                                    catalog_track_preparation(&catalog, id).map(Some)
                                }
                                TrackId::Fixture(_) | TrackId::Sample(_) => Ok(None),
                            };
                            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((audio, prep))
                        })
                        .await;
                    let _ = view.update(cx, |deck, cx| {
                        let channel = &mut deck.performance.channels[side as usize];
                        if channel
                            .load
                            .as_ref()
                            .is_none_or(|pending| pending.id != track_id)
                        {
                            return;
                        }
                        let Some(pending) = channel.load.take() else {
                            return;
                        };
                        if recall.is_some_and(|(_, generation)| {
                            generation != deck.cue_banks.playback_generation
                        }) {
                            cx.notify();
                            return;
                        }
                        let mut track = track;
                        track.key = pending.key;
                        match result {
                            Ok((audio, prep)) => match pending.preparation.map_or_else(
                                || prep.map(|preparation| preparation.map(sorted_preparation)),
                                |current| Ok(Some(current)),
                            ) {
                                Ok(prep) => {
                                    if deck.accept_performance(side, track, audio, prep, cx)
                                        && let Some((point, _)) = recall
                                    {
                                        deck.launch_performance_bank_point(side, point);
                                    }
                                }
                                Err(error) => {
                                    deck.performance.channels[side as usize].error =
                                        Some(format!("Could not read preparation: {error}"));
                                }
                            },
                            Err(error) => {
                                deck.performance.channels[side as usize].error =
                                    Some(format!("Could not decode {}: {error}", track.title));
                            }
                        }
                        cx.notify();
                    });
                });
                channel.load = Some(PendingLoad {
                    _task: task,
                    id: track_id,
                    preparation: None,
                    key,
                });
            }
        }
        cx.notify();
    }

    pub(super) fn performance_cue_bank_entry(&self) -> Option<CueBankEntry> {
        let channel = &self.performance.channels[self.performance.target as usize];
        let loaded = channel.loaded.as_ref().filter(|_| channel.load.is_none())?;
        capture_bank_entry(loaded, &channel.transport)
    }

    pub(super) fn recall_performance_bank_point(
        &mut self,
        track: TrackRow,
        point: CueBankPoint,
        cx: &mut Context<Self>,
    ) {
        self.performance.handoff_automix();
        let side = self.performance.target;
        let channel = &mut self.performance.channels[side as usize];
        if channel.load.is_some() {
            channel.error = Some("Wait for the deck to finish loading".into());
        } else if channel
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.track.id == track.id)
        {
            self.launch_performance_bank_point(side, point);
        } else {
            self.load_performance_track_at(side, Some(track), Some(point), cx);
        }
        cx.notify();
    }

    fn launch_performance_bank_point(&mut self, side: Side, point: CueBankPoint) {
        self.finish_wave_for(WaveDeck::Performance(side));
        let channel = &mut self.performance.channels[side as usize];
        if let Some(loaded) = channel.loaded.as_ref() {
            let result = play_bank_point(
                &mut channel.transport,
                &loaded.audio,
                &mut self.output,
                point,
            );
            if result.is_ok() {
                self.performance.output_error = None;
            }
            channel.error = result
                .err()
                .map(|error| format!("Could not play cue bank point: {error}"));
        }
    }

    fn accept_performance(
        &mut self,
        side: Side,
        mut track: TrackRow,
        audio: PreviewAudio,
        preparation: Option<Arc<TrackPreparation>>,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(updated) = self.browser.tracks.iter().find(|row| row.id == track.id) {
            track.update_metadata_from(updated);
        }
        track.artwork = self.request_track_artwork(track.id, cx);
        let cue_frame = self
            .preferences
            .auto_cue()
            .frame(&audio, preparation.as_deref());
        if self
            .performance
            .replace_track(side, track, audio, preparation)
        {
            let channel = &mut self.performance.channels[side as usize];
            channel.quantize = self.preferences.quantize_on_load();
            channel.cue.point = cue_frame;
            channel.transport.park_at_cue(cue_frame);
            self.recording.track_loaded(side as usize);
            self.clear_wave(WaveDeck::Performance(side));
            self.prepare_wave_colors_for(WaveDeck::Performance(side), cx);
            true
        } else {
            false
        }
    }

    pub(super) fn toggle_performance(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.performance.active || !self.performance.layout.enables(side) {
            return;
        }
        self.performance.handoff_automix();
        self.performance.select_deck(side);
        self.finish_wave_for(WaveDeck::Performance(side));
        let channel = &mut self.performance.channels[side as usize];
        if channel.load.is_some() && !channel.transport.is_playing() {
            cx.notify();
            return;
        }
        if channel.continue_cue_playback() {
            cx.notify();
            return;
        }
        if let Some(loaded) = &channel.loaded {
            let result = channel.transport.toggle(&loaded.audio, &mut self.output);
            if result.is_ok() {
                self.performance.output_error = None;
            }
            channel.error = result
                .err()
                .map(|error| format!("Playback failed: {error}"));
            self.performance.release_stopped_master();
        }
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub(super) fn apply_performance_midi(
        &mut self,
        action: super::midi::Action,
        value: f32,
        cx: &mut Context<Self>,
    ) {
        use super::midi::Action;

        if !self.performance.active
            || action
                .side()
                .is_some_and(|side| !self.performance.layout.enables(side))
        {
            return;
        }
        let fader = match action {
            Action::Play(side) => return self.toggle_performance(side, cx),
            Action::DeckCue(_) | Action::JogTouch(_) => return,
            Action::Load(side) => return self.load_performance(side, cx),
            Action::Browse(_) => return self.move_selection(value as isize, false, cx),
            Action::HotCue(side, slot) => {
                return self.trigger_performance_hot_pad(side, usize::from(slot), false, cx);
            }
            Action::MemoryCue(side, step) => return self.recall_memory_cue(side, step, cx),
            Action::ManualLoop(side, kind) => return self.apply_manual_loop(side, kind, cx),
            Action::ExitLoop(side) => return self.exit_performance_loop(side, cx),
            Action::Sync(side) => {
                self.performance.toggle_sync(side);
                cx.notify();
                return;
            }
            Action::Master(side) => {
                self.performance.select_master(side);
                cx.notify();
                return;
            }
            Action::SetPadMode(side, mode) => {
                return self.set_performance_pad_mode(side, mode, cx);
            }
            Action::ActivePad(side, slot) => {
                return self.trigger_performance_pad(side, usize::from(slot), cx);
            }
            Action::JogPlatter(side, _) => {
                let channel = &mut self.performance.channels[side as usize];
                if self.midi.jogging[side as usize]
                    && channel.load.is_none()
                    && let Some(loaded) = &channel.loaded
                {
                    let frame = midi_jog_frame(
                        channel.transport.frame(),
                        loaded.audio.frames,
                        loaded.audio.sample_rate.get(),
                        value as isize,
                        channel.transport.is_playing(),
                    );
                    channel.transport.move_wave(WaveMotion::Scratch, frame);
                    cx.notify();
                }
                return;
            }
            Action::Jog(side, _) => {
                if !self.midi.jogging[side as usize]
                    && self.performance.channels[side as usize].load.is_none()
                    && !self.waveform_grabbed(WaveDeck::Performance(side))
                    && self.performance.channels[side as usize].loaded.is_some()
                {
                    self.seek_performance_with(side, cx, |transport, audio| {
                        midi_jog_frame(
                            transport.frame(),
                            audio.frames,
                            audio.sample_rate.get(),
                            value as isize,
                            transport.is_playing(),
                        )
                    });
                }
                return;
            }
            Action::Gain(side) => Fader::Gain(side),
            Action::Tempo(side) => Fader::Tempo(side),
            Action::Crossfader => Fader::Crossfader,
        };
        if !self.output.route().is_external()
            || !matches!(fader, Fader::Gain(_) | Fader::Crossfader)
        {
            self.performance.set_fader(fader, value);
            cx.notify();
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn apply_midi_hold(
        &mut self,
        action: super::midi::Action,
        pressed: bool,
        cx: &mut Context<Self>,
    ) {
        use super::midi::Action;

        match action {
            Action::DeckCue(side) if pressed => self.press_deck_cue(side, cx),
            Action::DeckCue(side) => self.release_deck_cue(side, cx),
            Action::JogTouch(side) if pressed => self.press_midi_jog(side, cx),
            Action::JogTouch(side) if self.release_midi_jog(side) => cx.notify(),
            _ => (),
        }
    }

    #[cfg(target_os = "macos")]
    fn press_midi_jog(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.performance.active
            || !self.performance.layout.enables(side)
            || self.waveform_grabbed(WaveDeck::Performance(side))
            || self.performance.channels[side as usize].load.is_some()
            || self.performance.channels[side as usize].loaded.is_none()
        {
            return;
        }
        self.performance.select_deck(side);
        self.performance.release_bend();
        if let Some(state) = self.performance.wave_audio(side) {
            let frame = state.transport.frame();
            let result = state.transport.begin_wave(
                state.audio,
                &mut self.output,
                WaveMotion::Scratch,
                frame,
            );
            self.midi.jogging[side as usize] = result.is_ok();
            *state.error = result
                .err()
                .map(|error| format!("Jog audition failed: {error}"));
            cx.notify();
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn release_midi_jog(&mut self, side: Side) -> bool {
        if !std::mem::take(&mut self.midi.jogging[side as usize]) {
            return false;
        }
        self.performance.channels[side as usize]
            .transport
            .finish_wave();
        true
    }

    fn seek_performance(&mut self, side: Side, fraction: f32, cx: &mut Context<Self>) {
        self.seek_performance_with(side, cx, |_, audio| {
            super::audio::frame_at(fraction, audio.frames)
        });
    }

    fn seek_performance_with(
        &mut self,
        side: Side,
        cx: &mut Context<Self>,
        frame: impl FnOnce(&Transport, &PreviewAudio) -> usize,
    ) {
        if !self.performance.active || !self.performance.layout.enables(side) {
            return;
        }
        self.performance.handoff_automix();
        self.performance.select_deck(side);
        self.finish_wave_for(WaveDeck::Performance(side));
        let channel = &mut self.performance.channels[side as usize];
        channel.cancel_cue_preview();
        if let Some(loaded) = &channel.loaded {
            let target = frame(&channel.transport, &loaded.audio);
            channel.error = channel
                .transport
                .seek_frame(target, &loaded.audio, &mut self.output)
                .err()
                .map(|error| format!("Seek failed: {error}"));
            self.performance.release_stopped_master();
        }
        cx.notify();
    }

    pub(super) fn render_mode_bar(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let drag_region = |region: gpui::Div| {
            region.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
        };
        let mode_button = |id, glyph, label| {
            if compact {
                icon_button(id, glyph, label)
            } else {
                icon_label(id, glyph, label)
            }
        };
        div()
            .flex_none()
            .h(px(44.0))
            .flex()
            .items_center()
            .px_4()
            .gap_3()
            .child(drag_region(
                div()
                    .when(cfg!(target_os = "macos"), |brand| brand.pl(px(71.0)))
                    .h_full()
                    .flex_1()
                    .min_w(if cfg!(target_os = "macos") {
                        px(170.0)
                    } else {
                        px(98.0)
                    })
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(Icon::Wave, ACCENT))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Wavebox"),
                    ),
            ))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .p_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(WELL))
                    .child(
                        mode_button("preparation-mode", Icon::Sliders, "Preparation")
                            .h_7()
                            .when(!self.performance.active, |button| button.bg(rgb(SELECTED)))
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.switch_workspace(Workspace::Preparation, window, cx)
                            })),
                    )
                    .child(
                        mode_button("dual-player-mode", Icon::Wave, "Dual Player")
                            .h_7()
                            .when(self.performance.dual_player_active(), |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.switch_workspace(Workspace::DualPlayer, window, cx)
                            })),
                    )
                    .child(
                        mode_button("performance-mode", Icon::Mixer, "Performance")
                            .h_7()
                            .when(
                                self.performance.active && !self.performance.dual_player_active(),
                                |button| button.bg(rgb(SELECTED)),
                            )
                            .on_click(cx.listener(|deck, _, window, cx| {
                                deck.switch_workspace(Workspace::Performance, window, cx)
                            })),
                    ),
            )
            .child(self.cue_bank_toggle(cx))
            .child(
                icon_button("preferences", Icon::Sliders, "Preferences").on_click(
                    cx.listener(|deck, _, window, cx| deck.toggle_preferences(window, cx)),
                ),
            )
            .when(
                self.performance.active && !self.performance.dual_player_active(),
                |bar| {
                    let bar = bar.when(!self.output.route().is_external(), |bar| {
                        bar.child(self.render_automix_button(cx))
                    });
                    #[cfg(target_os = "macos")]
                    let bar = bar.child(self.render_ableton_link(cx));
                    bar
                },
            )
            .child(drag_region(
                div()
                    .flex_1()
                    .h_full()
                    .when(cfg!(target_os = "macos"), |spacer| spacer.pr(px(71.0))),
            ))
    }

    fn render_performance_views(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let performance = &self.performance;
        let wave_axis = performance.wave_axis;
        let (button_text, next_axis) = match wave_axis {
            WaveAxis::Horizontal => ("Horizontal waves", WaveAxis::Vertical),
            WaveAxis::Vertical => ("Vertical waves", WaveAxis::Horizontal),
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .child(
                header_button(
                    "performance-browser-view",
                    if performance.browse_view {
                        "Show decks"
                    } else {
                        "Browse"
                    },
                )
                .h_6()
                .text_xs()
                .when(performance.browse_view, |button| button.bg(rgb(SELECTED)))
                .on_click(cx.listener(|deck, _, _, cx| {
                    deck.finish_wave();
                    deck.performance.cancel_interaction();
                    deck.performance.browse_view = !deck.performance.browse_view;
                    if deck.performance.browse_view {
                        deck.close_deck_grid();
                    }
                    deck.save_performance_workspace();
                    cx.notify();
                })),
            )
            .when(!performance.browse_view, |row| {
                row.child(
                    header_button("performance-waveform-axis", button_text)
                        .h_6()
                        .text_xs()
                        .tooltip(|_, cx| {
                            cx.new(|_| {
                                ControlHint("Switch between horizontal and vertical waveforms")
                            })
                            .into()
                        })
                        .on_click(cx.listener(move |deck, _, _, cx| {
                            deck.finish_wave();
                            deck.performance.wave_axis = next_axis;
                            deck.save_performance_workspace();
                            cx.notify();
                        })),
                )
            })
            .when(self.output.route() != OutputRoute::ExternalTwo, |row| {
                row.child(self.render_deck_layout_controls(cx))
            })
            .when(
                performance.layout.four() && !performance.browse_view,
                |row| {
                    row.child(
                        header_button("performance-all-decks", "Deck details")
                            .h_6()
                            .text_xs()
                            .when(performance.all_deck_controls, |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.performance.cancel_interaction();
                                deck.performance.all_deck_controls =
                                    !deck.performance.all_deck_controls;
                                deck.save_performance_workspace();
                                cx.notify();
                            })),
                    )
                },
            )
            .when(!performance.browse_view, |row| {
                row.children(self.workspace_panel_buttons(cx))
                    .child(self.fx_units_toggle(cx))
            })
            .when(
                performance.layout.four() && !performance.browse_view,
                |row| {
                    let side = self
                        .editor
                        .grid_tools
                        .live_side
                        .unwrap_or(performance.target);
                    row.child(self.deck_grid_button(side, format!("Grid {}", side.label()), cx))
                },
            )
            .child(self.wave_color_controls(cx))
            .when_some(performance.workspace_error.clone(), |row, error| {
                row.child(div().text_xs().text_color(rgb(WARNING)).child(error))
            })
    }

    fn render_browse_decks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().gap_2().px_3().py_1().children(
            self.performance
                .available_decks()
                .iter()
                .copied()
                .map(|side| {
                    let channel = &self.performance.channels[side as usize];
                    let playing = channel.transport.is_playing();
                    let title = channel
                        .loaded
                        .as_ref()
                        .map_or("Empty", |loaded| &loaded.track.title);
                    let deck = div()
                        .id(("browse-deck", side as usize))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .h_8()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    header_button("target", side.label())
                                        .size(px(24.0))
                                        .px_0()
                                        .text_xs()
                                        .when(self.performance.target == side, |button| {
                                            button.bg(rgb(SELECTED))
                                        })
                                        .on_click(cx.listener(move |deck, _, _, cx| {
                                            deck.performance.select_deck(side);
                                            cx.notify();
                                        })),
                                )
                                .child(play_button("play", playing).on_click(cx.listener(
                                    move |deck, _, _, cx| deck.toggle_performance(side, cx),
                                )))
                                .child(self.deck_cue_button(
                                    side,
                                    channel.loaded.is_some() && channel.load.is_none(),
                                    cx,
                                ))
                                .child(
                                    icon_button("load", Icon::Load, "Load selected track")
                                        .w_7()
                                        .on_click(cx.listener(move |deck, _, _, cx| {
                                            deck.load_performance(side, cx)
                                        })),
                                )
                                .child(self.instant_doubles_button(side, cx))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .text_xs()
                                        .child(title.to_owned()),
                                ),
                        )
                        .child(self.render_compact_deck_status(side))
                        .child(self.render_deck_overview(side, cx));
                    self.deck_drop_target(deck, side, playing, cx)
                }),
        )
    }

    fn render_compact_deck_status(&self, side: Side) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let row = div().h_4().truncate().text_xs().text_color(rgb(MUTED));
        if let Some(error) = channel.error.as_deref() {
            return row.text_color(rgb(WARNING)).child(error.to_owned());
        }
        row.when_some(channel.loaded.as_ref(), |status, loaded| {
            let frame = channel.transport.frame();
            let time = loaded.audio.duration_at(frame);
            let left = loaded
                .audio
                .duration_at(loaded.audio.frames.saturating_sub(frame));
            let tempo = loaded
                .preparation
                .as_deref()
                .and_then(|prep| bpm_at(&prep.grid, time.as_micros() as i64))
                .or(loaded.track.bpm)
                .map(|bpm| format!("{:.1}", bpm * f64::from(self.performance.speed(side))));
            status
                .flex()
                .items_center()
                .gap_1p5()
                .font_family("Menlo")
                .child(format!("{} −{}", clock(time, false), clock(left, false)))
                .children(tempo)
                .children(
                    self.performance
                        .sounding_key(side)
                        .map(|key| key.to_string()),
                )
                .children(self.performance.hot_cue_countdown(side))
                .when(channel.transport.loop_frames().is_some(), |status| {
                    status.child(div().text_color(rgb(ACCENT)).child("LOOP"))
                })
        })
    }

    pub(super) fn render_performance(
        &self,
        waveform_height: Pixels,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let performance = &self.performance;
        let [left, right] = performance.shown_decks();
        let four_decks = performance.layout.four();
        let all_controls = four_decks && performance.all_deck_controls;
        let lane_height = if four_decks {
            waveform_height.min(px(22.0))
        } else {
            waveform_height
        };
        let compact = lane_height < px(30.0);
        let panel = div()
            .flex_none()
            .flex()
            .flex_col()
            .bg(glass())
            .child(self.render_performance_views(cx));
        if performance.browse_view {
            return panel
                .child(self.render_browse_decks(cx))
                .when(!self.output.route().is_external(), |panel| {
                    panel.child(self.render_automix_status())
                });
        }
        let axis = performance.wave_axis;
        let lanes = div()
            .flex()
            .px_3()
            .py_1p5()
            .gap_1()
            .bg(rgb(WELL))
            .when(axis == WaveAxis::Horizontal, |lanes| lanes.flex_col())
            .when(axis == WaveAxis::Vertical, |lanes| {
                lanes.h(if compact { px(94.0) } else { px(132.0) })
            })
            .when(axis == WaveAxis::Horizontal && four_decks, |lanes| {
                lanes.children([Side::MAIN, Side::EXTRA].map(|pair| {
                    div().flex().gap_2().children(pair.map(|side| {
                        div().flex_1().min_w_0().child(self.render_wave_lane(
                            side,
                            lane_height,
                            axis,
                            cx,
                        ))
                    }))
                }))
            })
            .when(axis == WaveAxis::Vertical || !four_decks, |lanes| {
                lanes.children(
                    performance
                        .available_decks()
                        .iter()
                        .copied()
                        .map(|side| self.render_wave_lane(side, lane_height, axis, cx)),
                )
            });
        let controls = div()
            .flex_none()
            .flex()
            .border_t_1()
            .border_color(rgb(LINE));
        let controls = if four_decks {
            controls
                .flex_col()
                .child(self.render_browse_decks(cx))
                .when_some(self.editor.grid_tools.live_side, |panel, side| {
                    panel.child(
                        div()
                            .px_3()
                            .py_1()
                            .child(self.render_grid_tools(WaveDeck::Performance(side), cx)),
                    )
                })
                .when(performance.workspace.mixer, |panel| {
                    panel.child(self.render_mixer_strips(performance.mixer_decks(), cx))
                })
                .when(all_controls, |panel| {
                    panel.child(
                        div()
                            .id("deck-detail-scroll")
                            .overflow_y_scroll()
                            .max_h((viewport_height - px(645.0)).max(px(102.0)))
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .child(self.render_channel(left, true, cx))
                                    .child(self.render_channel(right, true, cx)),
                            ),
                    )
                })
        } else {
            controls
                .child(self.render_channel(left, compact, cx))
                .when(performance.workspace.mixer, |panel| {
                    panel.child(self.render_mixer([left, right], cx))
                })
                .child(self.render_channel(right, compact, cx))
        };
        let panel = panel
            .when(performance.workspace.waveforms, |panel| panel.child(lanes))
            .child(controls)
            .when(!self.output.route().is_external(), |panel| {
                panel.child(self.render_automix_status())
            })
            .child(self.render_rehearsal(cx))
            .when(performance.fx_units.open, |panel| {
                panel.child(self.render_fx_units(cx))
            })
            .when(self.performance.sampler.open, |panel| {
                panel.child(self.render_sampler(cx))
            })
            .when(self.audio_settings.open, |panel| {
                panel.child(self.render_audio_settings(cx))
            });
        #[cfg(target_os = "macos")]
        let panel = panel.child(self.render_midi(cx));
        panel.when_some(self.performance.output_error.clone(), |panel, error| {
            panel.child(
                div()
                    .px_3()
                    .pb_1()
                    .text_xs()
                    .text_color(rgb(WARNING))
                    .child(error),
            )
        })
    }

    fn render_deck_overview(&self, side: Side, cx: &Context<Self>) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        self.full_track_waveform(
            WaveDeck::Performance(side),
            channel.loaded.as_ref(),
            &channel.transport,
            &channel.wave_colors,
            cx,
        )
    }

    fn render_wave_lane(
        &self,
        side: Side,
        height: Pixels,
        axis: WaveAxis,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let channel = &self.performance.channels[side as usize];
        let mut lane = div()
            .flex()
            .items_center()
            .gap_1()
            .when(axis == WaveAxis::Horizontal, |lane| lane.h(height).gap_2())
            .when(axis == WaveAxis::Vertical, |lane| {
                lane.flex_1().min_w_0().flex_col().h_full()
            })
            .child(
                div()
                    .w_4()
                    .text_xs()
                    .text_center()
                    .font_family("Menlo")
                    .text_color(rgb(if self.performance.target == side {
                        ACCENT
                    } else {
                        MUTED
                    }))
                    .child(side.label()),
            );
        let surface = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(axis == WaveAxis::Horizontal, |surface| surface.h_full())
            .when(axis == WaveAxis::Vertical, |surface| surface.w_full())
            .rounded_sm()
            .overflow_hidden()
            .bg(rgb(0x17171a));
        if let Some(loaded) = &channel.loaded {
            let audio = &loaded.audio;
            let center = audio.duration_at(channel.transport.frame()).as_secs_f64() * 1_000_000.0;
            let duration = audio.duration_at(audio.frames);
            let timeline = Timeline::new(
                center,
                duration.as_secs_f64() * 1_000_000.0,
                self.performance.speed(side),
                channel.wave_scale,
            );
            let motion = if channel.vinyl {
                WaveMotion::Scratch
            } else {
                WaveMotion::Scrub
            };
            let peaks = audio.waveform.clone();
            let appearance = channel
                .wave_colors
                .appearance(self.performance.wave_color_mode());
            let preparation = loaded.preparation.clone();
            let cue_point = channel.cue.point as f64 / audio.frames as f64;
            let active_loop = channel.transport.loop_frames().map(|range| {
                (
                    range.start as f64 / audio.frames as f64,
                    range.end as f64 / audio.frames as f64,
                )
            });
            let entity = cx.weak_entity();
            lane = lane.child(
                surface
                    .cursor_grab()
                    .when(
                        self.waveform_grabbed(WaveDeck::Performance(side)),
                        |surface| surface.cursor_grabbing(),
                    )
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let (grid, marks) =
                                    preparation.as_ref().map_or((&[][..], &[][..]), |prep| {
                                        (prep.grid.as_slice(), prep.marks.as_slice())
                                    });
                                let area = WaveArea::new(bounds, axis);
                                paint_timeline(window, area, timeline, &peaks, grid, &appearance);
                                if let Some(preparation) = &preparation {
                                    paint_censor_regions(
                                        area,
                                        &preparation.censor_regions,
                                        duration.as_micros(),
                                        timeline.track_range(),
                                        window,
                                    );
                                }
                                paint_marks(
                                    area,
                                    marks,
                                    duration.as_micros(),
                                    timeline.track_range(),
                                    active_loop,
                                    window,
                                );
                                let cue = timeline.track_range().screen_fraction(cue_point);
                                if (0.0..=1.0).contains(&cue) {
                                    let depth = area.cross_extent().min(px(7.0));
                                    window.paint_quad(fill(
                                        area.region(
                                            area.mark(cue),
                                            area.cross_extent() - depth,
                                            px(2.0),
                                            depth,
                                        ),
                                        rgb(ACCENT),
                                    ));
                                }
                                paint_playhead(window, area, 0.5);
                                bind_wave_pointer(
                                    window,
                                    entity,
                                    area,
                                    WaveDeck::Performance(side),
                                    timeline.track_range(),
                                    motion,
                                );
                            },
                        )
                        .size_full(),
                    ),
            );
        } else {
            lane = lane.child(surface);
        }
        lane
    }

    fn render_channel(
        &self,
        side: Side,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let target = self.performance.target == side;
        let loaded = channel.loaded.as_ref();
        let title = loaded.map_or("No track loaded", |loaded| &loaded.track.title);
        let artist = loaded
            .and_then(|loaded| loaded.track.artist.as_deref())
            .filter(|artist| !artist.is_empty());
        let key = self.performance.sounding_key(side);
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                header_button("choose-deck", side.label())
                    .size(px(26.0))
                    .px_0()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(rgb(if target { ACCENT } else { MUTED }))
                    .when(target, |button| button.bg(rgb(SELECTED)))
                    .tooltip(move |_, cx| cx.new(|_| ControlHint(side.deck())).into())
                    .on_click(cx.listener(move |deck, _, window, cx| {
                        deck.performance.select_deck(side);
                        deck.table_focus.focus(window);
                        cx.notify();
                    })),
            )
            .when_some(
                loaded.and_then(|loaded| loaded.track.artwork()),
                |title, cover| title.child(artwork_thumbnail(cover, 24.0)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title.to_owned()),
                    )
                    .when(artist.is_some() || key.is_some(), |column| {
                        column.child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap_1()
                                .text_xs()
                                .when_some(artist, |metadata, artist| {
                                    metadata.child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(rgb(MUTED))
                                            .child(artist.to_owned()),
                                    )
                                })
                                .when_some(key, |metadata, key| {
                                    metadata.child(
                                        div()
                                            .flex_none()
                                            .font_family("Menlo")
                                            .text_color(rgb(ACCENT))
                                            .child(key.to_string()),
                                    )
                                }),
                        )
                    }),
            );
        let panel = div()
            .id(side.deck())
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .when(compact, |panel| panel.gap(px(2.0)).py_1())
            .px_3()
            .when(!compact, |panel| panel.py_2());
        let panel = self.deck_drop_target(panel, side, channel.transport.is_playing(), cx);
        let Some(loaded) = loaded else {
            return panel
                .child(title.h(px(36.0)))
                .when(
                    !self.performance.layout.four() || self.performance.dual_player_active(),
                    |panel| panel.child(self.render_deck_overview(side, cx)),
                )
                .when_some(
                    channel
                        .error
                        .as_deref()
                        .or(channel.load.is_some().then_some("Loading track…")),
                    |panel, status| {
                        panel.child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(status.to_owned()),
                        )
                    },
                );
        };
        let playing = channel.transport.is_playing();
        let following = self.performance.following(side);
        let editing_grid =
            !self.performance.layout.four() && self.editor.grid_tools.live_side == Some(side);
        let key_locked = channel.transport.key_locked();
        let reverse = channel.transport.reversing();
        let speed = self.performance.speed(side);
        let tempo = if following {
            speed - 1.0
        } else {
            channel.tempo
        };
        let can_play = channel.load.is_none() || playing;
        let audio = &loaded.audio;
        let position = audio.duration_at(channel.transport.frame());
        let bpm = loaded
            .preparation
            .as_ref()
            .and_then(|prep| bpm_at(&prep.grid, position.as_micros() as i64))
            .or(loaded.track.bpm)
            .map(|bpm| bpm * f64::from(speed));
        let title = title.h(px(36.0)).child(
            div()
                .flex_none()
                .flex()
                .items_baseline()
                .gap_1()
                .font_family("Menlo")
                .child(
                    div()
                        .text_base()
                        .text_color(rgb(ACCENT))
                        .child(bpm.map_or_else(|| "—".to_owned(), |bpm| format!("{bpm:.2}"))),
                )
                .child(div().text_xs().text_color(rgb(MUTED)).child("BPM")),
        );

        panel
            .child(title)
            .when(
                !self.performance.layout.four() || self.performance.dual_player_active(),
                |panel| panel.child(self.render_deck_overview(side, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        play_button("play-deck", playing)
                            .when(!can_play, |button| button.opacity(0.5))
                            .on_click(
                                cx.listener(move |deck, _, _, cx| {
                                    deck.toggle_performance(side, cx)
                                }),
                            ),
                    )
                    .child(self.deck_cue_button(side, can_play, cx))
                    .child(self.instant_doubles_button(side, cx))
                    .child(
                        icon_button("start-deck", Icon::Start, "Go to start")
                            .w_7()
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.seek_performance(side, 0.0, cx)
                            })),
                    )
                    .child(
                        icon_button("vinyl-mode", Icon::Disc, "Vinyl mode")
                            .w_7()
                            .when(channel.vinyl, |button| {
                                button.bg(rgb(SELECTED)).border_1().border_color(rgb(MUTED))
                            })
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.finish_wave_for(WaveDeck::Performance(side));
                                let channel = &mut deck.performance.channels[side as usize];
                                channel.vinyl = !channel.vinyl;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .text_xs()
                            .font_family("Menlo")
                            .child(div().truncate().child(format!(
                                "{} / {}",
                                clock(position, true),
                                clock(audio.duration_at(audio.frames), false)
                            )))
                            .children(
                                self.performance.hot_cue_countdown(side).map(|count| {
                                    div().truncate().text_color(rgb(MUTED)).child(count)
                                }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .when(following, |label| label.opacity(0.6))
                            .child(format!("Tempo {:+.2}%", tempo * 100.0)),
                    )
                    .child(self.tempo_range_button(side, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(following, |slider| slider.opacity(0.6))
                            .child(
                                self.mixer_slider(
                                    Fader::Tempo(side),
                                    ((tempo / self.performance.tempo_limit(side) + 1.0) / 2.0)
                                        .clamp(0.0, 1.0),
                                    cx,
                                ),
                            ),
                    )
                    .child(
                        icon_button("reset-tempo", Icon::Reset, "Reset tempo")
                            .w_6()
                            .h_6()
                            .when(following, |button| button.opacity(0.6).cursor_default())
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                if deck.performance.active {
                                    deck.performance.reset_tempo(side);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(self.render_motion_controls(side, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(self.render_sync_controls(side, cx))
                    .child(
                        header_button("key-lock", "Key Lock")
                            .h_6()
                            .px_1()
                            .text_xs()
                            .when(key_locked, |button| button.bg(rgb(SELECTED)))
                            .when(reverse, |button| {
                                button.opacity(0.45).cursor_default().tooltip(|_, cx| {
                                    cx.new(|_| {
                                        ControlHint("Key Lock is available in forward playback")
                                    })
                                    .into()
                                })
                            })
                            .when(!reverse, |button| {
                                button.on_click(cx.listener(move |deck, _, window, cx| {
                                    deck.table_focus.focus(window);
                                    deck.performance.target = side;
                                    let transport =
                                        &mut deck.performance.channels[side as usize].transport;
                                    transport.set_key_lock(!transport.key_locked());
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(MUTED)).child("Bend"))
                    .child(self.bend_button(side, Bend::Slower, cx))
                    .child(self.bend_button(side, Bend::Faster, cx))
                    .when(!self.performance.layout.four(), |row| {
                        row.child(self.deck_grid_button(side, "Grid", cx))
                    }),
            )
            .child(self.render_key_controls(side, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_1()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .when(editing_grid, |panel| {
                        panel.child(self.render_grid_tools(WaveDeck::Performance(side), cx))
                    })
                    .when(!editing_grid, |panel| {
                        panel.child(self.render_beat_controls(side, loaded, cx))
                    })
                    .child(self.render_performance_marks(side, loaded, cx)),
            )
            .when_some(
                channel
                    .error
                    .as_deref()
                    .or(channel.load.is_some().then_some("Loading new track…")),
                |panel, status| {
                    panel.child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(WARNING))
                            .child(status.to_owned()),
                    )
                },
            )
    }

    fn render_motion_controls(&self, side: Side, cx: &mut Context<Self>) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let enabled = channel.load.is_none();
        div()
            .flex()
            .items_center()
            .gap_1()
            .flex_none()
            .child(
                header_button("slip-mode", "Slip")
                    .h_6()
                    .px_1()
                    .text_xs()
                    .when(channel.transport.slip_enabled(), |button| {
                        button.bg(rgb(SELECTED))
                    })
                    .when(!enabled, |button| button.opacity(0.45).cursor_default())
                    .tooltip(|_, cx| {
                        cx.new(|_| {
                            ControlHint(
                                "Resume the underlying playhead after a loop, grab, or reverse",
                            )
                        })
                        .into()
                    })
                    .when(enabled, |button| {
                        button.on_click(cx.listener(move |deck, _, window, cx| {
                            deck.finish_wave_for(WaveDeck::Performance(side));
                            deck.table_focus.focus(window);
                            deck.performance.target = side;
                            let transport = &mut deck.performance.channels[side as usize].transport;
                            transport.set_slip(!transport.slip_enabled());
                            cx.notify();
                        }))
                    }),
            )
            .child(
                header_button("reverse-mode", "Rev")
                    .h_6()
                    .px_1()
                    .text_xs()
                    .when(channel.transport.reversing(), |button| {
                        button.bg(rgb(SELECTED))
                    })
                    .when(!enabled, |button| button.opacity(0.45).cursor_default())
                    .tooltip(|_, cx| {
                        cx.new(|_| {
                            ControlHint("Reverse playback · releases Beat Sync and Key Lock")
                        })
                        .into()
                    })
                    .when(enabled, |button| {
                        button.on_click(cx.listener(move |deck, _, window, cx| {
                            deck.finish_wave_for(WaveDeck::Performance(side));
                            deck.table_focus.focus(window);
                            deck.performance.toggle_reverse(side);
                            cx.notify();
                        }))
                    }),
            )
    }

    fn deck_grid_button(
        &self,
        side: Side,
        label: impl Into<gpui::SharedString>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editing = self.editor.grid_tools.live_side == Some(side);
        let loaded = self
            .grid_deck(WaveDeck::Performance(side))
            .is_some_and(|(loaded, _)| matches!(loaded.track.id, TrackId::Catalog(_)));
        header_button("show-deck-grid", label)
            .h_6()
            .px_1()
            .text_xs()
            .when(editing, |button| button.bg(rgb(SELECTED)))
            .when(!editing && !loaded, |button| {
                button.opacity(0.45).cursor_default()
            })
            .on_click(cx.listener(move |deck, _, _, cx| {
                if editing || loaded {
                    deck.toggle_deck_grid(side, cx);
                }
            }))
    }

    fn bend_button(&self, side: Side, direction: Bend, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, glyph, label) = match direction {
            Bend::Slower => ("bend-slower", Icon::Minus, "Hold to bend slower"),
            Bend::Faster => ("bend-faster", Icon::Plus, "Hold to bend faster"),
        };
        icon_button(id, glyph, label)
            .w_6()
            .h_6()
            .when(self.performance.following(side), |button| {
                button.opacity(0.6).cursor_default()
            })
            .when(
                self.performance.bending == Some((side, direction)),
                |button| button.bg(rgb(SELECTED)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |deck, _, _, cx| {
                    if deck.performance.active {
                        deck.performance.target = side;
                        deck.performance.bend(side, direction);
                        cx.notify();
                    }
                }),
            )
    }

    fn mixer_slider(&self, fader: Fader, value: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.weak_entity();
        let vertical = matches!(fader, Fader::Gain(_));
        let eq = matches!(fader, Fader::Eq(_, _) | Fader::Trim(_));
        let compact = eq
            || matches!(
                fader,
                Fader::EffectMix | Fader::Sampler | Fader::HeadphoneMix | Fader::HeadphoneLevel
            );
        div()
            .when(vertical, |slider| slider.cursor_ns_resize().h_full().w(px(24.0)))
            .when(!vertical, |slider| slider.cursor_ew_resize().h(px(if compact { 19.0 } else { 26.0 })).w_full())
            .child(canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let padding = if compact { px(4.0) } else { px(6.0) };
                    let center = bounds.center();
                    let left = bounds.left() + padding;
                    let top = bounds.top() + padding;
                    let width = (bounds.size.width - padding * 2.0).max(px(1.0));
                    let height = (bounds.size.height - padding * 2.0).max(px(1.0));
                    let position = move |pointer: gpui::Point<Pixels>| {
                        if vertical { 1.0 - (pointer.y - top) / height } else { (pointer.x - left) / width }
                    };
                    let (track, thumb) = if vertical {
                        (
                            Bounds::new(point(center.x - px(1.0), top), size(px(2.0), height)),
                            Bounds::new(
                                point(center.x - px(7.0), top + height * (1.0 - value) - px(3.0)),
                                size(px(14.0), px(6.0)),
                            ),
                        )
                    } else {
                        (
                            Bounds::new(point(left, center.y - px(1.0)), size(width, px(2.0))),
                            Bounds::new(
                                point(left + width * value - px(2.0), center.y - px(5.0)),
                                size(px(4.0), px(10.0)),
                            ),
                        )
                    };
                    window.paint_quad(fill(track, rgb(0x66666a)));
                    if eq {
                        window.paint_quad(fill(
                            Bounds::new(point(left + width / 2.0, center.y - px(3.0)), size(px(1.0), px(6.0))),
                            rgb(MUTED),
                        ));
                    }
                    window.paint_quad(fill(thumb, rgb(FOREGROUND)).corner_radii(px(1.0)));
                    let on_press = entity.clone();
                    let on_move = entity.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && bounds.contains(&event.position)
                        {
                            let _ = on_press.update(cx, |deck, cx| {
                                if deck.performance.active
                                    && !matches!(fader, Fader::Tempo(side) if deck.performance.following(side))
                                {
                                    deck.performance.drag = Some(MixerDrag::Slider(fader));
                                    deck.performance
                                        .set_fader(fader, position(event.position));
                                    cx.notify();
                                }
                            });
                        }
                    });
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.dragging() {
                            let _ = on_move.update(cx, |deck, cx| {
                                if deck.performance.drag == Some(MixerDrag::Slider(fader)) {
                                    deck.performance
                                        .set_fader(fader, position(event.position));
                                    cx.notify();
                                }
                            });
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            let _ = entity.update(cx, |deck, cx| {
                                if deck.performance.drag == Some(MixerDrag::Slider(fader)) {
                                    deck.performance
                                        .set_fader(fader, position(event.position));
                                    deck.performance.drag = None;
                                    cx.notify();
                                }
                            });
                        }
                    });
                },
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_channels_follow_the_active_deck_count() {
        let mut performance = Performance::default();
        assert_eq!(performance.mixer_decks(), &[Side::A, Side::B]);
        performance.set_four_decks(true);
        performance.select_deck(Side::D);
        assert_eq!(
            performance.mixer_decks(),
            &[Side::A, Side::B, Side::C, Side::D]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn playback_locks_audio_settings_until_the_deck_is_parked() {
        let mut performance = Performance::default();
        let (mut output, _master) =
            super::super::audio::AudioOutput::with_test_recording(rodio::nz!(2), rodio::nz!(8_000));
        let audio = PreviewAudio::fixture(220);
        assert!(!performance.audio_in_use());
        performance.channels[0]
            .transport
            .toggle(&audio, &mut output)
            .unwrap();
        assert!(performance.audio_in_use());
        performance.channels[0].transport.park();
        assert!(!performance.audio_in_use());
    }

    #[test]
    fn midi_jog_seeks_five_ms_per_step_and_keeps_playing_inside_the_track() {
        assert_eq!(midi_jog_frame(480, 10_000, 48_000, 2, true), 960);
        assert_eq!(midi_jog_frame(480, 10_000, 48_000, -3, true), 0);
        assert_eq!(midi_jog_frame(480, 600, 48_000, 1, true), 599);
        assert_eq!(midi_jog_frame(480, 600, 48_000, 1, false), 600);
    }

    #[test]
    fn playing_decks_reject_starting_or_finishing_a_load() {
        use rodio::nz;

        let mut performance = Performance::default();
        let a = crate::fixture::FIXTURE_TRACKS[0];
        let b = crate::fixture::FIXTURE_TRACKS[1];
        assert!(performance.replace_track(
            Side::A,
            TrackRow::fixture(a),
            PreviewAudio::fixture(a.tone_hz),
            None
        ));
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = super::super::audio::AudioOutput::with_test_mixer(mixer);
        let channel = &mut performance.channels[0];
        let loaded = channel.loaded.as_ref().unwrap();
        channel
            .transport
            .toggle(&loaded.audio, &mut output)
            .unwrap();
        assert_eq!(samples.by_ref().take(10).count(), 10);
        assert!(!channel.allow_load());

        // A decode that was already in flight can finish after the transport starts.
        assert!(!performance.replace_track(
            Side::A,
            TrackRow::fixture(b),
            PreviewAudio::fixture(b.tone_hz),
            None
        ));
        assert!(performance.replace_track(
            Side::B,
            TrackRow::fixture(b),
            PreviewAudio::fixture(b.tone_hz),
            None
        ));
        let channel = &mut performance.channels[0];
        assert!(channel.loaded.as_ref().unwrap().track.id == TrackId::Fixture(a.id));
        assert!(channel.transport.is_playing());
        assert_eq!(channel.transport.frame(), 10);
        channel.transport.park();
        assert!(channel.allow_load());
        assert!(performance.replace_track(
            Side::A,
            TrackRow::fixture(b),
            PreviewAudio::fixture(b.tone_hz),
            None
        ));
    }

    #[test]
    fn waveform_zoom_is_local_to_the_hovered_deck_and_clamped() {
        let mut performance = Performance::default();
        performance.zoom_wave(Side::B, 0.5);
        assert_eq!(performance.channels[0].wave_scale, 1.0);
        assert_eq!(performance.channels[1].wave_scale, 0.5);
        performance.zoom_wave(Side::B, 0.001);
        assert_eq!(performance.channels[1].wave_scale, 1.0 / 16.0);
        performance.zoom_wave(Side::B, 1_000.0);
        assert_eq!(performance.channels[1].wave_scale, 4.0);
    }

    #[test]
    fn preparation_updates_the_loaded_and_pending_deck_for_the_same_track() {
        let mut performance = Performance::default();
        let id = TrackId::Catalog(7);
        let mut track = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[0]);
        track.id = id;
        track.source_bpm = Some(118.25);
        performance.channels[0].loaded = Some(LoadedTrack {
            track,
            audio: PreviewAudio::fixture(110),
            preparation: None,
        });
        performance.channels[1].load = Some(PendingLoad {
            _task: Task::ready(()),
            id,
            preparation: None,
            key: None,
        });
        let saved = TrackPreparation {
            grid: vec![
                crate::GridAnchor {
                    start_us: 500_000,
                    bpm: 124.0,
                    meter: "4/4".into(),
                    beat: 2,
                },
                crate::GridAnchor {
                    start_us: 0,
                    bpm: 120.0,
                    meter: "4/4".into(),
                    beat: 1,
                },
            ],
            ..TrackPreparation::default()
        };
        performance.refresh_preparation(id, &saved);
        let loaded = performance.channels[0].loaded.as_ref().unwrap();
        let pending = performance.channels[1].load.as_ref().unwrap();
        assert_eq!(loaded.track.bpm, Some(120.0));
        assert_eq!(loaded.preparation, pending.preparation);
        performance.refresh_preparation(id, &TrackPreparation::default());
        let loaded = performance.channels[0].loaded.as_ref().unwrap();
        assert_eq!(loaded.track.bpm, Some(118.25));
    }

    #[test]
    fn crossfader_curves_preserve_defaults_and_apply_track_assignments() {
        use super::{CrossfaderAssignment, CrossfaderCurve};

        let mut performance = Performance::default();
        let gains =
            |performance: &Performance| Side::ALL.map(|side| performance.channel_gain(side));
        assert_eq!(gains(&performance), [0.5; 4]);
        performance.set_fader(Fader::Crossfader, 0.0);
        assert_eq!(gains(&performance), [1.0, 0.0, 1.0, 0.0]);
        performance.set_fader(Fader::Crossfader, 1.0);
        assert_eq!(gains(&performance), [0.0, 1.0, 0.0, 1.0]);

        performance.set_curve(CrossfaderCurve::EqualPower);
        performance.set_fader(Fader::Crossfader, 0.25);
        let [left, right, _, _] = gains(&performance);
        assert!((left - (std::f32::consts::PI * 0.125).cos()).abs() < 1e-6);
        assert!((left * left + right * right - 1.0).abs() < 1e-6);

        performance.set_curve(CrossfaderCurve::Cut);
        assert_eq!(gains(&performance), [1.0; 4]);
        performance.set_fader(Fader::Crossfader, 0.025);
        assert_eq!(gains(&performance), [1.0, 0.5, 1.0, 0.5]);
        performance.set_fader(Fader::Crossfader, 0.0);
        assert_eq!(gains(&performance), [1.0, 0.0, 1.0, 0.0]);
        performance.set_assignment(Side::A, CrossfaderAssignment::B);
        performance.set_assignment(Side::D, CrossfaderAssignment::Thru);
        performance.set_fader(Fader::Gain(Side::D), 0.25);
        assert_eq!(gains(&performance), [0.0, 0.0, 1.0, 0.25]);
    }

    #[test]
    fn auto_gain_levels_loaded_tracks_and_preserves_manual_trim() {
        use rodio::nz;

        let dir = tempfile::tempdir().unwrap();
        let audio = |name: &str, sample: f32| {
            let path = dir.path().join(name);
            let mut writer = hound::WavWriter::create(
                &path,
                hound::WavSpec {
                    channels: 2,
                    sample_rate: 48_000,
                    bits_per_sample: 32,
                    sample_format: hound::SampleFormat::Float,
                },
            )
            .unwrap();
            for _ in 0..4_800 {
                writer.write_sample(sample).unwrap();
                writer.write_sample(-sample).unwrap();
            }
            writer.finalize().unwrap();
            PreviewAudio::from_file(&path).unwrap()
        };
        let mut performance = Performance::default();
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(2), nz!(48_000));
        let mut output = super::super::audio::AudioOutput::with_test_mixer(mixer);
        let mut rendered = |frames: usize| {
            samples.by_ref().take((frames - 1) * 2).for_each(drop);
            [samples.next().unwrap(), samples.next().unwrap()]
        };
        let fixture = crate::fixture::FIXTURE_TRACKS[0];
        let expected = |frame: [f32; 2], level: f32| {
            assert!((frame[0] - level).abs() < 1e-6, "{frame:?} != {level}");
            assert!((frame[1] + level).abs() < 1e-6, "{frame:?} != -{level}");
        };

        performance.set_fader(Fader::Crossfader, 0.0);
        performance.set_fader(Fader::Gain(Side::A), 0.5);
        assert!(performance.replace_track(
            Side::A,
            TrackRow::fixture(fixture),
            audio("quiet.wav", 0.04),
            None,
        ));
        let channel = &mut performance.channels[0];
        channel
            .transport
            .toggle(&channel.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        expected(rendered(1), 0.02);

        performance.set_auto_gain(true);
        let [left, right] = rendered(300);
        assert!(left > 0.03 && left < 0.06 && (left + right).abs() < 1e-6);
        expected(rendered(400), 0.06294627);
        assert_eq!(performance.channels[0].transport.frame(), 701);
        performance.set_auto_gain(false);
        expected(rendered(700), 0.02);

        performance.set_auto_gain(true);
        performance.set_fader(Fader::Crossfader, 1.0);
        expected(rendered(300), 0.0);
        assert!(performance.replace_track(
            Side::B,
            TrackRow::fixture(fixture),
            audio("hot.wav", 0.7),
            None,
        ));
        let channel = &mut performance.channels[1];
        channel
            .transport
            .toggle(&channel.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        expected(rendered(1), 0.12589254);
        performance.set_auto_gain(false);
        expected(rendered(700), 0.7);
    }
}
