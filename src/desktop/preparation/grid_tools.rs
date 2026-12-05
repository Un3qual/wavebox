use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use gpui::{Context, Div, div, prelude::*, rgb};

use crate::{GridAnchor, PreparationEdit, catalog_track_preparation, save_track_preparation};

use super::{Tab, place_anchor};
use crate::desktop::{
    MUTED, PreviewDeck, Side, TrackId, WARNING, header_button, wave_pointer::WaveDeck,
};

#[derive(Clone, Copy)]
enum GridEdit {
    Nudge(i64),
    Scale(f64),
    Tempo(f64),
}

fn edit_fixed_grid(
    grid: &[GridAnchor],
    index: usize,
    edit: GridEdit,
    duration_us: i64,
) -> Option<Vec<GridAnchor>> {
    let mut edited = grid.to_vec();
    let anchor = edited.get_mut(index)?;
    match edit {
        GridEdit::Nudge(delta) => {
            anchor.start_us += delta;
            if index == 0 && anchor.start_us < 0 {
                // Keep the phase of a beat shifted before the start of the file.
                let period = 60_000_000.0 / anchor.bpm;
                let beats = (-anchor.start_us as f64 / period).ceil() as i64;
                let meter = anchor.meter.split_once('/')?.0.parse::<i64>().ok()?.max(1);
                anchor.start_us += (period * beats as f64).round() as i64;
                anchor.beat = (anchor.beat - 1 + beats).rem_euclid(meter) + 1;
            }
            let start = anchor.start_us;
            if !(0..duration_us).contains(&start)
                || index
                    .checked_sub(1)
                    .is_some_and(|previous| start <= grid[previous].start_us)
                || grid
                    .get(index + 1)
                    .is_some_and(|next| next.start_us <= start)
            {
                return None;
            }
        }
        GridEdit::Scale(factor) => anchor.bpm *= factor,
        GridEdit::Tempo(bpm) => anchor.bpm = bpm,
    }
    edited
        .get(index)
        .filter(|anchor| anchor.bpm > 0.0 && anchor.bpm <= 1_000.0)?;
    Some(edited)
}

#[derive(Default)]
struct Taps(Vec<Instant>);

impl Taps {
    fn push(&mut self, tap: Instant) {
        if let Some(previous) = self.0.last() {
            let elapsed = tap.duration_since(*previous);
            if elapsed < Duration::from_millis(140) {
                return;
            }
            if elapsed > Duration::from_secs(3) {
                self.0.clear();
            }
        }
        if self.0.len() == 6 {
            self.0.remove(0);
        }
        self.0.push(tap);
    }

    fn bpm(&self) -> Option<f64> {
        (self.0.len() >= 3).then(|| {
            let elapsed = self.0[self.0.len() - 1].duration_since(self.0[0]);
            let bpm = 60.0 * (self.0.len() - 1) as f64 / elapsed.as_secs_f64();
            (bpm * 100.0).round() / 100.0
        })
    }
}

struct Change {
    before: Vec<GridAnchor>,
    after: Vec<GridAnchor>,
}

#[derive(Default)]
struct History {
    changes: Vec<Change>,
    cursor: usize,
}

#[derive(Clone, Copy)]
enum HistoryEdit {
    Record,
    Undo,
    Redo,
}

impl History {
    fn undo(&self, current: &[GridAnchor]) -> Option<&[GridAnchor]> {
        let change = self.changes.get(self.cursor.checked_sub(1)?)?;
        (change.after == current).then_some(&change.before)
    }

    fn redo(&self, current: &[GridAnchor]) -> Option<&[GridAnchor]> {
        let change = self.changes.get(self.cursor)?;
        (change.before == current).then_some(&change.after)
    }

    fn record(&mut self, before: Vec<GridAnchor>, after: Vec<GridAnchor>) {
        if self.cursor > 0 && self.undo(&before).is_none() {
            self.changes.clear();
            self.cursor = 0;
        }
        self.changes.truncate(self.cursor);
        if self.changes.len() == 32 {
            self.changes.remove(0);
        }
        self.changes.push(Change { before, after });
        self.cursor = self.changes.len();
    }
}

#[derive(Default)]
pub(in crate::desktop) struct GridTools {
    pub(in crate::desktop) live_side: Option<Side>,
    taps: Option<(WaveDeck, i64, Taps)>,
    history: BTreeMap<i64, History>,
}

#[derive(Clone, Copy)]
enum Command {
    Tap,
    ApplyTap,
    Edit(GridEdit),
    Downbeat,
    Metronome,
    Undo,
    Redo,
}

impl PreviewDeck {
    pub(super) fn record_preview_grid(
        &mut self,
        after: Vec<GridAnchor>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some((loaded, _)) = self.grid_deck(WaveDeck::Preview) else {
            return;
        };
        let TrackId::Catalog(id) = loaded.track.id else {
            return;
        };
        self.save_grid(WaveDeck::Preview, id, after, index, HistoryEdit::Record, cx);
    }

    fn grid_tap_bpm(&self, target: WaveDeck, id: i64) -> Option<f64> {
        self.editor
            .grid_tools
            .taps
            .as_ref()
            .filter(|(deck, track, _)| *deck == target && *track == id)
            .and_then(|(_, _, taps)| taps.bpm())
    }

    fn apply_grid_tool(
        &mut self,
        target: WaveDeck,
        id: i64,
        command: Command,
        cx: &mut Context<Self>,
    ) {
        let Some((loaded, transport)) = self.grid_deck(target) else {
            return;
        };
        if loaded.track.id != TrackId::Catalog(id) || self.editor.saving {
            return;
        }
        let Some(prep) = loaded.preparation.as_ref() else {
            return;
        };
        let grid = &prep.grid;
        if matches!(command, Command::Metronome) {
            let level = (transport.metronome_level() + 1) % 4;
            self.set_grid_metronome(target, level);
            cx.notify();
            return;
        }
        if prep.analysis_locked {
            return;
        }
        let position = loaded.audio.duration_at(transport.frame()).as_micros() as i64;
        let duration = loaded.audio.duration_at(loaded.audio.frames).as_micros() as i64;
        let index = if target == WaveDeck::Preview {
            self.editor.anchor
        } else {
            grid.partition_point(|anchor| anchor.start_us <= position)
                .saturating_sub(1)
        };
        let (edited, index, history_edit) = match command {
            Command::Tap => {
                let taps = self
                    .editor
                    .grid_tools
                    .taps
                    .get_or_insert_with(|| (target, id, Taps::default()));
                if taps.0 != target || taps.1 != id {
                    *taps = (target, id, Taps::default());
                }
                taps.2.push(Instant::now());
                cx.notify();
                return;
            }
            Command::ApplyTap => {
                let Some(bpm) = self.grid_tap_bpm(target, id) else {
                    return;
                };
                if grid.is_empty() {
                    let mut edited = Vec::new();
                    let Ok(index) = place_anchor(&mut edited, None, position, bpm) else {
                        return;
                    };
                    (Some(edited), index, HistoryEdit::Record)
                } else {
                    (
                        edit_fixed_grid(grid, index, GridEdit::Tempo(bpm), duration),
                        index,
                        HistoryEdit::Record,
                    )
                }
            }
            Command::Edit(edit) => (
                edit_fixed_grid(grid, index, edit, duration),
                index,
                HistoryEdit::Record,
            ),
            Command::Downbeat => {
                let mut edited = grid.to_vec();
                let index = match place_anchor(
                    &mut edited,
                    (!grid.is_empty()).then_some(index),
                    position,
                    loaded.track.bpm.unwrap_or(120.0),
                ) {
                    Ok(index) => index,
                    Err(error) => {
                        self.preparation_notice(error, cx);
                        return;
                    }
                };
                (Some(edited), index, HistoryEdit::Record)
            }
            Command::Undo | Command::Redo => {
                let Some(history) = self.editor.grid_tools.history.get(&id) else {
                    return;
                };
                let (edit, grid) = if matches!(command, Command::Undo) {
                    (HistoryEdit::Undo, history.undo(grid))
                } else {
                    (HistoryEdit::Redo, history.redo(grid))
                };
                (grid.map(<[GridAnchor]>::to_vec), index, edit)
            }
            Command::Metronome => return,
        };
        if let Some(edited) = edited {
            self.save_grid(target, id, edited, index, history_edit, cx);
        } else {
            self.preparation_notice(
                "The adjustment would move outside the track or cross another grid anchor",
                cx,
            );
        }
    }

    fn save_grid(
        &mut self,
        target: WaveDeck,
        id: i64,
        after: Vec<GridAnchor>,
        index: usize,
        history_edit: HistoryEdit,
        cx: &mut Context<Self>,
    ) {
        let Some((loaded, _)) = self.grid_deck(target) else {
            return;
        };
        let Some(prep) = loaded.preparation.as_ref() else {
            return;
        };
        if self.editor.saving || prep.analysis_locked || prep.grid == after {
            return;
        }
        let before = prep.grid.clone();
        self.editor.saving = true;
        self.editor.notice = None;
        let catalog = self.library.path.clone();
        let destination = catalog.clone();
        cx.notify();
        cx.spawn(async move |view, cx| {
            let (before, saved, refreshed) = cx
                .background_executor()
                .spawn(async move {
                    let saved = save_track_preparation(
                        &destination,
                        id,
                        PreparationEdit::Grid {
                            before: &before,
                            after: &after,
                        },
                    );
                    let refreshed = if saved.is_err() {
                        catalog_track_preparation(&destination, id).ok()
                    } else {
                        None
                    };
                    (before, saved, refreshed)
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                if deck.library.path != catalog {
                    return;
                }
                deck.editor.saving = false;
                let previewing = deck
                    .loaded
                    .as_ref()
                    .is_some_and(|loaded| loaded.track.id == TrackId::Catalog(id));
                match saved {
                    Ok(saved) => {
                        let history = deck.editor.grid_tools.history.entry(id).or_default();
                        match history_edit {
                            HistoryEdit::Record => history.record(before, saved.grid.clone()),
                            HistoryEdit::Undo => history.cursor -= 1,
                            HistoryEdit::Redo => history.cursor += 1,
                        }
                        let count = saved.grid.len();
                        let refresh_marks = previewing
                            && deck
                                .preparation()
                                .is_some_and(|prep| prep.marks != saved.marks);
                        deck.show_saved_preparation(id, saved, cx);
                        if previewing {
                            deck.editor.anchor = index.min(count.saturating_sub(1));
                            deck.sync_tempo(cx);
                            if refresh_marks {
                                deck.reset_editor(None, cx);
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(saved) = refreshed {
                            deck.show_saved_preparation(id, saved, cx);
                        }
                        let message = format!("Could not save beatgrid: {error}");
                        deck.preparation_notice(&message, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::desktop) fn render_grid_tools(
        &self,
        target: WaveDeck,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some((loaded, transport)) = self.grid_deck(target) else {
            return div();
        };
        let (TrackId::Catalog(id), Some(prep)) = (loaded.track.id, loaded.preparation.as_ref())
        else {
            return div();
        };
        let grid = &prep.grid;
        let no_grid = grid.is_empty();
        let can_edit = !self.editor.saving && !prep.analysis_locked;
        let tap_bpm = self.grid_tap_bpm(target, id);
        let history = self.editor.grid_tools.history.get(&id);
        let level = ["Click off", "Click low", "Click mid", "Click high"]
            [usize::from(transport.metronome_level())];
        let controls = [
            ("grid-tap", "Tap BPM", Command::Tap, can_edit),
            (
                "grid-apply-tap",
                "Apply tap",
                Command::ApplyTap,
                can_edit && tap_bpm.is_some(),
            ),
            (
                "grid-nudge-left",
                "−1 ms",
                Command::Edit(GridEdit::Nudge(-1_000)),
                can_edit && !no_grid,
            ),
            (
                "grid-nudge-right",
                "+1 ms",
                Command::Edit(GridEdit::Nudge(1_000)),
                can_edit && !no_grid,
            ),
            (
                "grid-half",
                "½ BPM",
                Command::Edit(GridEdit::Scale(0.5)),
                can_edit && !no_grid,
            ),
            (
                "grid-double",
                "2× BPM",
                Command::Edit(GridEdit::Scale(2.0)),
                can_edit && !no_grid,
            ),
            (
                "grid-undo",
                "Undo",
                Command::Undo,
                can_edit && history.is_some_and(|history| history.undo(grid).is_some()),
            ),
            (
                "grid-redo",
                "Redo",
                Command::Redo,
                can_edit && history.is_some_and(|history| history.redo(grid).is_some()),
            ),
            (
                "grid-metronome",
                level,
                Command::Metronome,
                !no_grid && !self.editor.saving,
            ),
        ];
        let button =
            |(id_key, label, command, enabled): (&'static str, &'static str, Command, bool)| {
                header_button(id_key, label)
                    .h_6()
                    .px_1()
                    .text_xs()
                    .when(!enabled, |button| button.opacity(0.45).cursor_default())
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        if enabled {
                            deck.apply_grid_tool(target, id, command, cx);
                        }
                    }))
            };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .when(target != WaveDeck::Preview, |row| {
                row.child(button((
                    "grid-downbeat",
                    "Set downbeat",
                    Command::Downbeat,
                    can_edit,
                )))
            })
            .children(controls.map(button))
            .when_some(tap_bpm, |row, bpm| {
                row.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("{bpm:.2} tapped")),
                )
            })
            .when(target != WaveDeck::Preview, |row| {
                row.when_some(self.editor.notice.clone(), |row, notice| {
                    row.child(div().text_xs().text_color(rgb(WARNING)).child(notice))
                })
            })
    }

    pub(in crate::desktop) fn toggle_deck_grid(&mut self, side: Side, cx: &mut Context<Self>) {
        let previous = self.editor.grid_tools.live_side;
        self.close_deck_grid();
        self.editor.grid_tools.live_side = (previous != Some(side)).then_some(side);
        self.editor.notice = None;
        cx.notify();
    }

    pub(in crate::desktop) fn close_deck_grid(&mut self) {
        if let Some(side) = self.editor.grid_tools.live_side.take() {
            self.set_grid_metronome(WaveDeck::Performance(side), 0);
        }
    }

    pub(super) fn set_preparation_tab(&mut self, selected: Tab) {
        if selected != Tab::Beatgrid {
            self.set_grid_metronome(WaveDeck::Preview, 0);
        }
        self.editor.tab = selected;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(start_us: i64, bpm: f64) -> GridAnchor {
        GridAnchor {
            start_us,
            bpm,
            meter: "4/4".into(),
            beat: 1,
        }
    }

    #[test]
    fn fixed_grid_edits_leave_other_imported_anchors_alone() {
        let grid = [anchor(50_000, 120.0), anchor(1_000_000, 130.0)];
        let nudged = edit_fixed_grid(&grid, 0, GridEdit::Nudge(1_000), 2_000_000).unwrap();
        assert_eq!(nudged, vec![anchor(51_000, 120.0), grid[1].clone()]);
        assert!(edit_fixed_grid(&grid, 1, GridEdit::Nudge(-960_000), 2_000_000).is_none());
        let halved = edit_fixed_grid(&grid, 1, GridEdit::Scale(0.5), 2_000_000).unwrap();
        assert_eq!(halved, vec![grid[0].clone(), anchor(1_000_000, 65.0)]);
    }

    #[test]
    fn tap_counts_only_consecutive_taps_at_musical_intervals() {
        let base = Instant::now();
        let mut taps = Taps::default();
        for ms in [0, 500, 1_000, 1_500] {
            taps.push(base + Duration::from_millis(ms));
        }
        assert_eq!(taps.bpm(), Some(120.0));
        taps.push(base + Duration::from_secs(5));
        assert_eq!(taps.bpm(), None);
    }

    #[test]
    fn grid_undo_checks_the_saved_revision_and_drops_redo_after_a_new_edit() {
        let original = vec![anchor(0, 120.0)];
        let changed = vec![anchor(1_000, 120.0)];
        let elsewhere = vec![anchor(0, 125.0)];
        let mut history = History::default();
        history.record(original.clone(), changed.clone());
        assert_eq!(history.undo(&changed), Some(original.as_slice()));
        assert!(history.undo(&elsewhere).is_none());
        history.cursor -= 1;
        assert_eq!(history.redo(&original), Some(changed.as_slice()));
        history.record(original, elsewhere.clone());
        assert!(history.redo(&elsewhere).is_none());
    }
}
