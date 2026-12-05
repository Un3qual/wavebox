mod censor;
mod structure;

use censor::CensorEditor;
pub(super) use censor::paint_censor_regions;
use structure::StructureEditor;

use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use gpui::{
    App, Bounds, ClickEvent, Context, Entity, FontWeight, Pixels, Window, div, fill, prelude::*,
    px, rgb, rgba,
};

use crate::{
    CensorRegion, CueColor, GridAnchor, MarkKind, PositionMark, PreparationEdit, TrackPreparation,
    catalog_track_preparation, save_track_preparation,
};

use super::{
    ACCENT, LINE, LoadedTrack, MUTED, Media, PreviewDeck, TextField, TrackId, WARNING, clock,
    header_button, loops::LoopEditor, waveform::WaveArea,
};

pub(super) const HOT_SLOTS: [&str; crate::catalog::HOT_CUE_COUNT] =
    ["A", "B", "C", "D", "E", "F", "G", "H"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Cues,
    Loops,
    Beatgrid,
    Phrases,
    Censor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CueTarget {
    Hot(usize),
    Memory(usize),
}

#[derive(Clone, Copy)]
pub(super) enum SelectAfterSave {
    Cue(CueTarget),
    Loop(Option<usize>),
    Details,
    Grid(usize),
    AnalysisLock,
    Censor(Option<CensorRegion>),
}

pub(super) struct Editor {
    pub open: bool,
    pub tempo: Entity<TextField>,
    pub cue_label: Entity<TextField>,
    tab: Tab,
    cue: CueTarget,
    cue_color: Option<CueColor>,
    anchor: usize,
    pub(super) saving: bool,
    analyzing: bool,
    censor: CensorEditor,
    structure: StructureEditor,
    generation: u64,
    pub(super) loops: LoopEditor,
    notice: Option<String>,
}

impl Editor {
    pub fn new(cx: &mut Context<PreviewDeck>) -> Self {
        Self {
            open: false,
            tempo: cx.new(|cx| TextField::new("grid-tempo", "GridTempo", "BPM", cx)),
            cue_label: cx.new(|cx| TextField::new("cue-label", "CueLabel", "Label", cx)),
            tab: Tab::Cues,
            cue: CueTarget::Hot(0),
            cue_color: None,
            anchor: 0,
            saving: false,
            analyzing: false,
            censor: CensorEditor::default(),
            structure: StructureEditor::default(),
            generation: 0,
            loops: LoopEditor::default(),
            notice: None,
        }
    }
}

fn cue_index(marks: &[PositionMark], target: CueTarget) -> Option<usize> {
    match target {
        CueTarget::Hot(slot) => marks.iter().position(|mark| mark.slot == Some(slot as i64)),
        CueTarget::Memory(index) => marks
            .get(index)
            .filter(|mark| mark.kind == MarkKind::Cue && mark.slot.is_none())
            .map(|_| index),
    }
}

fn editable_cue(marks: &[PositionMark], target: CueTarget) -> Result<Option<usize>, &'static str> {
    if let CueTarget::Hot(slot) = target {
        let mut assigned = marks.iter().filter(|mark| mark.slot == Some(slot as i64));
        if assigned
            .next()
            .is_some_and(|mark| mark.kind == MarkKind::Loop)
        {
            return Err("This slot contains a saved loop");
        }
        if assigned.next().is_some() {
            return Err("This slot has multiple imported marks");
        }
    }
    Ok(cue_index(marks, target))
}

fn cue_rgb(color: CueColor) -> u32 {
    let (r, g, b) = color.rgb();
    u32::from_be_bytes([0, r, g, b])
}

fn set_cue(
    marks: &mut Vec<PositionMark>,
    target: CueTarget,
    position: i64,
) -> Result<(), &'static str> {
    match (target, editable_cue(marks, target)?) {
        (_, Some(index)) => marks[index].start_us = position,
        (CueTarget::Hot(slot), None) => marks.push(PositionMark::hot_cue(slot, position)),
        (CueTarget::Memory(_), None) => return Err("Select a memory cue to move it"),
    }
    Ok(())
}

fn ensure_memory_cue(marks: &mut Vec<PositionMark>, position: i64, name: String) -> usize {
    marks
        .iter()
        .position(|mark| {
            mark.kind == MarkKind::Cue && mark.slot.is_none() && mark.start_us == position
        })
        .unwrap_or_else(|| {
            let index = marks.len();
            marks.push(PositionMark {
                name,
                kind: MarkKind::Cue,
                slot: None,
                start_us: position,
                end_us: None,
                color: None,
            });
            index
        })
}

fn place_anchor(
    grid: &mut Vec<GridAnchor>,
    selected: Option<usize>,
    position: i64,
    bpm: f64,
) -> Result<usize, &'static str> {
    if let Some(existing) = grid.iter().position(|anchor| anchor.start_us == position) {
        if selected.is_none() || selected == Some(existing) {
            // A downbeat may be placed at an existing anchor without duplicating the timestamp.
            grid[existing].beat = 1;
            return Ok(existing);
        }
        return Err("Another grid anchor already exists at the playhead");
    }
    if let Some(index) = selected {
        let anchor = grid
            .get_mut(index)
            .ok_or("Select a grid anchor to move it")?;
        anchor.start_us = position;
        anchor.beat = 1;
    } else {
        let reference = grid
            .iter()
            .filter(|anchor| anchor.start_us <= position)
            .max_by_key(|anchor| anchor.start_us)
            .or_else(|| grid.iter().min_by_key(|anchor| anchor.start_us));
        grid.push(GridAnchor {
            start_us: position,
            bpm: reference.map_or(bpm, |anchor| anchor.bpm),
            meter: reference.map_or_else(|| "4/4".to_owned(), |anchor| anchor.meter.clone()),
            beat: 1,
        });
    }
    grid.sort_by_key(|anchor| anchor.start_us);
    Ok(grid.partition_point(|anchor| anchor.start_us < position))
}

pub(super) fn position_label(micros: i64) -> String {
    let time = clock(Duration::from_micros(micros.unsigned_abs()), true);
    if micros < 0 {
        format!("−{time}")
    } else {
        time
    }
}

pub(super) fn paint_preparation(
    bounds: Bounds<Pixels>,
    preparation: &TrackPreparation,
    duration_us: u128,
    range: super::WaveRange,
    window: &mut Window,
) {
    let area = WaveArea::from(bounds);
    if duration_us == 0 || area.time_extent() <= px(2.0) {
        return;
    }
    for anchor in &preparation.grid {
        let fraction = range.screen_fraction(anchor.start_us as f64 / duration_us as f64);
        if anchor.start_us < 0
            || anchor.start_us as u128 > duration_us
            || !(0.0..=1.0).contains(&fraction)
        {
            continue;
        }
        window.paint_quad(fill(
            area.region(area.mark(fraction), px(0.0), px(1.0), area.cross_extent()),
            rgba(0xededf16e),
        ));
    }
    paint_censor_regions(
        bounds,
        &preparation.censor_regions,
        duration_us,
        range,
        window,
    );
    paint_marks(bounds, &preparation.marks, duration_us, range, None, window);
}

pub(super) fn paint_marks(
    bounds: impl Into<WaveArea>,
    marks: &[PositionMark],
    duration_us: u128,
    range: super::WaveRange,
    active_loop: Option<(f64, f64)>,
    window: &mut Window,
) {
    let area = bounds.into();
    if duration_us == 0 || area.time_extent() <= px(2.0) {
        return;
    }
    let to_screen = |fraction| range.screen_fraction(fraction);
    for mark in marks {
        if mark.start_us as u128 > duration_us {
            continue;
        }
        let start = to_screen(mark.start_us as f64 / duration_us as f64);
        if let Some(end) = mark.end_us {
            let end = to_screen((end as f64 / duration_us as f64).min(1.0));
            let color = mark.color.map_or(0xaaaaaf, cue_rgb);
            paint_loop_span(area, start, end, false, color, window);
        } else if (0.0..=1.0).contains(&start) {
            let color = mark
                .color
                .map_or(if mark.slot.is_some() { ACCENT } else { MUTED }, cue_rgb);
            window.paint_quad(fill(
                area.region(area.mark(start), px(0.0), px(2.0), px(16.0)),
                rgb(color),
            ));
        }
    }
    if let Some((start, end)) = active_loop {
        paint_loop_span(
            area,
            to_screen(start),
            to_screen(end),
            true,
            0xffffff,
            window,
        );
    }
}

fn paint_loop_span(
    area: WaveArea,
    start: f64,
    end: f64,
    active: bool,
    color: u32,
    window: &mut Window,
) {
    if end <= start || end < 0.0 || start > 1.0 {
        return;
    }
    let x = area.mark(start);
    let width = (area.mark(end) - x).max(px(1.0));
    if active {
        window.paint_quad(fill(
            area.region(x, px(0.0), width, area.cross_extent()),
            rgba(0xdedee743),
        ));
    }
    window.paint_quad(fill(
        area.region(x, area.cross_extent() - px(6.0), width, px(4.0)),
        rgb(color),
    ));
}

impl PreviewDeck {
    pub(super) fn preparation(&self) -> Option<&TrackPreparation> {
        self.loaded.as_ref()?.preparation.as_deref()
    }

    pub(super) fn reset_editor(&mut self, notice: Option<String>, cx: &mut Context<Self>) {
        self.editor.generation = self.editor.generation.wrapping_add(1);
        self.editor.cue = CueTarget::Hot(0);
        self.editor.notice = notice;
        self.editor.structure = StructureEditor::default();
        if self.editor.tab == Tab::Phrases {
            self.load_structure(cx);
        }
        self.select_censor(Some(0));
        self.reset_loops();
        self.sync_mark_details(cx);
        self.reset_anchor(cx);
    }

    pub(super) fn reset_anchor(&mut self, cx: &mut Context<Self>) {
        let anchor = self.preparation().and_then(|prep| {
            prep.grid
                .iter()
                .enumerate()
                .min_by_key(|(_, anchor)| anchor.start_us)
                .map(|(index, _)| index)
        });
        self.editor.anchor = anchor.unwrap_or(0);
        self.sync_tempo(cx);
    }

    fn sync_tempo(&self, cx: &mut Context<Self>) {
        let value = self
            .preparation()
            .and_then(|prep| prep.grid.get(self.editor.anchor))
            .map(|anchor| anchor.bpm)
            .unwrap_or(120.0);
        self.editor
            .tempo
            .update(cx, |field, cx| field.set_text(format!("{value:.4}"), cx));
    }

    pub(super) fn playhead_us(&self) -> Option<i64> {
        let audio = &self.loaded.as_ref()?.audio;
        let frame = self.transport.frame();
        i64::try_from(audio.duration_at(frame).as_micros()).ok()
    }

    pub(super) fn jump_to(&mut self, position: i64, cx: &mut Context<Self>) {
        self.finish_wave_for(super::WaveDeck::Preview);
        if let Some(LoadedTrack { audio, .. }) = &self.loaded {
            let frame = audio.frame_at_us(position);
            self.error = self
                .transport
                .seek_frame(frame, audio, &mut self.output)
                .err()
                .map(|error| format!("Seek failed: {error}"));
        }
        cx.notify();
    }

    fn select_cue(&mut self, target: CueTarget, cx: &mut Context<Self>) {
        if !self.editor.saving {
            self.editor.cue = target;
            self.editor.notice = None;
            self.sync_mark_details(cx);
            let position = self.preparation().and_then(|prep| {
                cue_index(&prep.marks, target).map(|index| prep.marks[index].start_us)
            });
            if let Some(position) = position {
                self.jump_to(position, cx);
            }
            cx.notify();
        }
    }

    fn mark_details_index(&self, prep: &TrackPreparation) -> Option<usize> {
        match self.editor.tab {
            Tab::Cues => editable_cue(&prep.marks, self.editor.cue).ok().flatten(),
            Tab::Loops => self.editor.loops.selected.filter(|&index| {
                prep.marks
                    .get(index)
                    .is_some_and(|mark| mark.kind == MarkKind::Loop)
            }),
            Tab::Beatgrid | Tab::Phrases | Tab::Censor => None,
        }
    }

    pub(super) fn sync_mark_details(&mut self, cx: &mut Context<Self>) {
        let (name, color) = self
            .preparation()
            .and_then(|prep| {
                self.mark_details_index(prep).map(|i| {
                    let mark = &prep.marks[i];
                    (mark.name.clone(), mark.color)
                })
            })
            .unwrap_or_default();
        self.editor.cue_color = color;
        self.editor
            .cue_label
            .update(cx, |field, cx| field.set_text(name, cx));
    }

    pub(super) fn apply_mark_details(&mut self, cx: &mut Context<Self>) {
        if !self.editor.open || self.editor.saving || self.load.is_some() || self.performance.active
        {
            return;
        }
        let Some(preparation) = self.preparation() else {
            return;
        };
        let Some(index) = self.mark_details_index(preparation) else {
            return;
        };
        let field = self.editor.cue_label.read(cx);
        if field.composing() {
            return;
        }
        let label = &field.text;
        if label.contains('\0') || label.encode_utf16().count() > 512 {
            self.preparation_notice("Label is too long or contains an unsupported character", cx);
            return;
        }
        let mut edited = preparation.clone();
        edited.marks[index].name = label.to_owned();
        edited.marks[index].color = self.editor.cue_color;
        self.save_preparation(edited, SelectAfterSave::Details, cx);
    }

    fn step_memory(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(prep) = self.preparation() else {
            return;
        };
        let mut memory: Vec<_> = prep
            .marks
            .iter()
            .enumerate()
            .filter(|(_, mark)| mark.kind == MarkKind::Cue && mark.slot.is_none())
            .map(|(index, mark)| (index, mark.start_us))
            .collect();
        memory.sort_by_key(|&(_, time)| time);
        if let Some(last) = memory.len().checked_sub(1) {
            let current = memory
                .iter()
                .position(|&(index, _)| self.editor.cue == CueTarget::Memory(index));
            let next = current.map_or(if step < 0 { last } else { 0 }, |index| {
                index.saturating_add_signed(step).min(last)
            });
            self.select_cue(CueTarget::Memory(memory[next].0), cx);
        }
    }

    fn write_cue_at_playhead(&mut self, cx: &mut Context<Self>) {
        let (Some(position), Some(preparation)) = (self.playhead_us(), self.preparation()) else {
            return;
        };
        let mut edited = preparation.clone();
        let target = self.editor.cue;
        match set_cue(&mut edited.marks, target, position) {
            Ok(()) => self.save_preparation(edited, SelectAfterSave::Cue(target), cx),
            Err(error) => self.preparation_notice(error, cx),
        }
    }

    fn add_memory_cue(&mut self, cx: &mut Context<Self>) {
        let (Some(position), Some(preparation)) = (self.playhead_us(), self.preparation()) else {
            return;
        };
        let mut edited = preparation.clone();
        let index = ensure_memory_cue(&mut edited.marks, position, String::new());
        self.save_preparation(edited, SelectAfterSave::Cue(CueTarget::Memory(index)), cx);
    }

    fn remove_cue(&mut self, cx: &mut Context<Self>) {
        let Some(preparation) = self.preparation() else {
            return;
        };
        match editable_cue(&preparation.marks, self.editor.cue) {
            Ok(Some(index)) => {
                let mut edited = preparation.clone();
                edited.marks.remove(index);
                let target = match self.editor.cue {
                    CueTarget::Memory(_) => CueTarget::Hot(0),
                    hot => hot,
                };
                self.save_preparation(edited, SelectAfterSave::Cue(target), cx);
            }
            Ok(None) => {}
            Err(error) => self.preparation_notice(error, cx),
        }
    }

    fn step_grid(&mut self, step: isize, cx: &mut Context<Self>) {
        if self.editor.saving {
            return;
        }
        if let Some(preparation) = self.preparation() {
            let mut anchors: Vec<_> = preparation
                .grid
                .iter()
                .enumerate()
                .map(|(index, anchor)| (index, anchor.start_us))
                .collect();
            anchors.sort_by_key(|&(_, time)| time);
            if let Some(index) = anchors
                .iter()
                .position(|&(index, _)| index == self.editor.anchor)
            {
                let next = index.saturating_add_signed(step).min(anchors.len() - 1);
                let (index, position) = anchors[next];
                self.editor.anchor = index;
                self.editor.notice = None;
                self.sync_tempo(cx);
                self.jump_to(position, cx);
            }
        }
    }

    fn change_downbeat(&mut self, move_selected: bool, cx: &mut Context<Self>) {
        let (Some(position), Some(preparation)) = (self.playhead_us(), self.preparation()) else {
            return;
        };
        let mut edited = preparation.clone();
        let selected = move_selected.then_some(self.editor.anchor);
        let bpm = if edited.grid.is_empty() {
            let Some(bpm) = self.entered_bpm(cx) else {
                return;
            };
            bpm
        } else {
            120.0
        };
        match place_anchor(&mut edited.grid, selected, position, bpm) {
            Ok(index) => self.save_preparation(edited, SelectAfterSave::Grid(index), cx),
            Err(error) => self.preparation_notice(error, cx),
        }
    }

    fn entered_bpm(&mut self, cx: &mut Context<Self>) -> Option<f64> {
        let bpm = self
            .editor
            .tempo
            .read(cx)
            .text
            .trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|bpm| bpm.is_finite() && *bpm > 0.0 && *bpm <= 1_000.0);
        if bpm.is_none() {
            self.preparation_notice("Enter a BPM greater than 0 and at most 1000", cx);
        }
        bpm
    }

    pub(super) fn apply_tempo(&mut self, cx: &mut Context<Self>) {
        if !self.editor.open
            || self.editor.tab != Tab::Beatgrid
            || self.editor.saving
            || self.load.is_some()
            || self.preparation().is_some_and(|prep| prep.analysis_locked)
        {
            return;
        }
        let Some(bpm) = self.entered_bpm(cx) else {
            return;
        };
        let Some(preparation) = self.preparation() else {
            return;
        };
        let mut edited = preparation.clone();
        let Some(anchor) = edited.grid.get_mut(self.editor.anchor) else {
            self.change_downbeat(false, cx);
            return;
        };
        if self.editor.tempo.read(cx).text == format!("{:.4}", anchor.bpm) {
            return;
        }
        anchor.bpm = bpm;
        self.save_preparation(edited, SelectAfterSave::Grid(self.editor.anchor), cx);
    }

    fn analyze_grid(&mut self, cx: &mut Context<Self>) {
        if self.editor.analyzing
            || self
                .preparation()
                .is_none_or(|prep| prep.analysis_locked || !prep.grid.is_empty())
        {
            return;
        }
        let Some(loaded) = &self.loaded else { return };
        let (TrackId::Catalog(id), Media::Local(media)) = (loaded.track.id, &loaded.track.media)
        else {
            return;
        };
        let catalog = self.library.path.clone();
        let media = media.clone();
        self.editor.analyzing = true;
        self.editor.notice = None;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    super::track_analysis::analyze_track(
                        &catalog,
                        id,
                        &media,
                        None,
                        &AtomicBool::new(false),
                    )
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.editor.analyzing = false;
                let is_loaded = deck
                    .loaded
                    .as_ref()
                    .is_some_and(|loaded| loaded.track.id == TrackId::Catalog(id));
                match result {
                    Ok((preparation, _)) => {
                        deck.show_analyzed_grid(id, preparation, cx);
                        if is_loaded {
                            deck.reset_anchor(cx);
                            deck.editor.notice = Some("Beatgrid saved. Review beat 1.".into());
                        }
                    }
                    Err(error) if is_loaded => deck.editor.notice = Some(error.to_string()),
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn toggle_analysis_lock(&mut self, cx: &mut Context<Self>) {
        let Some(preparation) = self.preparation() else {
            return;
        };
        let mut edited = preparation.clone();
        edited.analysis_locked = !edited.analysis_locked;
        self.save_preparation(edited, SelectAfterSave::AnalysisLock, cx);
    }

    pub(super) fn preparation_notice(&mut self, notice: &str, cx: &mut Context<Self>) {
        self.editor.notice = Some(notice.to_owned());
        cx.notify();
    }

    pub(super) fn save_preparation(
        &mut self,
        edited: TrackPreparation,
        selection: SelectAfterSave,
        cx: &mut Context<Self>,
    ) {
        if self.editor.saving || self.load.is_some() {
            return;
        }
        let Some(loaded) = &self.loaded else {
            return;
        };
        let (TrackId::Catalog(id), Some(before)) = (loaded.track.id, loaded.preparation.clone())
        else {
            return;
        };
        self.editor.saving = true;
        self.editor.notice = None;
        let censor_edit = matches!(selection, SelectAfterSave::Censor(_));
        if censor_edit {
            self.begin_sampler_censor_edit(id, &edited.censor_regions);
        }
        let path = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let (result, refreshed) = cx
                .background_executor()
                .spawn(async move {
                    let edit = match selection {
                        SelectAfterSave::Cue(_)
                        | SelectAfterSave::Loop(_)
                        | SelectAfterSave::Details => PreparationEdit::Marks {
                            before: &before.marks,
                            after: &edited.marks,
                        },
                        SelectAfterSave::Grid(_) => PreparationEdit::Grid {
                            before: &before.grid,
                            after: &edited.grid,
                        },
                        SelectAfterSave::Censor(_) => PreparationEdit::Censor {
                            before: &before.censor_regions,
                            after: &edited.censor_regions,
                        },
                        SelectAfterSave::AnalysisLock => PreparationEdit::AnalysisLock {
                            before: before.analysis_locked,
                            after: edited.analysis_locked,
                        },
                    };
                    let result = save_track_preparation(&path, id, edit);
                    let refreshed = if result.is_err() {
                        catalog_track_preparation(&path, id).ok()
                    } else {
                        None
                    };
                    (result, refreshed)
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.editor.saving = false;
                if censor_edit {
                    deck.finish_sampler_censor_edit();
                }
                if deck
                    .loaded
                    .as_ref()
                    .is_some_and(|loaded| loaded.track.id == TrackId::Catalog(id))
                {
                    match result {
                        Ok(saved) => {
                            let marks_changed = deck
                                .preparation()
                                .is_none_or(|prep| prep.marks != saved.marks);
                            let grid_changed = deck
                                .preparation()
                                .is_none_or(|prep| prep.grid != saved.grid);
                            deck.show_saved_preparation(id, saved, cx);
                            match selection {
                                SelectAfterSave::Cue(target) => {
                                    deck.editor.cue = target;
                                    if marks_changed {
                                        deck.reset_loops();
                                    }
                                    deck.sync_mark_details(cx);
                                    if grid_changed {
                                        deck.reset_anchor(cx);
                                    }
                                }
                                SelectAfterSave::Loop(index) => {
                                    deck.editor.cue = CueTarget::Hot(0);
                                    let same = deck.editor.loops.selected == index;
                                    deck.select_saved_loop(index);
                                    if !same || deck.editor.tab != Tab::Loops {
                                        deck.sync_mark_details(cx);
                                    }
                                    if grid_changed {
                                        deck.reset_anchor(cx);
                                    }
                                }
                                SelectAfterSave::Details => {
                                    deck.sync_mark_details(cx);
                                    if grid_changed {
                                        deck.reset_anchor(cx);
                                    }
                                }
                                SelectAfterSave::Grid(index) => {
                                    if marks_changed {
                                        deck.editor.cue = CueTarget::Hot(0);
                                        deck.reset_loops();
                                        deck.sync_mark_details(cx);
                                    }
                                    deck.editor.anchor = index;
                                    deck.sync_tempo(cx);
                                }
                                SelectAfterSave::Censor(region) => {
                                    let index = region.and_then(|region| {
                                        deck.preparation()?
                                            .censor_regions
                                            .iter()
                                            .position(|saved| *saved == region)
                                    });
                                    deck.select_censor(index);
                                    if marks_changed {
                                        deck.reset_loops();
                                    }
                                    if grid_changed {
                                        deck.reset_anchor(cx);
                                    }
                                }
                                SelectAfterSave::AnalysisLock => {
                                    if marks_changed || grid_changed {
                                        deck.reset_editor(None, cx);
                                    }
                                }
                            }
                            deck.editor.notice = Some("Saved".into());
                        }
                        Err(error) => {
                            if let Some(refreshed) = refreshed {
                                deck.show_saved_preparation(id, refreshed, cx);
                                deck.reset_editor(None, cx);
                            }
                            deck.editor.notice = Some(format!("Could not save: {error}"));
                        }
                    }
                }
                if censor_edit {
                    deck.reload_censored_sampler(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop) fn show_analyzed_grid(
        &mut self,
        id: i64,
        mut result: TrackPreparation,
        cx: &mut Context<Self>,
    ) {
        if let Some(current) = self
            .loaded
            .as_ref()
            .filter(|loaded| loaded.track.id == TrackId::Catalog(id))
            .and_then(|loaded| loaded.preparation.as_deref())
        {
            // Analysis only edits the grid. A more recent preparation action can already be visible.
            result.analysis_locked = current.analysis_locked;
            result.marks.clone_from(&current.marks);
            result.censor_regions.clone_from(&current.censor_regions);
        }
        self.show_saved_preparation(id, result, cx);
    }

    pub(super) fn show_saved_preparation(
        &mut self,
        id: i64,
        saved: TrackPreparation,
        cx: &mut Context<Self>,
    ) {
        self.invalidate_sampler_censor(id, Some(&saved.censor_regions));
        self.reload_censored_sampler(cx);
        let bpm = saved.grid.first().map(|anchor| anchor.bpm);
        self.performance
            .refresh_preparation(TrackId::Catalog(id), &saved);
        if let Some(loaded) = self
            .loaded
            .as_mut()
            .filter(|loaded| loaded.track.id == TrackId::Catalog(id))
        {
            if loaded
                .preparation
                .as_ref()
                .is_none_or(|old| old.censor_regions != saved.censor_regions)
            {
                self.transport
                    .set_censor_regions(&loaded.audio, &saved.censor_regions);
            }
            loaded.track.bpm = bpm.or(loaded.track.source_bpm);
            loaded.preparation = Some(Arc::new(saved));
        }
        let mut bpm_changed = false;
        for track in &mut self.browser.tracks {
            if track.id == TrackId::Catalog(id) && track.bpm != bpm.or(track.source_bpm) {
                track.bpm = bpm.or(track.source_bpm);
                bpm_changed = true;
            }
        }
        if bpm_changed {
            self.browser.refresh_metadata(super::SortColumn::Bpm);
        }
    }

    pub(super) fn edit_click<F>(
        &self,
        cx: &Context<Self>,
        edit: F,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static
    where
        F: Fn(&mut Self, &mut Context<Self>) + 'static,
    {
        let generation = self.editor.generation;
        cx.listener(move |deck, _, _, cx| {
            if !deck.performance.active
                && deck.editor.generation == generation
                && deck.load.is_none()
                && !deck.editor.saving
            {
                edit(deck, cx);
            }
        })
    }

    pub(super) fn render_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .flex_none()
            .px_3()
            .py_2()
            .gap_1()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(rgb(LINE));
        let Some(prep) = self.preparation() else {
            return panel.child(
                div().h_8().text_sm().text_color(rgb(MUTED)).child(
                    self.editor
                        .notice
                        .clone()
                        .unwrap_or_else(|| "Load a catalog track to edit its preparation".into()),
                ),
            );
        };

        let tabs = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                header_button("prepare-cues", "Cues")
                    .h_7()
                    .when(self.editor.tab == Tab::Cues, |tab| {
                        tab.bg(rgb(super::SELECTED)).text_color(rgb(ACCENT))
                    })
                    .on_click(cx.listener(|deck, _, window, cx| {
                        deck.editor.tab = Tab::Cues;
                        deck.table_focus.focus(window);
                        deck.sync_mark_details(cx);
                        cx.notify();
                    })),
            )
            .child(
                header_button("prepare-loops", "Loops")
                    .h_7()
                    .when(self.editor.tab == Tab::Loops, |tab| {
                        tab.bg(rgb(super::SELECTED)).text_color(rgb(ACCENT))
                    })
                    .on_click(cx.listener(|deck, _, window, cx| {
                        deck.editor.tab = Tab::Loops;
                        deck.table_focus.focus(window);
                        deck.sync_mark_details(cx);
                        cx.notify();
                    })),
            )
            .child(
                header_button("prepare-grid", "Beatgrid")
                    .h_7()
                    .when(self.editor.tab == Tab::Beatgrid, |tab| {
                        tab.bg(rgb(super::SELECTED)).text_color(rgb(ACCENT))
                    })
                    .on_click(cx.listener(|deck, _, window, cx| {
                        deck.editor.tab = Tab::Beatgrid;
                        deck.table_focus.focus(window);
                        cx.notify();
                    })),
            )
            .child(
                header_button("prepare-phrases", "Phrases")
                    .h_7()
                    .when(self.editor.tab == Tab::Phrases, |tab| {
                        tab.bg(rgb(super::SELECTED)).text_color(rgb(ACCENT))
                    })
                    .on_click(cx.listener(|deck, _, window, cx| {
                        deck.editor.tab = Tab::Phrases;
                        deck.table_focus.focus(window);
                        deck.load_structure(cx);
                        cx.notify();
                    })),
            )
            .child(
                header_button("prepare-censor", "Active Censor")
                    .h_7()
                    .when(self.editor.tab == Tab::Censor, |tab| {
                        tab.bg(rgb(super::SELECTED)).text_color(rgb(ACCENT))
                    })
                    .on_click(cx.listener(|deck, _, window, cx| {
                        deck.editor.tab = Tab::Censor;
                        deck.table_focus.focus(window);
                        cx.notify();
                    })),
            )
            .when(self.editor.saving, |row| {
                row.child(
                    div()
                        .ml_auto()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Saving…"),
                )
            })
            .when_some(self.editor.notice.clone(), |row, notice| {
                let color = if notice == "Saved" { MUTED } else { WARNING };
                row.child(
                    div()
                        .ml_auto()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(color))
                        .child(notice),
                )
            });
        let panel = panel.child(tabs);
        match self.editor.tab {
            Tab::Cues => panel.child(self.render_cues(prep, cx)),
            Tab::Loops => panel.child(self.render_loops(prep, cx)),
            Tab::Beatgrid => panel.child(self.render_grid(prep, cx)),
            Tab::Phrases => panel.child(self.render_structure(prep, cx)),
            Tab::Censor => panel.child(self.render_censor(prep, cx)),
        }
    }

    fn render_cues(&self, prep: &TrackPreparation, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = cue_index(&prep.marks, self.editor.cue).map(|index| &prep.marks[index]);
        let name = match self.editor.cue {
            CueTarget::Hot(slot) => format!("Hot cue {}", HOT_SLOTS[slot]),
            CueTarget::Memory(_) => "Memory cue".to_owned(),
        };
        let detail = selected.map_or_else(
            || "Empty".to_owned(),
            |mark| {
                if let Some(end) = mark.end_us {
                    format!(
                        "Saved loop · {}–{}",
                        position_label(mark.start_us),
                        position_label(end)
                    )
                } else if mark.name.is_empty() {
                    position_label(mark.start_us)
                } else {
                    format!("{} · {}", mark.name, position_label(mark.start_us))
                }
            },
        );
        let editable = editable_cue(&prep.marks, self.editor.cue).is_ok();
        let has_memory = prep
            .marks
            .iter()
            .any(|mark| mark.kind == MarkKind::Cue && mark.slot.is_none());

        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(HOT_SLOTS.iter().enumerate().map(|(slot, label)| {
                        let target = CueTarget::Hot(slot);
                        let color = cue_index(&prep.marks, target).map_or(MUTED, |index| {
                            prep.marks[index].color.map_or(ACCENT, cue_rgb)
                        });
                        let id = [
                            "hot-a", "hot-b", "hot-c", "hot-d", "hot-e", "hot-f", "hot-g", "hot-h",
                        ][slot];
                        header_button(id, *label)
                            .w_8()
                            .px_0()
                            .text_color(rgb(color))
                            .when(self.editor.cue == target, |button| {
                                button.bg(rgb(super::SELECTED))
                            })
                            .on_click(
                                self.edit_click(cx, move |deck, cx| deck.select_cue(target, cx)),
                            )
                    }))
                    .child(div().flex_1())
                    .when(has_memory, |row| {
                        row.child(
                            header_button("previous-memory", "‹ Memory")
                                .on_click(self.edit_click(cx, |deck, cx| deck.step_memory(-1, cx))),
                        )
                        .child(
                            header_button("next-memory", "Memory ›")
                                .on_click(self.edit_click(cx, |deck, cx| deck.step_memory(1, cx))),
                        )
                    })
                    .child(
                        header_button("add-memory", "Add memory cue")
                            .on_click(self.edit_click(cx, |deck, cx| deck.add_memory_cue(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(detail),
                    )
                    .when(editable, |row| {
                        row.child(
                            header_button(
                                "write-cue",
                                if selected.is_some() {
                                    "Move to playhead"
                                } else {
                                    "Set at playhead"
                                },
                            )
                            .on_click(
                                self.edit_click(cx, |deck, cx| deck.write_cue_at_playhead(cx)),
                            ),
                        )
                        .when(selected.is_some(), |row| {
                            row.child(
                                header_button("remove-cue", "Delete cue")
                                    .on_click(self.edit_click(cx, |deck, cx| deck.remove_cue(cx))),
                            )
                        })
                    }),
            )
            .when(editable && selected.is_some(), |panel| {
                panel.child(self.render_mark_details(cx))
            })
    }

    pub(super) fn render_mark_details(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = [
            ("cue-color-pink", "Pink"),
            ("cue-color-red", "Red"),
            ("cue-color-orange", "Orange"),
            ("cue-color-yellow", "Yellow"),
            ("cue-color-green", "Green"),
            ("cue-color-aqua", "Aqua"),
            ("cue-color-blue", "Blue"),
            ("cue-color-purple", "Purple"),
        ];
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(div().w(px(144.0)).child(self.editor.cue_label.clone()))
            .child(
                header_button("save-cue-details", "Save details")
                    .on_click(self.edit_click(cx, |deck, cx| deck.apply_mark_details(cx))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        header_button("cue-color-default", "Default")
                            .px_2()
                            .when(self.editor.cue_color.is_none(), |button| {
                                button.bg(rgb(super::SELECTED))
                            })
                            .on_click(self.edit_click(cx, |deck, cx| {
                                deck.editor.cue_color = None;
                                cx.notify();
                            })),
                    )
                    .children(palette.into_iter().zip(CueColor::PALETTE).map(
                        |((id, label), color)| {
                            header_button(id, label)
                                .px_2()
                                .text_color(rgb(cue_rgb(color)))
                                .when(self.editor.cue_color == Some(color), |button| {
                                    button.bg(rgb(super::SELECTED))
                                })
                                .on_click(self.edit_click(cx, move |deck, cx| {
                                    deck.editor.cue_color = Some(color);
                                    cx.notify();
                                }))
                        },
                    )),
            )
    }

    fn render_grid(&self, prep: &TrackPreparation, cx: &mut Context<Self>) -> impl IntoElement {
        let anchor = prep.grid.get(self.editor.anchor);
        let summary = anchor.map_or_else(
            || "No grid anchors".to_owned(),
            |anchor| {
                format!(
                    "{} · {} · Beat {}",
                    position_label(anchor.start_us),
                    anchor.meter,
                    anchor.beat
                )
            },
        );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(prep.grid.len() > 1, |row| {
                        row.child(
                            header_button("previous-anchor", "‹")
                                .on_click(self.edit_click(cx, |deck, cx| deck.step_grid(-1, cx))),
                        )
                        .child(
                            header_button("next-anchor", "›")
                                .on_click(self.edit_click(cx, |deck, cx| deck.step_grid(1, cx))),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(summary),
                    )
                    .child(
                        header_button(
                            "analysis-lock",
                            if prep.analysis_locked {
                                "Analysis Lock On"
                            } else {
                                "Analysis Lock Off"
                            },
                        )
                        .when(prep.analysis_locked, |button| {
                            button.bg(rgb(super::SELECTED))
                        })
                        .on_click(self.edit_click(cx, |deck, cx| deck.toggle_analysis_lock(cx))),
                    )
                    .when(!prep.analysis_locked && prep.grid.is_empty(), |row| {
                        row.child(
                            header_button(
                                "analyze-grid",
                                if self.editor.analyzing {
                                    "Analyzing…"
                                } else {
                                    "Analyze BPM"
                                },
                            )
                            .on_click(self.edit_click(cx, |deck, cx| deck.analyze_grid(cx))),
                        )
                    })
                    .when(!prep.analysis_locked, |row| {
                        row.child(div().text_xs().text_color(rgb(MUTED)).child("BPM"))
                            .child(div().w(px(86.0)).child(self.editor.tempo.clone()))
                            .child(
                                header_button("apply-tempo", "Apply BPM")
                                    .on_click(self.edit_click(cx, |deck, cx| deck.apply_tempo(cx))),
                            )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .when_some(anchor.map(|anchor| anchor.start_us), |row, position| {
                        row.child(header_button("jump-anchor", "Jump to anchor").on_click(
                            self.edit_click(cx, move |deck, cx| deck.jump_to(position, cx)),
                        ))
                    })
                    .when(!prep.analysis_locked, |row| {
                        row.child(header_button("add-downbeat", "Add downbeat here").on_click(
                            self.edit_click(cx, |deck, cx| deck.change_downbeat(false, cx)),
                        ))
                    })
                    .when(!prep.analysis_locked && anchor.is_some(), |row| {
                        row.child(header_button("move-anchor", "Move anchor here").on_click(
                            self.edit_click(cx, |deck, cx| deck.change_downbeat(true, cx)),
                        ))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cue_edits_keep_other_marks_and_protect_hot_loops() {
        let mut marks = vec![PositionMark {
            name: "Saved loop".into(),
            kind: MarkKind::Loop,
            slot: Some(1),
            start_us: 2_000_000,
            end_us: Some(3_000_000),
            color: None,
        }];
        let loop_before = marks[0].clone();
        assert!(set_cue(&mut marks, CueTarget::Hot(1), 3_250_000).is_err());
        set_cue(&mut marks, CueTarget::Hot(0), 3_250_000).unwrap();
        set_cue(&mut marks, CueTarget::Hot(0), 3_625_000).unwrap();
        assert_eq!(marks[0], loop_before);
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[1].start_us, 3_625_000);
    }

    #[test]
    fn placing_downbeats_keeps_unselected_anchors_and_sorts_by_time() {
        let old = GridAnchor {
            start_us: 1_000_000,
            bpm: 122.0,
            meter: "3/4".into(),
            beat: 2,
        };
        let other = GridAnchor {
            start_us: 4_000_000,
            bpm: 127.25,
            meter: "4/4".into(),
            beat: 1,
        };
        let mut grid = vec![old.clone(), other.clone()];
        assert_eq!(place_anchor(&mut grid, None, 2_500_000, 120.0).unwrap(), 1);
        assert_eq!(grid[0], old);
        assert_eq!(grid[1].meter, "3/4");
        assert_eq!(grid[1].beat, 1);
        assert_eq!(grid[2], other);
        assert_eq!(
            place_anchor(&mut grid, Some(0), 3_000_000, 125.0).unwrap(),
            1
        );
        assert_eq!(grid[1].bpm, 122.0);
        assert!(place_anchor(&mut grid, Some(1), 4_000_000, 125.0).is_err());
        assert_eq!(grid[2], other);
    }
}
