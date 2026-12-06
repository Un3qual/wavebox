mod sequence;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::{Future, poll_fn},
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::Poll,
    time::{Duration, Instant, SystemTime},
};

use gpui::{Context, IntoElement, MouseButton, Task, div, prelude::*, px, rgb};
use rodio::{Player, buffer::SamplesBuffer};

use crate::CensorRegion;
use crate::catalog::{
    Result, import_audio_sources,
    sampler::{
        BANK_COUNT, PAD_COUNT, PadAssignment, PadMix, PlaybackMode, SampleRegion, SampleTrack,
        assign, assign_empty, read_bank, read_track, set_mix, set_mode,
    },
};

use crate::desktop::dialog;

use super::{
    super::{
        ACCENT, LINE, MUTED, Media, SELECTED, WARNING, WELL,
        audio::{
            AudioOutput,
            sampler::{
                LoopTempo, decode_with_censor, export_loop_wav, play, play_synced_loop,
                scratch_audio,
            },
        },
        beatgrid::{BeatGrid, bpm_at},
        style::ControlHint,
        wave_pointer::WaveDeck,
    },
    Fader, LoadedTrack, PendingLoad, Performance, PreviewDeck, Side, TrackId, TrackRow,
    header_button,
};

#[derive(Clone)]
struct SampleOrigin {
    track_id: i64,
    region: Option<SampleRegion>,
    censor_regions: Arc<[CensorRegion]>,
}

impl SampleOrigin {
    fn changed(&self, id: i64, regions: Option<&[CensorRegion]>) -> bool {
        self.track_id == id && regions.is_none_or(|regions| self.censor_regions.as_ref() != regions)
    }
}

#[derive(Clone)]
struct Assignment {
    source: SampleOrigin,
    title: String,
    file: Option<(String, SystemTime, u64)>,
    mode: PlaybackMode,
    mix: PadMix,
    bpm: Option<f64>,
    clip: std::result::Result<SamplesBuffer, String>,
}

fn file_stamp(path: &str) -> Option<(SystemTime, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

fn decode_assignment(
    assignment: PadAssignment,
    track: Result<SampleTrack>,
    reuse: Option<&Assignment>,
) -> Assignment {
    let (title, file, bpm, censor_regions, clip) = match track {
        Ok((track, preparation)) => {
            let bpm = bpm_at(
                &preparation.grid,
                assignment.region.map_or(0, |region| region.start_us),
            )
            .or(track.bpm);
            let regions: Arc<[CensorRegion]> = preparation.censor_regions.into();
            let file = track.local_path.as_ref().and_then(|path| {
                let (modified, size) = file_stamp(path)?;
                Some((path.clone(), modified, size))
            });
            let clip = if let Some(clip) = reuse
                .filter(|decoded| {
                    decoded.source.track_id == assignment.track_id
                        && decoded.source.region == assignment.region
                        && decoded.source.censor_regions == regions
                        && file.is_some()
                        && file == decoded.file
                })
                .and_then(|decoded| decoded.clip.as_ref().ok())
            {
                Ok(clip.clone())
            } else {
                track
                    .local_path
                    .as_deref()
                    .ok_or_else(|| "Catalog track has no local audio".to_owned())
                    .and_then(|path| {
                        decode_with_censor(Path::new(path), assignment.region, &regions)
                            .map_err(|error| error.to_string())
                    })
            };
            (track.display_title().to_owned(), file, bpm, regions, clip)
        }
        Err(error) => (
            "Unavailable track".into(),
            None,
            None,
            Arc::default(),
            Err(error.to_string()),
        ),
    };
    Assignment {
        source: SampleOrigin {
            track_id: assignment.track_id,
            region: assignment.region,
            censor_regions,
        },
        title,
        file,
        mode: assignment.mode,
        mix: assignment.mix,
        bpm,
        clip,
    }
}

fn load_assignment(path: &Path, assignment: PadAssignment) -> Result<Assignment> {
    Ok(decode_assignment(
        assignment,
        Ok(read_track(path, assignment.track_id)?),
        None,
    ))
}

fn restore(
    path: &Path,
    bank: usize,
    only_pads: &[usize],
    reuse: &[(usize, Assignment)],
) -> Result<[Option<Assignment>; PAD_COUNT]> {
    let mut pads = read_bank(path, bank, only_pads)?;
    Ok(std::array::from_fn(|index| {
        let (assignment, track) = pads[index].take()?;
        let cached = reuse
            .iter()
            .find(|(pad, _)| *pad == index)
            .map(|(_, cached)| cached);
        Some(decode_assignment(assignment, track, cached))
    }))
}

struct BulkLoad {
    pads: Vec<(usize, Assignment)>,
    imported: bool,
    skipped: usize,
    overflow: usize,
}

fn add_to_sampler(
    catalog: &Path,
    bank: usize,
    capacity: usize,
    ids: Vec<i64>,
    files: Option<Vec<PathBuf>>,
) -> Result<BulkLoad> {
    let (mut ids, mut skipped, imported) = if let Some(files) = files {
        super::super::library::prepare_catalog(catalog)?;
        let (ids, skipped) = import_audio_sources(catalog, &files)?;
        let imported = !ids.is_empty();
        (ids, skipped, imported)
    } else {
        (ids, 0, false)
    };
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(*id));
    let mut assignments = Vec::new();
    let mut overflow = 0;
    for id in ids {
        if assignments.len() == capacity {
            overflow += 1;
            continue;
        }
        match load_assignment(catalog, PadAssignment::one_shot(id)) {
            Ok(assignment) if assignment.clip.is_ok() => assignments.push((id, assignment)),
            _ => skipped += 1,
        }
    }
    let ids = assignments.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let slots = assign_empty(catalog, bank, &ids)?;
    overflow += assignments.len() - slots.len();
    let mut assignments = assignments.into_iter().collect::<HashMap<_, _>>();
    let pads = slots
        .into_iter()
        .filter_map(|(slot, id)| Some((slot, assignments.remove(&id)?)))
        .collect();
    Ok(BulkLoad {
        pads,
        imported,
        skipped,
        overflow,
    })
}

#[derive(Default)]
struct Pad {
    assignment: Option<Assignment>,
    voice: Option<Player>,
    busy: bool,
    loading_track: Option<i64>,
    clock: Option<(f64, LoopTempo)>,
}

impl Pad {
    fn playing(&self) -> bool {
        self.voice.as_ref().is_some_and(|voice| !voice.empty())
    }

    fn mode(&self) -> PlaybackMode {
        self.assignment
            .as_ref()
            .map_or(PlaybackMode::OneShot, |assignment| assignment.mode)
    }

    fn mix(&self) -> PadMix {
        self.assignment
            .as_ref()
            .map_or_else(PadMix::default, |assignment| assignment.mix)
    }

    fn gain(&self) -> f32 {
        f32::from(self.mix().gain) * 0.01
    }

    fn stop(&mut self) -> bool {
        self.clock = None;
        if let Some(voice) = self.voice.take() {
            voice.stop();
            true
        } else {
            false
        }
    }

    fn trigger(
        &mut self,
        output: &mut AudioOutput,
        level: f32,
        clock: SampleClock,
    ) -> Result<bool> {
        let Some(Assignment {
            clip: Ok(clip),
            mode,
            mix,
            bpm,
            ..
        }) = &self.assignment
        else {
            return Ok(false);
        };
        if *mode == PlaybackMode::Loop && self.playing() {
            self.stop();
            return Ok(false);
        }
        let level = level * self.gain();
        let (voice, clock) = if *mode == PlaybackMode::Loop && mix.sync {
            let bpm = bpm
                .filter(|bpm| bpm.is_finite() && (20.0..=400.0).contains(bpm))
                .ok_or("Analyze or set the sample's BPM before syncing it")?;
            let speed = (clock.bpm / bpm) as f32;
            if !(0.25..=4.0).contains(&speed) {
                return Err("The sample tempo is out of range for Loop Sync".into());
            }
            let (voice, tempo) = play_synced_loop(clip, output, level, speed, clock.delay)?;
            (voice, Some((bpm, tempo)))
        } else {
            (play(clip, output, level, *mode)?, None)
        };
        self.stop();
        self.voice = Some(voice);
        self.clock = clock;
        Ok(true)
    }
}

#[derive(Clone, Copy)]
struct SampleClock {
    bpm: f64,
    delay: Duration,
}

impl Default for SampleClock {
    fn default() -> Self {
        Self {
            bpm: 120.0,
            delay: Duration::ZERO,
        }
    }
}

#[derive(Clone, Copy)]
enum PadEdit {
    Assignment(Option<PadAssignment>),
    Mode(PlaybackMode),
    Mix(PadMix),
}

#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub(super) struct TransitionSound {
    pub bank: usize,
    pub pad: usize,
}

type PreparedTransition = std::result::Result<Assignment, String>;

fn transition_from_bank(
    bank: &Result<[Option<Assignment>; PAD_COUNT]>,
    pad: usize,
) -> PreparedTransition {
    let pads = bank.as_ref().map_err(|error| error.to_string())?;
    pads.get(pad)
        .cloned()
        .flatten()
        .ok_or_else(|| "The configured sampler pad is empty or unavailable".into())
}

struct TransitionVoice {
    player: Player,
    gain: f32,
}

#[derive(Default)]
struct TransitionSlot {
    sound: Option<TransitionSound>,
    assignment: Option<PreparedTransition>,
    voice: Option<TransitionVoice>,
}

impl TransitionSlot {
    fn invalidate(&mut self) {
        self.assignment = None;
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(voice) = self.voice.take() {
            voice.player.stop();
        }
    }
}

pub(super) struct Sampler {
    pads: [Pad; PAD_COUNT],
    bank: usize,
    bank_generation: usize,
    load: Option<Task<()>>,
    load_generation: usize,
    next_sample_id: u64,
    scratch_origins: Vec<(TrackId, SampleOrigin)>,
    reload_censored_bank: bool,
    censor_edit: bool,
    sequence: sequence::Sequencer,
    transitions: [TransitionSlot; 2],
    level: f32,
    pub(super) open: bool,
    restored: bool,
    restoring: bool,
    bulk_loading: bool,
    exporting_loop: bool,
    message: Option<String>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            pads: Default::default(),
            bank: 0,
            bank_generation: 0,
            load: None,
            load_generation: 0,
            next_sample_id: 0,
            scratch_origins: Vec::new(),
            reload_censored_bank: false,
            censor_edit: false,
            sequence: sequence::Sequencer::default(),
            transitions: Default::default(),
            level: 0.5,
            open: false,
            restored: false,
            restoring: false,
            bulk_loading: false,
            exporting_loop: false,
            message: None,
        }
    }
}

impl Sampler {
    pub(super) fn uses_output(&self) -> bool {
        self.sequence.playing()
            || self.pads.iter().any(Pad::playing)
            || self
                .transitions
                .iter()
                .filter_map(|stage| stage.voice.as_ref())
                .any(|voice| !voice.player.empty())
    }

    fn transition_sound(&self, index: usize) -> Option<&Assignment> {
        let pad = self.pads.get(index)?;
        let assignment = pad.assignment.as_ref()?;
        (self.restored && !pad.busy && assignment.clip.is_ok()).then_some(assignment)
    }

    pub(super) fn transition_sound_label(
        &self,
        stage: usize,
        sound: Option<TransitionSound>,
    ) -> &str {
        match sound {
            None => "Off",
            Some(_) => match &self.transitions[stage].assignment {
                Some(Ok(assignment)) if assignment.clip.is_ok() => &assignment.title,
                Some(_) => "Unavailable",
                None => "Loading…",
            },
        }
    }

    pub(super) fn next_transition_sound(
        &self,
        sound: Option<TransitionSound>,
    ) -> Option<TransitionSound> {
        let start = sound
            .filter(|sound| sound.bank == self.bank)
            .map_or(0, |sound| sound.pad.saturating_add(1));
        (start..PAD_COUNT)
            .find(|&pad| self.transition_sound(pad).is_some())
            .map(|pad| TransitionSound {
                bank: self.bank,
                pad,
            })
    }

    fn trigger_transition_voice(
        &mut self,
        output: &mut AudioOutput,
        stage: usize,
        sound: TransitionSound,
    ) -> Result<()> {
        let stage = &mut self.transitions[stage];
        let sound = stage
            .assignment
            .as_ref()
            .filter(|_| stage.sound == Some(sound))
            .ok_or("The configured sample is still loading")?
            .as_ref()
            .map_err(|error| error.to_string())?;
        let gain = f32::from(sound.mix.gain) * 0.01;
        let clip = sound.clip.as_ref().map_err(|error| error.to_string())?;
        let player = play(clip, output, self.level * gain, PlaybackMode::OneShot)?;
        stage.stop();
        stage.voice = Some(TransitionVoice { player, gain });
        Ok(())
    }

    fn invalidate_transition_pad(&mut self, bank: usize, pad: usize) {
        let mut changed = false;
        for stage in &mut self.transitions {
            if stage.sound == Some(TransitionSound { bank, pad }) {
                stage.invalidate();
                changed = true;
            }
        }
        if changed {
            self.cancel_load();
        }
    }

    fn select_transitions(&mut self, sounds: [Option<TransitionSound>; 2]) {
        let mut changed = false;
        for (stage, sound) in self.transitions.iter_mut().zip(sounds) {
            if stage.sound != sound {
                stage.sound = sound;
                stage.invalidate();
                changed = true;
            }
        }
        if changed {
            self.cancel_load();
        }
    }

    fn cancel_load(&mut self) {
        self.load_generation = self.load_generation.wrapping_add(1);
        self.load = None;
    }

    fn can_load_bank(&self, bank: usize) -> bool {
        !self.censor_edit
            && !self.bulk_loading
            && bank < BANK_COUNT
            && (bank != self.bank || (!self.restored && !self.restoring))
            && self.pads.iter().all(|pad| !pad.busy)
    }

    fn bulk_capacity(&self) -> usize {
        if self.censor_edit
            || self.bulk_loading
            || !self.restored
            || self.pads.iter().any(|pad| pad.busy)
        {
            return 0;
        }
        self.pads
            .iter()
            .filter(|pad| pad.assignment.is_none())
            .count()
    }

    fn begin_bank_load(&mut self, bank: usize) -> Option<usize> {
        if !self.can_load_bank(bank) {
            return None;
        }
        self.park_bank();
        self.cancel_load();
        self.pads = Default::default();
        self.bank = bank;
        self.bank_generation = self.bank_generation.wrapping_add(1);
        self.restored = false;
        self.restoring = true;
        self.reload_censored_bank = false;
        self.message = None;
        Some(self.load_generation)
    }

    fn finish_sampler_load(
        &mut self,
        generation: usize,
        visible: bool,
        stages: [Option<usize>; 2],
        result: Result<[Option<Assignment>; PAD_COUNT]>,
    ) -> bool {
        if self.load_generation != generation {
            return false;
        }
        for (stage, pad) in self.transitions.iter_mut().zip(stages) {
            if let Some(pad) = pad {
                stage.assignment = Some(transition_from_bank(&result, pad));
            }
        }
        if visible {
            self.restoring = false;
            match result {
                Ok(assignments) => {
                    self.restored = true;
                    for (pad, assignment) in self.pads.iter_mut().zip(assignments) {
                        pad.assignment = assignment;
                    }
                }
                Err(error) => self.message = Some(format!("Could not read sampler bank: {error}")),
            }
        }
        true
    }

    fn invalidate_censor(&mut self, track_id: i64, regions: Option<&[CensorRegion]>) {
        self.cancel_load();
        for stage in &mut self.transitions {
            if stage.assignment.as_ref().is_some_and(|assigned| {
                assigned
                    .as_ref()
                    .is_ok_and(|assigned| assigned.source.changed(track_id, regions))
            }) {
                stage.invalidate();
            }
        }
        if self.restoring
            || self.bulk_loading
            || self.pads.iter().any(|pad| {
                pad.loading_track == Some(track_id)
                    || pad
                        .assignment
                        .as_ref()
                        .is_some_and(|assignment| assignment.source.changed(track_id, regions))
            })
        {
            self.park_bank();
            self.restored = false;
            self.restoring = false;
            self.reload_censored_bank = true;
        }
    }

    pub(super) fn park(&mut self) {
        self.park_bank();
        for stage in &mut self.transitions {
            stage.stop();
        }
    }

    fn park_bank(&mut self) {
        self.sequence.park();
        for pad in &mut self.pads {
            pad.stop();
        }
    }

    pub(super) fn release_gates(&mut self) -> bool {
        let mut released = false;
        for pad in &mut self.pads {
            if pad.mode() == PlaybackMode::Gate {
                released |= pad.stop();
            }
        }
        released
    }

    pub(super) fn follows_tempo(&self) -> bool {
        self.pads.iter().any(|pad| pad.clock.is_some())
    }

    pub(super) fn tick(&mut self, tempo: Option<f64>) -> bool {
        let mut changed = self.sequence.tick(Instant::now());
        for stage in &mut self.transitions {
            if stage
                .voice
                .as_ref()
                .is_some_and(|voice| voice.player.empty())
            {
                stage.voice = None;
                changed = true;
            }
        }
        for pad in &mut self.pads {
            if pad.voice.as_ref().is_some_and(Player::empty) {
                pad.voice = None;
                pad.clock = None;
                changed = true;
            }
            if let Some(tempo) = tempo
                && let Some((bpm, clock)) = &pad.clock
            {
                clock.set_speed((tempo / bpm) as f32);
            }
        }
        changed
    }

    pub(super) fn set_level(&mut self, level: f32) {
        self.level = level;
        self.sequence.set_level(level);
        for voice in self
            .transitions
            .iter()
            .filter_map(|stage| stage.voice.as_ref())
        {
            voice.player.set_volume(level * voice.gain);
        }
        for pad in &self.pads {
            if let Some(voice) = &pad.voice {
                voice.set_volume(level * pad.gain());
            }
        }
    }
}

impl TrackRow {
    fn sample(id: u64, title: &str) -> Self {
        Self {
            id: TrackId::Sample(id),
            title: format!("{title} · Sample"),
            artist: None,
            album: None,
            genre: None,
            comment: None,
            rating: None,
            color: None,
            my_tags: Vec::new(),
            bpm: None,
            source_bpm: None,
            key: None,
            date_added: None,
            media: Media::Sample,
        }
    }
}

impl Performance {
    pub(super) fn live_sampler_bpm(&self) -> Option<f64> {
        (self.sampler.follows_tempo()
            && self
                .channels
                .iter()
                .any(|channel| channel.deck.transport.is_playing()))
        .then(|| self.sampler_clock().bpm)
    }

    fn sampler_clock(&self) -> SampleClock {
        let side = self
            .sync_master
            .or_else(|| {
                [self.target]
                    .into_iter()
                    .chain(Side::ALL)
                    .find(|&side| self.channels[side as usize].deck.transport.is_playing())
            })
            .unwrap_or(self.target);
        let channel = &self.channels[side as usize];
        let Some(loaded) = &channel.deck.loaded else {
            return SampleClock::default();
        };
        let time_us = loaded
            .audio
            .duration_at(channel.deck.transport.frame())
            .as_secs_f64()
            * 1_000_000.0;
        let grid = super::beats::grid(loaded);
        let speed = f64::from(self.speed(side));
        let mut clock = SampleClock::default();
        if let Some(bpm) = bpm_at(grid, time_us.round() as i64)
            .or(loaded.track.bpm)
            .map(|bpm| bpm * speed)
            .filter(|bpm| bpm.is_finite() && (20.0..=400.0).contains(bpm))
        {
            clock.bpm = bpm;
        }
        if channel.deck.transport.is_playing()
            && !channel.deck.transport.reversing()
            && let Some(next) = BeatGrid(grid).next(time_us)
        {
            clock.delay =
                Duration::from_secs_f64(((next - time_us) / (speed * 1_000_000.0)).clamp(0.0, 3.0));
        }
        clock
    }

    fn scratch_clip(
        &self,
        side: Side,
        index: usize,
    ) -> Option<(&SampleOrigin, &str, &SamplesBuffer)> {
        let channel = &self.channels[side as usize];
        if !self.active
            || !self.layout.enables(side)
            || channel.deck.load.is_some()
            || channel.deck.transport.is_playing()
        {
            return None;
        }
        let pad = self.sampler.pads.get(index)?;
        if !self.sampler.restored || pad.busy {
            return None;
        }
        let assignment = pad.assignment.as_ref()?;
        Some((
            &assignment.source,
            &assignment.title,
            assignment.clip.as_ref().ok()?,
        ))
    }

    fn remember_scratch_source(&mut self, id: TrackId, origin: SampleOrigin) {
        self.sampler.scratch_origins.retain(|(id, _)| {
            self.channels.iter().any(|channel| {
                channel
                    .deck
                    .loaded
                    .as_ref()
                    .is_some_and(|loaded| loaded.track.id == *id)
                    || channel
                        .deck
                        .load
                        .as_ref()
                        .is_some_and(|pending| pending.id == *id)
            })
        });
        self.sampler.scratch_origins.push((id, origin));
    }

    fn discard_stale_scratch(
        &mut self,
        track_id: i64,
        regions: Option<&[CensorRegion]>,
    ) -> [bool; Side::ALL.len()] {
        let mut stale = Vec::new();
        self.sampler.scratch_origins.retain(|(id, origin)| {
            if origin.changed(track_id, regions) {
                stale.push(*id);
                false
            } else {
                true
            }
        });
        std::array::from_fn(|side| {
            let channel = &mut self.channels[side];
            let loaded = channel
                .deck
                .loaded
                .as_ref()
                .is_some_and(|loaded| stale.contains(&loaded.track.id));
            let loading = channel
                .deck
                .load
                .as_ref()
                .is_some_and(|pending| stale.contains(&pending.id));
            if loading {
                channel.deck.load = None;
            }
            if loaded {
                channel.deck.transport.reset();
                channel.deck.loaded = None;
                channel.slice_hold = None;
            }
            if loaded || loading {
                channel.deck.error =
                    Some("Active Censor changed. Load the sample from its pad again.".into());
            }
            loaded
        })
    }
}

impl PreviewDeck {
    pub(super) fn play_transition_sound(
        &mut self,
        stage: usize,
        sound: Option<TransitionSound>,
    ) -> Result<()> {
        let Some(sound) = sound else { return Ok(()) };
        if self.output.route().is_external() {
            return Err("Transition sounds require internal mixing".into());
        }
        self.performance
            .sampler
            .trigger_transition_voice(&mut self.output, stage, sound)
    }

    pub(in crate::desktop) fn invalidate_sampler_censor(
        &mut self,
        track_id: i64,
        regions: Option<&[CensorRegion]>,
    ) {
        self.performance
            .sampler
            .invalidate_censor(track_id, regions);
        for (side, discarded) in Side::ALL
            .into_iter()
            .zip(self.performance.discard_stale_scratch(track_id, regions))
        {
            if discarded {
                self.clear_wave(WaveDeck::Performance(side));
            }
        }
    }

    pub(in crate::desktop) fn begin_sampler_censor_edit(
        &mut self,
        track_id: i64,
        regions: &[CensorRegion],
    ) {
        self.performance.sampler.censor_edit = true;
        self.invalidate_sampler_censor(track_id, Some(regions));
    }

    pub(in crate::desktop) fn finish_sampler_censor_edit(&mut self) {
        self.performance.sampler.censor_edit = false;
    }

    pub(in crate::desktop) fn reload_censored_sampler(&mut self, cx: &mut Context<Self>) {
        if self.performance.sampler.reload_censored_bank {
            self.load_sampler_bank(self.performance.sampler.bank, cx);
        }
        self.prepare_transition_sounds(cx);
    }

    fn load_sample_scratch(&mut self, side: Side, index: usize, cx: &mut Context<Self>) {
        let Some((origin, title, clip)) = self.performance.scratch_clip(side, index) else {
            return;
        };
        let track = TrackRow::sample(self.performance.sampler.next_sample_id, title);
        let clip = clip.clone();
        let origin = origin.clone();
        let next_id = &mut self.performance.sampler.next_sample_id;
        *next_id = next_id.wrapping_add(1);

        self.performance.handoff_automix();
        self.finish_wave_for(WaveDeck::Performance(side));
        let id = track.id;
        self.performance.remember_scratch_source(id, origin.clone());
        let pending = PendingLoad::spawn(
            cx,
            id,
            move || scratch_audio(clip, origin.region, &origin.censor_regions),
            move |deck| Some(&mut deck.performance.channels[side as usize].deck.load),
            move |deck, _, audio, cx| {
                if deck.performance.active && deck.performance.layout.enables(side) {
                    match audio {
                        Ok(audio) => {
                            deck.accept_deck_track(
                                WaveDeck::Performance(side),
                                LoadedTrack {
                                    track,
                                    audio,
                                    preparation: None,
                                },
                                cx,
                            );
                        }
                        Err(error) => {
                            deck.performance.channels[side as usize].deck.error =
                                Some(format!("Could not prepare sample for Scratch: {error}"))
                        }
                    }
                }
            },
        );
        let channel = &mut self.performance.channels[side as usize];
        channel.deck.error = None;
        channel.deck.load = Some(pending);
        cx.notify();
    }

    fn toggle_sampler(&mut self, cx: &mut Context<Self>) {
        let sampler = &mut self.performance.sampler;
        sampler.open = !sampler.open;
        let bank = sampler.bank;
        if sampler.open {
            sampler.reload_censored_bank |= sampler.censor_edit;
            self.load_sampler_bank(bank, cx);
        } else {
            sampler.release_gates();
        }
        cx.notify();
    }

    pub(super) fn prepare_transition_sounds(&mut self, cx: &mut Context<Self>) {
        let sounds = self.performance.fx_units.transition_sounds();
        let sampler = &mut self.performance.sampler;
        sampler.select_transitions(sounds);
        if sampler.censor_edit || sampler.load.is_some() {
            return;
        }
        let visible = sampler.restoring.then_some(sampler.bank);
        let mut banks = BTreeMap::new();
        if let Some(bank) = visible {
            banks.insert((false, bank), [None; 2]);
        }
        for (index, sound) in sounds.into_iter().enumerate() {
            let Some(sound) = sound else { continue };
            if Some(sound.bank) != visible && sampler.transitions[index].assignment.is_some()
                || sound.bank == sampler.bank
                    && sampler.pads.get(sound.pad).is_some_and(|pad| pad.busy)
            {
                continue;
            }
            banks
                .entry((Some(sound.bank) != visible, sound.bank))
                .or_default()[index] = Some(sound.pad);
        }
        if banks.is_empty() {
            return;
        }
        let generation = sampler.load_generation;
        let mut jobs: Vec<_> = banks
            .into_iter()
            .map(|((only_transitions, bank), stages)| {
                let only_pads = stages
                    .into_iter()
                    .flatten()
                    .filter(|_| only_transitions)
                    .collect::<Vec<_>>();
                let mut reuse = sampler
                    .transitions
                    .iter()
                    .filter_map(|stage| {
                        let sound = stage.sound.filter(|sound| sound.bank == bank)?;
                        Some((sound.pad, stage.assignment.as_ref()?.as_ref().ok()?.clone()))
                    })
                    .collect::<Vec<_>>();
                if sampler.restored && sampler.bank == bank {
                    reuse.extend(only_pads.iter().filter_map(|&pad| {
                        Some((pad, sampler.pads.get(pad)?.assignment.as_ref()?.clone()))
                    }));
                }
                let catalog = self.library.path.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { restore(&catalog, bank, &only_pads, &reuse) });
                (!only_transitions, stages, task)
            })
            .collect();
        sampler.load = Some(cx.spawn(async move |view, cx| {
            while !jobs.is_empty() {
                let (index, result) = poll_fn(|cx| {
                    for (index, (_, _, task)) in jobs.iter_mut().enumerate() {
                        if let Poll::Ready(result) = Pin::new(task).poll(cx) {
                            return Poll::Ready((index, result));
                        }
                    }
                    Poll::Pending
                })
                .await;
                let (visible, stages, _) = jobs.swap_remove(index);
                let accepted = view.update(cx, |deck, cx| {
                    let accepted = deck
                        .performance
                        .sampler
                        .finish_sampler_load(generation, visible, stages, result);
                    if accepted {
                        cx.notify();
                    }
                    accepted
                });
                if !accepted.unwrap_or(false) {
                    return;
                }
            }
            let _ = view.update(cx, |deck, _| {
                let sampler = &mut deck.performance.sampler;
                if sampler.load_generation == generation {
                    sampler.load = None;
                }
            });
        }));
    }

    fn load_sampler_bank(&mut self, bank: usize, cx: &mut Context<Self>) {
        if self.performance.sampler.begin_bank_load(bank).is_some() {
            self.prepare_transition_sounds(cx);
            cx.notify();
        }
    }

    fn sampler_selection(&self) -> Option<i64> {
        match self.selected_track()? {
            TrackRow {
                id: TrackId::Catalog(id),
                media: Media::Local(_),
                ..
            } => Some(id),
            _ => None,
        }
    }

    fn sampler_selected_ids(&self) -> impl Iterator<Item = i64> + '_ {
        self.browser.selected_positions().filter_map(|position| {
            match self.browser.tracks.get(position)? {
                TrackRow {
                    id: TrackId::Catalog(id),
                    media: Media::Local(_),
                    ..
                } => Some(*id),
                _ => None,
            }
        })
    }

    fn bulk_sampler_pads(&mut self, import: bool, cx: &mut Context<Self>) {
        let capacity = self.performance.sampler.bulk_capacity();
        if capacity == 0 || (import && self.library.busy) {
            return;
        }
        let ids = if import {
            Vec::new()
        } else {
            self.sampler_selected_ids().collect()
        };
        if !import && ids.is_empty() {
            return;
        }
        let chooser = import.then(|| dialog::multiple(cx, "Import audio into the sampler"));
        if import {
            self.library.busy = true;
        }
        let sampler = &mut self.performance.sampler;
        let bank = sampler.bank;
        let generation = sampler.bank_generation;
        sampler.bulk_loading = true;
        sampler.message = Some(format!("Adding samples to Bank {}…", bank + 1));
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result: Result<Option<BulkLoad>> = async {
                let files = if let Some(chooser) = chooser {
                    match chooser.await? {
                        Some(paths) => Some(paths),
                        None => return Ok(None),
                    }
                } else {
                    None
                };
                cx.background_executor()
                        .spawn(async move {
                            add_to_sampler(&catalog, bank, capacity, ids, files).map(Some)
                        })
                        .await
            }
            .await;
            let _ = view.update(cx, |deck, cx| {
                if import {
                    deck.library.busy = false;
                }
                let sampler = &mut deck.performance.sampler;
                sampler.bulk_loading = false;
                let mut refresh_library = false;
                sampler.message = match result {
                    Ok(Some(result)) => {
                        refresh_library = result.imported;
                        let added = result.pads.len();
                        for (index, _) in &result.pads {
                            sampler.invalidate_transition_pad(bank, *index);
                        }
                        if sampler.bank_generation == generation && sampler.restored {
                            for (index, assignment) in result.pads {
                                sampler.pads[index].assignment = Some(assignment);
                            }
                            if added > 0 {
                                sampler.sequence.park();
                            }
                        }
                        let mut message = format!("Added {added} to Bank {}", bank + 1);
                        if result.skipped > 0 {
                            message.push_str(&format!(" · {} unreadable", result.skipped));
                        }
                        if result.overflow > 0 {
                            message.push_str(&format!(
                                " · {} exceeded available pads",
                                result.overflow
                            ));
                        }
                        Some(message)
                    }
                    Ok(None) => None,
                    Err(error) => Some(format!("Could not add samples: {error}")),
                };
                deck.reload_censored_sampler(cx);
                if refresh_library {
                    deck.refresh_sampler_import(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn export_sampler_loop(&mut self, index: usize, cx: &mut Context<Self>) {
        let sampler = &mut self.performance.sampler;
        if sampler.exporting_loop || !sampler.restored {
            return;
        }
        let Some(assignment) = sampler
            .pads
            .get(index)
            .and_then(|pad| pad.assignment.as_ref())
        else {
            return;
        };
        let Ok(clip) = &assignment.clip else { return };
        if assignment.source.region.is_none() {
            return;
        }
        let clip = clip.clone();
        let title = assignment.title.replace(['/', ':', '\\'], "-");
        let suggested = format!("{title} Loop.wav");
        let chooser = dialog::save(cx, &self.library.path, &suggested);
        sampler.exporting_loop = true;
        self.run_task(
            dialog::work(chooser, move |mut destination| {
                if !destination
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
                {
                    destination = destination.with_added_extension("wav");
                }
                export_loop_wav(clip, &destination)?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(destination)
            }),
            |deck, result, _| {
                let sampler = &mut deck.performance.sampler;
                sampler.exporting_loop = false;
                sampler.message = match result {
                    Ok(Some(path)) => Some(format!("Exported {}", path.display())),
                    Ok(None) => None,
                    Err(error) => Some(format!("Could not export loop WAV: {error}")),
                };
            },
            cx,
        );
    }

    fn sampler_loop_selection(&self) -> Option<PadAssignment> {
        let channel = &self.performance.channels[self.performance.target as usize];
        let loaded = channel.deck.ready_track()?;
        let (TrackId::Catalog(track_id), Media::Local(_)) = (loaded.track.id, &loaded.track.media)
        else {
            return None;
        };
        let range = channel.deck.transport.loop_frames()?;
        let time_at = |frame| i64::try_from(loaded.audio.duration_at(frame).as_micros()).ok();
        Some(PadAssignment {
            track_id,
            mode: PlaybackMode::Loop,
            region: Some(SampleRegion {
                start_us: time_at(range.start)?,
                end_us: time_at(range.end)?,
            }),
            mix: PadMix::default(),
        })
    }

    fn edit_sampler_pad(&mut self, index: usize, edit: PadEdit, cx: &mut Context<Self>) {
        let sampler = &mut self.performance.sampler;
        let bank = sampler.bank;
        let generation = sampler.bank_generation;
        let pad = &mut sampler.pads[index];
        if sampler.censor_edit || sampler.bulk_loading || !sampler.restored || pad.busy {
            return;
        }
        pad.busy = true;
        pad.loading_track = match edit {
            PadEdit::Assignment(Some(assignment)) => Some(assignment.track_id),
            _ => None,
        };
        if !matches!(edit, PadEdit::Mode(_)) {
            sampler.invalidate_transition_pad(bank, index);
        }
        sampler.message = None;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match edit {
                        PadEdit::Assignment(assignment) => {
                            let decoded = assignment
                                .map(|assignment| load_assignment(&catalog, assignment))
                                .transpose()?;
                            if let Some(ref decoded) = decoded {
                                decoded.clip.as_ref().map_err(|error| {
                                    format!("Could not decode {}: {error}", decoded.title)
                                })?;
                            }
                            assign(&catalog, bank, index, assignment)?;
                            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(decoded)
                        }
                        PadEdit::Mode(mode) => {
                            set_mode(&catalog, bank, index, mode)?;
                            Ok(None)
                        }
                        PadEdit::Mix(mix) => {
                            set_mix(&catalog, bank, index, mix)?;
                            Ok(None)
                        }
                    }
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let sampler = &mut deck.performance.sampler;
                if sampler.bank_generation != generation {
                    return;
                }
                let pad = &mut sampler.pads[index];
                pad.busy = false;
                pad.loading_track = None;
                match result {
                    Ok(assignment) => match edit {
                        PadEdit::Assignment(_) => {
                            pad.stop();
                            pad.assignment = assignment;
                            sampler.sequence.park();
                        }
                        PadEdit::Mode(mode) => {
                            pad.stop();
                            if let Some(assignment) = &mut pad.assignment {
                                assignment.mode = mode;
                            }
                        }
                        PadEdit::Mix(mix) => {
                            if let Some(assignment) = &mut pad.assignment {
                                assignment.mix = mix;
                            }
                            if let Some(voice) = &pad.voice {
                                voice.set_volume(sampler.level * pad.gain());
                            }
                            sampler.sequence.set_pad_gain(index, pad.gain());
                        }
                    },
                    Err(error) => {
                        sampler.message =
                            Some(format!("Could not update pad {}: {error}", index + 1))
                    }
                }
                deck.reload_censored_sampler(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn play_sampler_pad(&mut self, index: usize, cx: &mut Context<Self>) {
        let clock = self.performance.sampler_clock();
        let sampler = &mut self.performance.sampler;
        let pad = &mut sampler.pads[index];
        if !sampler.restored || pad.busy {
            return;
        }
        match pad.trigger(&mut self.output, sampler.level, clock) {
            Ok(started) => {
                if started {
                    sampler.sequence.hit(index, Instant::now());
                    self.performance.output_error = None;
                }
                sampler.message = None;
            }
            Err(error) => sampler.message = Some(format!("Sampler playback failed: {error}")),
        }
        cx.notify();
    }

    fn release_sampler_pad(&mut self, index: usize, cx: &mut Context<Self>) {
        let pad = &mut self.performance.sampler.pads[index];
        if pad.mode() == PlaybackMode::Gate && pad.stop() {
            cx.notify();
        }
    }

    pub(super) fn render_sampler_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sequence = &self.performance.sampler.sequence;
        let label = if sequence.playing() {
            "Sampler · Playing"
        } else if sequence.recording() {
            "Sampler · Recording"
        } else {
            "Sampler"
        };
        header_button("sampler-toggle", label)
            .h_6()
            .text_xs()
            .when(self.performance.sampler.open, |button| {
                button.bg(rgb(SELECTED))
            })
            .on_click(cx.listener(|deck, _, _, cx| deck.toggle_sampler(cx)))
    }

    pub(super) fn render_sampler(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sampler = &self.performance.sampler;
        let has_master = !self.output.route().is_external();
        let has_selection = self.sampler_selection().is_some();
        let has_loop = self.sampler_loop_selection().is_some();
        let bulk_ready = sampler.bulk_capacity() > 0;
        let message = if sampler.restoring {
            Some(format!("Loading Bank {}…", sampler.bank + 1))
        } else {
            sampler.message.clone()
        };
        let banks = div()
            .flex()
            .items_center()
            .gap_1()
            .children((0..BANK_COUNT).map(|bank| {
                let ready = sampler.can_load_bank(bank);
                header_button(("sampler-bank", bank), format!("Bank {}", bank + 1))
                    .h_6()
                    .px_1p5()
                    .text_xs()
                    .flex_none()
                    .when(sampler.bank == bank, |button| button.bg(rgb(SELECTED)))
                    .when(!ready && sampler.bank != bank, |button| {
                        button.opacity(0.45)
                    })
                    .when(ready, |button| {
                        button.on_click(cx.listener(move |deck, _, _, cx| {
                            deck.load_sampler_bank(bank, cx);
                        }))
                    })
            }));
        let controls = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(banks)
            .child(pad_button(
                "sampler-add-selection",
                "Add selected",
                "Fill empty pads in this bank with the selected local tracks",
                bulk_ready && self.sampler_selected_ids().next().is_some(),
                |deck, cx| deck.bulk_sampler_pads(false, cx),
                cx,
            ))
            .child(pad_button(
                "sampler-import-files",
                "Import audio…",
                "Import audio into the catalog and fill empty pads in this bank",
                bulk_ready && !self.library.busy,
                |deck, cx| deck.bulk_sampler_pads(true, cx),
                cx,
            ))
            .when(has_master, |row| {
                row.child(div().text_xs().text_color(rgb(MUTED)).child("Level"))
                    .child(div().w(px(76.0)).child(self.mixer_slider(
                        Fader::Sampler,
                        sampler.level,
                        cx,
                    )))
                    .child(
                        div()
                            .min_w(px(30.0))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{:.0}%", sampler.level * 100.0)),
                    )
                    .child(pad_button(
                        "sampler-stop-all",
                        "Stop all",
                        "Stop all sampler pads",
                        sampler.sequence.recording() || sampler.uses_output(),
                        |deck, cx| {
                            deck.performance.sampler.park();
                            cx.notify();
                        },
                        cx,
                    ))
            })
            .when(!has_master, |row| {
                row.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Load a sample onto a deck for external mixer playback"),
                )
            })
            .when_some(message, |row, message| {
                row.child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(WARNING))
                        .child(message),
                )
            });
        let pads = (0..PAD_COUNT / 4).map(|row| {
            div().flex_none().flex().gap_2().children(
                (row * 4..row * 4 + 4)
                    .map(|pad| self.render_sampler_pad(pad, has_selection, has_loop, cx)),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .child(controls)
            .child(
                div()
                    .id("sampler-scroll")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .children(pads),
            )
            .when(has_master, |panel| panel.child(self.render_sequence(cx)))
    }

    fn render_sampler_pad(
        &self,
        index: usize,
        has_selection: bool,
        has_loop: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let sampler = &self.performance.sampler;
        let pad = &sampler.pads[index];
        let assigned = pad.assignment.is_some();
        let ready = sampler.restored && !pad.busy;
        let editable = ready && !sampler.censor_edit && !sampler.bulk_loading;
        let playable = pad
            .assignment
            .as_ref()
            .is_some_and(|assignment| assignment.clip.is_ok());
        let captured = pad
            .assignment
            .as_ref()
            .is_some_and(|assignment| assignment.source.region.is_some());
        let target = self.performance.target;
        let scratch_ready = self.performance.scratch_clip(target, index).is_some();
        let name = match &pad.assignment {
            _ if pad.busy => "Loading…",
            Some(assignment) => assignment.title.as_str(),
            None => "Empty",
        };
        let mode = pad.mode();
        let mix = pad.mix();
        let (label, next, play_hint) = match mode {
            PlaybackMode::OneShot => (
                "One-shot",
                PlaybackMode::Gate,
                "Play the sample once. Click again to retrigger.",
            ),
            PlaybackMode::Gate => ("Gate", PlaybackMode::Loop, "Hold to play. Release to stop."),
            PlaybackMode::Loop => (
                "Loop",
                PlaybackMode::OneShot,
                "Click to start or stop repeating the sample.",
            ),
        };
        let has_master = !self.output.route().is_external();
        let can_play = playable && ready && has_master;
        let hint = if playable && !has_master {
            "Load this sample onto a deck to play it through the external mixer"
        } else if playable {
            play_hint
        } else if assigned {
            "Sample unavailable. Assign a local track to replace it."
        } else {
            "Select a local catalog track and choose Assign."
        };
        let play_button = header_button(("sample-play", index), format!("{} · {name}", index + 1))
            .flex_1()
            .min_w_0()
            .justify_start()
            .h_6()
            .px_2()
            .text_xs()
            .truncate()
            .when(pad.playing(), |button| {
                button.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
            })
            .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
            .when(!can_play, |button| button.opacity(0.45))
            .when(can_play && mode == PlaybackMode::Gate, |button| {
                button.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |deck, _, _, cx| deck.play_sampler_pad(index, cx)),
                )
            })
            .when(mode == PlaybackMode::Gate, |button| {
                button
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |deck, _, _, cx| {
                            deck.release_sampler_pad(index, cx);
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |deck, _, _, cx| {
                            deck.release_sampler_pad(index, cx);
                        }),
                    )
            })
            .when(can_play && mode != PlaybackMode::Gate, |button| {
                button.on_click(cx.listener(move |deck, _, _, cx| deck.play_sampler_pad(index, cx)))
            });
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(play_button)
                    .child(pad_button(
                        ("sample-assign", index),
                        "Assign",
                        "Assign the selected local catalog track",
                        editable && has_selection,
                        move |deck, cx| {
                            if let Some(track) = deck.sampler_selection() {
                                let assignment = PadAssignment::one_shot(track);
                                deck.edit_sampler_pad(
                                    index,
                                    PadEdit::Assignment(Some(assignment)),
                                    cx,
                                );
                            }
                        },
                        cx,
                    ))
                    .child(pad_button(
                        ("sample-clear", index),
                        "Clear",
                        "Remove this pad assignment",
                        editable && assigned,
                        move |deck, cx| deck.edit_sampler_pad(index, PadEdit::Assignment(None), cx),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(pad_button(
                        ("sample-mode", index),
                        label,
                        "Cycle the pad mode through One-shot, Gate, and Loop",
                        editable && assigned,
                        move |deck, cx| deck.edit_sampler_pad(index, PadEdit::Mode(next), cx),
                        cx,
                    ))
                    .when(captured, |row| row.child(pad_button(
                        ("sample-export", index),
                        "Export WAV…",
                        "Save this captured loop as a standalone WAV",
                        playable && ready && !sampler.exporting_loop,
                        move |deck, cx| deck.export_sampler_loop(index, cx),
                        cx,
                    )))
                    .child(pad_button(
                        ("sample-capture", index),
                        "Capture loop",
                        "Assign the active loop on the target deck, up to 10 seconds",
                        editable && has_loop,
                        move |deck, cx| {
                            if let Some(assignment) = deck.sampler_loop_selection() {
                                deck.edit_sampler_pad(
                                    index,
                                    PadEdit::Assignment(Some(assignment)),
                                    cx,
                                );
                            }
                        },
                        cx,
                    )),
            )
            .child(div().flex().flex_wrap().gap_1().child(pad_button(
                ("sample-scratch", index),
                format!("Scratch → {}", target.label()),
                "Load this sample into the selected idle deck and enable Vinyl mode",
                scratch_ready,
                move |deck, cx| deck.load_sample_scratch(target, index, cx),
                cx,
            )).child(pad_button(
                ("sample-gain", index), format!("{}%", mix.gain),
                "Adjust this slot's gain", editable && assigned,
                move |deck, cx| {
                    let gain = if mix.gain >= 150 { 0 } else { (mix.gain + 10).min(150) };
                    deck.edit_sampler_pad(index, PadEdit::Mix(PadMix { gain, ..mix }), cx);
                }, cx,
            )).when(mode == PlaybackMode::Loop, |row| row.child(pad_button(
                ("sample-sync", index), if mix.sync { "Synced" } else { "Sync" },
                "Launch loop at the next beat and change its playback speed to match the deck tempo",
                editable && assigned,
                move |deck, cx| deck.edit_sampler_pad(index, PadEdit::Mix(PadMix { sync: !mix.sync, ..mix }), cx), cx,
            ))))
    }
}

fn pad_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
    hint: &'static str,
    enabled: bool,
    on_click: impl Fn(&mut PreviewDeck, &mut Context<PreviewDeck>) + 'static,
    cx: &Context<PreviewDeck>,
) -> impl IntoElement {
    header_button(id, label)
        .h_6()
        .px_1p5()
        .flex_none()
        .text_xs()
        .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
        .when(!enabled, |button| button.opacity(0.45))
        .when(enabled, |button| {
            button.on_click(cx.listener(move |deck, _, _, cx| on_click(deck, cx)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{desktop::audio::WaveMotion, test_audio::write_wav};

    #[test]
    fn prepared_transition_sound_survives_a_sampler_bank_switch() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = directory.path().join("samples.sqlite");
        let path = directory.path().join("Rise.wav");
        let clip = SamplesBuffer::new(rodio::nz!(2), rodio::nz!(8_000), [0.5; 160]);
        export_loop_wav(clip, &path).unwrap();
        let bulk = add_to_sampler(&catalog, 2, 1, Vec::new(), Some(vec![path])).unwrap();
        assert_eq!(bulk.pads.len(), 1);
        let saved = TransitionSound { bank: 2, pad: 0 };
        let mut sampler = Sampler::default();
        sampler.select_transitions([Some(saved), None]);
        let load = || restore(&catalog, saved.bank, &[saved.pad], &[]);
        let stages = [Some(saved.pad), None];
        assert!(sampler.finish_sampler_load(sampler.load_generation, false, stages, load()));
        let (mut output, mut master) =
            AudioOutput::with_test_recording(rodio::nz!(2), rodio::nz!(8_000));
        sampler
            .trigger_transition_voice(&mut output, 0, saved)
            .unwrap();
        assert_eq!(master.by_ref().take(2).collect::<Vec<_>>(), [0.25; 2]);
        assert!(sampler.begin_bank_load(1).is_some());
        assert_eq!(master.by_ref().take(2).collect::<Vec<_>>(), [0.25; 2]);
        assert_eq!(sampler.transition_sound_label(0, Some(saved)), "Rise");
        let old_generation = sampler.load_generation;
        sampler.select_transitions([None, None]);
        sampler.select_transitions([Some(saved), None]);
        assert!(!sampler.finish_sampler_load(old_generation, false, stages, load()));
        assert_eq!(sampler.transition_sound_label(0, Some(saved)), "Loading…");
    }

    #[test]
    fn imported_audio_can_fire_as_independent_build_and_drop_sounds() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = directory.path().join("samples.sqlite");
        let build = directory.path().join("Rise.wav");
        let drop = directory.path().join("Drop.wav");
        write_wav(&build, 2, 8_000, [8192_i16; 160]).unwrap();
        write_wav(&drop, 2, 8_000, [16_384_i16; 160]).unwrap();
        let bulk =
            add_to_sampler(&catalog, 0, 2, Vec::new(), Some(vec![build.clone(), drop])).unwrap();
        assert!(bulk.imported);
        assert_eq!(bulk.skipped, 0);
        assert_eq!(bulk.overflow, 0);
        let tracks = crate::catalog_tracks(&catalog).unwrap();
        assert_eq!(tracks.len(), 2);
        let mut sampler = Sampler {
            restored: true,
            ..Sampler::default()
        };
        for (index, assignment) in bulk.pads {
            sampler.pads[index].assignment = Some(assignment);
        }
        let sounds = [
            TransitionSound { bank: 0, pad: 0 },
            TransitionSound { bank: 0, pad: 1 },
        ];
        sampler.select_transitions(sounds.map(Some));
        let reuse = sampler
            .pads
            .iter()
            .enumerate()
            .filter_map(|(pad, value)| Some((pad, value.assignment.as_ref()?.clone())))
            .collect::<Vec<_>>();
        let prepared = restore(&catalog, 0, &[0, 1], &reuse);
        assert!(sampler.finish_sampler_load(
            sampler.load_generation,
            false,
            [Some(0), Some(1)],
            prepared
        ));
        assert_eq!(sampler.transition_sound_label(0, Some(sounds[0])), "Rise");
        assert_eq!(sampler.transition_sound_label(1, Some(sounds[1])), "Drop");
        let (mut output, mut master) =
            AudioOutput::with_test_recording(rodio::nz!(2), rodio::nz!(8_000));
        sampler
            .trigger_transition_voice(&mut output, 0, sounds[0])
            .unwrap();
        assert_eq!(master.by_ref().take(2).collect::<Vec<_>>(), [0.125; 2]);
        sampler
            .trigger_transition_voice(&mut output, 1, sounds[1])
            .unwrap();
        assert_eq!(master.by_ref().take(2).collect::<Vec<_>>(), [0.375; 2]);
        sampler.set_level(1.0);
        // Rodio applies changes to existing voices on its 5 ms control tick.
        assert_eq!(
            master.by_ref().skip(80).take(2).collect::<Vec<_>>(),
            [0.75; 2]
        );
        sampler.park();
        assert_eq!(
            master.by_ref().skip(80).take(2).collect::<Vec<_>>(),
            [0.0; 2]
        );
        let replacement = SamplesBuffer::new(rodio::nz!(2), rodio::nz!(8_000), [0.75; 320]);
        let replacement_path = directory.path().join("Replacement.wav");
        export_loop_wav(replacement, &replacement_path).unwrap();
        std::fs::rename(replacement_path, build).unwrap();
        sampler.select_transitions([None; 2]);
        let reloaded = restore(&catalog, 0, &[0], &reuse);
        assert_eq!(
            transition_from_bank(&reloaded, 0)
                .unwrap()
                .clip
                .unwrap()
                .next(),
            Some(0.75)
        );
    }

    #[test]
    fn synced_slot_quantizes_start_changes_tempo_and_applies_its_gain() {
        let rate = rodio::nz!(8_000);
        let channels = rodio::nz!(2);
        let (mut output, mix) = AudioOutput::with_test_recording(channels, rate);
        let clip = std::iter::repeat_n(0.5, 4_000)
            .chain(std::iter::repeat_n(0.25, 4_000))
            .collect::<Vec<_>>();
        let mut pad = Pad {
            assignment: Some(Assignment {
                source: SampleOrigin {
                    track_id: 1,
                    region: None,
                    censor_regions: Arc::default(),
                },
                title: "Sample".into(),
                file: None,
                mode: PlaybackMode::Loop,
                mix: PadMix {
                    gain: 50,
                    sync: true,
                },
                bpm: Some(100.0),
                clip: Ok(SamplesBuffer::new(channels, rate, clip)),
            }),
            ..Pad::default()
        };
        let clock = SampleClock {
            bpm: 200.0,
            delay: Duration::from_millis(100),
        };
        assert!(pad.trigger(&mut output, 0.5, clock).unwrap());
        let samples: Vec<_> = mix.step_by(2).take(3_000).collect();
        assert!(samples[..799].iter().all(|&sample| sample == 0.0));
        assert_eq!(samples[900], 0.125);
        assert_eq!(samples[2_000], 0.0625);
        assert_eq!(samples[2_900], 0.125);
    }

    #[test]
    fn assignment_loads_rendered_catalog_pcm_from_the_saved_censor_regions() {
        use crate::{
            CensorEffect, PreparationEdit, add_local_audio, catalog_playlist_tracks,
            create_native_playlist, save_track_preparation,
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.wav");
        write_wav(&path, 1, 8_000, (0..80).map(|i| i as f32 / 128.0)).unwrap();
        let catalog = directory.path().join("sample.sqlite");
        let playlist = create_native_playlist(&catalog, "Samples").unwrap();
        add_local_audio(&catalog, playlist, &[path]).unwrap();
        let track_id = catalog_playlist_tracks(&catalog, playlist).unwrap()[0].id;
        let region = CensorRegion {
            start_us: 125,
            end_us: 500,
            effect: CensorEffect::Mute,
        };
        save_track_preparation(
            &catalog,
            track_id,
            PreparationEdit::Censor {
                before: &[],
                after: &[region],
            },
        )
        .unwrap();
        let loaded = load_assignment(&catalog, PadAssignment::one_shot(track_id)).unwrap();
        assert_eq!(&*loaded.source.censor_regions, &[region]);
        assert_eq!(
            loaded.clip.unwrap().take(6).collect::<Vec<_>>(),
            [0.0, 0.0, 0.0, 0.0, 0.03125, 0.0390625]
        );
    }

    #[test]
    fn a_censor_edit_retires_cached_sampler_playback_and_pending_or_loaded_scratch_decks() {
        let origin = SampleOrigin {
            track_id: 7,
            region: None,
            censor_regions: Arc::default(),
        };
        let clip = SamplesBuffer::new(rodio::nz!(2), rodio::nz!(8_000), [0.25; 160]);
        let mut performance = Performance {
            active: true,
            ..Performance::default()
        };
        performance.sampler.restored = true;
        performance.sampler.pads[0].assignment = Some(Assignment {
            source: origin.clone(),
            title: "Source".into(),
            file: None,
            mode: PlaybackMode::Loop,
            mix: PadMix::default(),
            bpm: None,
            clip: Ok(clip.clone()),
        });
        let (mut output, _master) =
            AudioOutput::with_test_recording(rodio::nz!(2), rodio::nz!(8_000));
        assert!(
            performance.sampler.pads[0]
                .trigger(&mut output, 1.0, SampleClock::default())
                .unwrap()
        );
        let loaded_id = TrackId::Sample(1);
        let pending_id = TrackId::Sample(2);
        performance.remember_scratch_source(loaded_id, origin.clone());
        assert!(performance.replace_track(
            Side::A,
            TrackRow::sample(1, "Source"),
            scratch_audio(clip.clone(), None, &[]).unwrap(),
            None
        ));
        performance.remember_scratch_source(pending_id, origin);
        performance.channels[1].deck.load = Some(PendingLoad::new(Task::ready(()), pending_id));
        performance.sampler.invalidate_censor(7, Some(&[]));
        assert!(performance.sampler.pads[0].playing());
        let current = [CensorRegion {
            start_us: 125,
            end_us: 625,
            effect: crate::CensorEffect::Mute,
        }];
        performance.sampler.censor_edit = true;
        performance.sampler.invalidate_censor(7, Some(&current));
        assert!(!performance.sampler.pads[0].playing());
        assert!(performance.scratch_clip(Side::B, 0).is_none());
        assert!(performance.sampler.reload_censored_bank);
        assert!(performance.sampler.begin_bank_load(0).is_none());
        assert_eq!(
            performance.discard_stale_scratch(7, Some(&current)),
            [true, false, false, false]
        );
        assert!(performance.channels[0].deck.loaded.is_none());
        assert!(performance.channels[1].deck.load.is_none());
        performance.sampler.censor_edit = false;
        assert!(performance.sampler.begin_bank_load(0).is_some());
    }

    #[test]
    fn scratch_load_uses_the_captured_region_with_independent_deck_transport() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("source.wav");
        let samples = (0..8_000).flat_map(|frame| {
            let sample = if (1_000..5_000).contains(&frame) {
                (frame - 1_000) as f32 / 8_000.0 + 0.25
            } else {
                0.875
            };
            [sample, -sample]
        });
        write_wav(&path, 2, 8_000, samples).unwrap();

        let mut performance = Performance {
            active: true,
            target: Side::B,
            ..Performance::default()
        };
        let side = performance.target;
        performance.sampler.restored = true;
        performance.sampler.pads[0].assignment = Some(Assignment {
            source: SampleOrigin {
                track_id: 1,
                region: None,
                censor_regions: Arc::default(),
            },
            title: "Source".into(),
            file: None,
            mode: PlaybackMode::Loop,
            mix: PadMix::default(),
            bpm: None,
            clip: decode_with_censor(
                &path,
                Some(SampleRegion {
                    start_us: 125_000,
                    end_us: 625_000,
                }),
                &[],
            )
            .map_err(|error| error.to_string()),
        });
        let (_, title, clip) = performance.scratch_clip(side, 0).unwrap();
        let track = TrackRow::sample(1, title);
        let audio = scratch_audio(clip.clone(), None, &[]).unwrap();
        assert!(performance.replace_track(side, track, audio, None));

        assert!(performance.sampler.begin_bank_load(1).is_some());
        assert!(performance.channels[0].deck.loaded.is_none());
        let channel = &mut performance.channels[side as usize];
        let loaded = channel.deck.loaded.as_ref().unwrap();
        assert_eq!(loaded.audio.frames, 4_000);
        assert_eq!(
            loaded.audio.duration_at(loaded.audio.frames).as_millis(),
            500
        );
        assert!(matches!(loaded.track.id, TrackId::Sample(1)));
        assert!(loaded.preparation.is_none());
        assert!(channel.vinyl);
        assert_eq!(channel.deck.transport.frame(), 0);
        assert!(!channel.deck.transport.is_playing());

        let (mut output, mut master) =
            AudioOutput::with_test_recording(rodio::nz!(2), rodio::nz!(8_000));
        channel
            .deck
            .transport
            .toggle(&loaded.audio, &mut output)
            .unwrap();
        assert_eq!(master.next(), Some(0.125));
        assert_eq!(master.next(), Some(-0.125));

        master.by_ref().take(3_998).for_each(drop);
        channel
            .deck
            .transport
            .begin_wave(&loaded.audio, &mut output, WaveMotion::Scratch, 2_000)
            .unwrap();
        channel.deck.transport.move_wave(WaveMotion::Scratch, 800);
        let motion: Vec<_> = master.by_ref().take(420).collect();
        assert!(motion[100] > motion[300] && motion[300] > 0.0);
        channel.deck.transport.finish_wave();
        assert!(channel.deck.transport.is_playing());

        channel.deck.transport.park();
        let (mut output, routed) = AudioOutput::with_test_external(
            crate::desktop::audio::OutputRoute::ExternalTwo,
            rodio::nz!(6),
            rodio::nz!(8_000),
        )
        .unwrap();
        channel
            .deck
            .transport
            .launch(0, &loaded.audio, &mut output)
            .unwrap();
        assert_eq!(
            routed.take(6).collect::<Vec<_>>(),
            [0.0, 0.0, 0.25, -0.25, 0.0, 0.0]
        );
    }

    #[test]
    fn scratch_clip_rejects_unavailable_busy_and_playing_targets() {
        let mut performance = Performance {
            active: true,
            ..Performance::default()
        };
        performance.sampler.restored = true;
        assert!(performance.scratch_clip(Side::A, 0).is_none());
        performance.sampler.pads[0].assignment = Some(Assignment {
            source: SampleOrigin {
                track_id: 1,
                region: None,
                censor_regions: Arc::default(),
            },
            title: "Unavailable".into(),
            file: None,
            mode: PlaybackMode::OneShot,
            mix: PadMix::default(),
            bpm: None,
            clip: Err("Missing file".into()),
        });
        assert!(performance.scratch_clip(Side::A, 0).is_none());
        let clip = SamplesBuffer::new(rodio::nz!(2), rodio::nz!(8_000), [0.25; 240]);
        performance.sampler.pads[0]
            .assignment
            .as_mut()
            .unwrap()
            .clip = Ok(clip.clone());
        assert!(performance.scratch_clip(Side::C, 0).is_none());
        performance.sampler.pads[0].busy = true;
        assert!(performance.scratch_clip(Side::A, 0).is_none());
        performance.sampler.pads[0].busy = false;
        assert!(performance.scratch_clip(Side::A, 0).is_some());
        performance.channels[0].deck.load =
            Some(PendingLoad::new(Task::ready(()), TrackId::Sample(7)));
        assert!(performance.scratch_clip(Side::A, 0).is_none());
        performance.channels[0].deck.load = None;

        let track = TrackRow::sample(7, "Playing target");
        let id = track.id;
        assert!(performance.replace_track(
            Side::A,
            track,
            scratch_audio(clip, None, &[]).unwrap(),
            None
        ));
        let (mut output, _master) =
            AudioOutput::with_test_recording(rodio::nz!(2), rodio::nz!(8_000));
        let channel = &mut performance.channels[0];
        channel
            .deck
            .transport
            .toggle(&channel.deck.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        assert!(performance.scratch_clip(Side::A, 0).is_none());
        let channel = &performance.channels[0];
        assert!(channel.deck.transport.is_playing());
        assert!(channel.deck.loaded.as_ref().unwrap().track.id == id);
    }

    #[test]
    fn releasing_gates_preserves_looping_pads_and_switching_banks_stops_them() {
        let (mut output, mut master) = super::super::super::audio::AudioOutput::with_test_recording(
            rodio::nz!(2),
            rodio::nz!(8_000),
        );
        let mut sampler = Sampler::default();
        sampler.pads[0].assignment = Some(Assignment {
            source: SampleOrigin {
                track_id: 1,
                region: None,
                censor_regions: Arc::default(),
            },
            title: "Gate".into(),
            file: None,
            mode: PlaybackMode::Gate,
            mix: PadMix::default(),
            bpm: None,
            clip: Ok(SamplesBuffer::new(
                rodio::nz!(2),
                rodio::nz!(8_000),
                [0.25; 240],
            )),
        });
        assert!(
            sampler.pads[0]
                .trigger(&mut output, 1.0, SampleClock::default())
                .unwrap()
        );
        sampler.pads[1].assignment = Some(Assignment {
            source: SampleOrigin {
                track_id: 1,
                region: None,
                censor_regions: Arc::default(),
            },
            title: "Loop".into(),
            file: None,
            mode: PlaybackMode::Loop,
            mix: PadMix::default(),
            bpm: None,
            clip: Ok(SamplesBuffer::new(
                rodio::nz!(2),
                rodio::nz!(8_000),
                [0.5; 2],
            )),
        });
        assert!(
            sampler.pads[1]
                .trigger(&mut output, 1.0, SampleClock::default())
                .unwrap()
        );
        assert_eq!(master.next(), Some(0.75));
        assert_eq!(master.next(), Some(0.75));
        assert!(sampler.release_gates());
        assert!(!sampler.release_gates());
        assert!(!sampler.pads[0].playing());
        assert!(sampler.pads[1].playing());
        assert!(
            master
                .by_ref()
                .skip(80)
                .take(16)
                .all(|sample| sample == 0.5)
        );
        assert!(
            !sampler.pads[1]
                .trigger(&mut output, 1.0, SampleClock::default())
                .unwrap()
        );
        assert!(
            master
                .by_ref()
                .skip(80)
                .take(16)
                .all(|sample| sample == 0.0)
        );
        assert!(
            sampler.pads[1]
                .trigger(&mut output, 1.0, SampleClock::default())
                .unwrap()
        );
        assert_eq!(master.next(), Some(0.5));
        assert_eq!(master.next(), Some(0.5));
        assert!(sampler.begin_bank_load(1).is_some());
        assert!(
            master
                .by_ref()
                .skip(80)
                .take(16)
                .all(|sample| sample == 0.0)
        );
    }

    #[test]
    fn switching_banks_stops_pads_and_discards_a_late_load() {
        let mut sampler = Sampler::default();
        let (voice, _source) = Player::new();
        sampler.pads[0].voice = Some(voice);
        sampler.pads[0].busy = true;
        assert!(sampler.begin_bank_load(1).is_none());
        assert!(sampler.pads[0].voice.is_some());
        sampler.pads[0].busy = false;
        let second_bank = sampler.begin_bank_load(1).unwrap();
        let fourth_bank = sampler.begin_bank_load(3).unwrap();
        assert!(sampler.pads[0].voice.is_none());
        assert!(!sampler.finish_sampler_load(
            second_bank,
            true,
            [None; 2],
            Err("Old bank failed".into())
        ));
        assert!(!sampler.finish_sampler_load(
            second_bank,
            true,
            [None; 2],
            Ok(std::array::from_fn(|_| None))
        ));
        assert!(sampler.restoring);
        assert!(sampler.message.is_none());
        let mut pads = std::array::from_fn(|_| None);
        pads[0] = Some(Assignment {
            source: SampleOrigin {
                track_id: 1,
                region: None,
                censor_regions: Arc::default(),
            },
            title: "Fourth bank clip".into(),
            file: None,
            mode: PlaybackMode::OneShot,
            mix: PadMix::default(),
            bpm: None,
            clip: Err("fixture".into()),
        });
        assert!(sampler.finish_sampler_load(fourth_bank, true, [None; 2], Ok(pads)));
        assert_eq!(
            sampler.pads[0].assignment.as_ref().unwrap().title,
            "Fourth bank clip"
        );
        assert_eq!(sampler.bank, 3);
        assert!(sampler.restored);
        assert!(!sampler.restoring);
    }
}
