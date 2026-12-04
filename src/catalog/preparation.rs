use std::path::Path;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Double, Nullable, Text},
};

use super::{
    GridAnchor, MarkKind, PositionMark, Result, TrackPreparation,
    duplicates::ensure_active_track,
    invalid,
    sqlite::{PREPARATION_VERSION, check_catalog, open_for_write, open_read_only},
};

#[derive(Default, QueryableByName)]
struct Overrides {
    #[diesel(sql_type = Nullable<Text>)]
    marks_json: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    grid_json: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PreparationOverrideFlags {
    pub(super) marks: bool,
    pub(super) grid: bool,
}

#[derive(QueryableByName)]
struct ExistingTrack {
    #[diesel(sql_type = BigInt)]
    id: i64,
}

#[derive(QueryableByName)]
struct ImportedMark {
    #[diesel(sql_type = Text)]
    name: String,
    #[diesel(sql_type = Text)]
    kind: String,
    #[diesel(sql_type = Nullable<BigInt>)]
    slot: Option<i64>,
    #[diesel(sql_type = BigInt)]
    start_us: i64,
    #[diesel(sql_type = Nullable<BigInt>)]
    end_us: Option<i64>,
}

#[derive(QueryableByName)]
struct ImportedAnchor {
    #[diesel(sql_type = BigInt)]
    start_us: i64,
    #[diesel(sql_type = Double)]
    bpm: f64,
    #[diesel(sql_type = Text)]
    meter: String,
    #[diesel(sql_type = BigInt)]
    beat: i64,
}

/// One preparation data set and the values the editor originally read.
pub enum PreparationEdit<'a> {
    Marks {
        before: &'a [PositionMark],
        after: &'a [PositionMark],
    },
    /// Fill a free hot-cue slot, preserving any mark already assigned to it.
    AddHotCue { slot: usize, position_us: i64 },
    Grid {
        before: &'a [GridAnchor],
        after: &'a [GridAnchor],
    },
    /// Add a detected grid only while the file and empty grid still match.
    DetectedGrid {
        media: &'a Path,
        anchor: &'a GridAnchor,
    },
}

/// Read the effective cues, saved loops, and beatgrid for a Wavebox track.
pub fn catalog_track_preparation(path: &Path, id: i64) -> Result<TrackPreparation> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        read_preparation(connection, id, version)
    })
}

pub(super) fn read_preparation(
    connection: &mut SqliteConnection,
    id: i64,
    version: i64,
) -> Result<TrackPreparation> {
    read_preparation_with_overrides(connection, id, version).map(|(preparation, _)| preparation)
}

pub(super) fn read_preparation_with_overrides(
    connection: &mut SqliteConnection,
    id: i64,
    version: i64,
) -> Result<(TrackPreparation, PreparationOverrideFlags)> {
    ensure_active_track(connection, id)?;
    let ExistingTrack { id } = sql_query("SELECT id FROM tracks WHERE id = ?")
        .bind::<BigInt, _>(id)
        .get_result::<ExistingTrack>(connection)
        .optional()?
        .ok_or_else(|| invalid(format!("Track {id} is no longer in the catalog")))?;
    let edits = if version == PREPARATION_VERSION {
        sql_query("SELECT marks_json, grid_json FROM preparation_edits WHERE track_id = ?")
            .bind::<BigInt, _>(id)
            .get_result::<Overrides>(connection)
            .optional()?
            .unwrap_or_default()
    } else {
        Overrides::default()
    };

    let flags = PreparationOverrideFlags {
        marks: edits.marks_json.is_some(),
        grid: edits.grid_json.is_some(),
    };
    let marks = if let Some(edited) = edits.marks_json {
        serde_json::from_str(&edited)?
    } else {
        sql_query("SELECT name, kind, slot, start_us, end_us FROM position_marks WHERE track_id = ? ORDER BY ordinal")
            .bind::<BigInt, _>(id).load::<ImportedMark>(connection)?
            .into_iter().map(|mark| {
                let kind = match mark.kind.as_str() {
                    "cue" => MarkKind::Cue,
                    "loop" => MarkKind::Loop,
                    _ => return Err(invalid("Unknown preparation mark kind")),
                };
                Ok(PositionMark { name: mark.name, kind, slot: mark.slot,
                    start_us: mark.start_us, end_us: mark.end_us })
            }).collect::<std::result::Result<_, _>>()?
    };
    let grid = if let Some(edited) = edits.grid_json {
        serde_json::from_str(&edited)?
    } else {
        sql_query("SELECT start_us, bpm, meter, beat FROM grid_anchors WHERE track_id = ? ORDER BY ordinal")
            .bind::<BigInt, _>(id).load::<ImportedAnchor>(connection)?
            .into_iter().map(|anchor| GridAnchor {
                start_us: anchor.start_us, bpm: anchor.bpm, meter: anchor.meter, beat: anchor.beat,
            }).collect()
    };
    Ok((TrackPreparation { marks, grid }, flags))
}

/// Save changed preparation data sets after checking that their previous values still match.
pub fn save_track_preparation(
    path: &Path,
    id: i64,
    edit: PreparationEdit<'_>,
) -> Result<TrackPreparation> {
    let mut connection = open_for_write(path)?;
    connection.immediate_transaction(|connection| save_preparation_in(connection, id, edit))
}

pub(super) fn save_preparation_in(
    connection: &mut SqliteConnection,
    id: i64,
    edit: PreparationEdit<'_>,
) -> Result<TrackPreparation> {
    save_preparation_in_with_override(connection, id, edit, false)
}

// A merge can carry a user's existing override onto a track with the same inherited value.
pub(super) fn save_preparation_in_with_override(
    connection: &mut SqliteConnection,
    id: i64,
    edit: PreparationEdit<'_>,
    keep_equal_override: bool,
) -> Result<TrackPreparation> {
    let version = check_catalog(connection)?;
    let mut current = read_preparation(connection, id, version)?;
    let stale = || {
        invalid("This track's preparation changed. Review the current values before editing again.")
    };
    let (marks_json, grid_json) = match edit {
        PreparationEdit::Marks { before, after } => {
            if current.marks != before {
                return Err(stale().into());
            }
            if before == after && !keep_equal_override {
                return Ok(current);
            }
            if after.iter().any(|mark| {
                mark.start_us < 0
                    || mark.slot.is_some_and(|slot| slot < 0)
                    || match mark.kind {
                        MarkKind::Cue => mark.end_us.is_some(),
                        MarkKind::Loop => mark.end_us.is_none_or(|end| end <= mark.start_us),
                    }
            }) {
                return Err(invalid("Invalid cue or loop position").into());
            }
            current.marks = after.to_vec();
            (Some(serde_json::to_string(after)?), None)
        }
        PreparationEdit::AddHotCue { slot, position_us } => {
            if slot >= super::HOT_CUE_COUNT || position_us < 0 {
                return Err(invalid("Invalid hot cue slot or position").into());
            }
            if current
                .marks
                .iter()
                .any(|mark| mark.slot == Some(slot as i64))
            {
                return Ok(current);
            }
            current.marks.push(PositionMark::hot_cue(slot, position_us));
            (Some(serde_json::to_string(&current.marks)?), None)
        }
        PreparationEdit::DetectedGrid { media, anchor } => {
            #[derive(QueryableByName)]
            struct Location {
                #[diesel(sql_type = Nullable<Text>)]
                local_path: Option<String>,
            }
            let stored = sql_query("SELECT local_path FROM tracks WHERE id = ?")
                .bind::<BigInt, _>(id)
                .get_result::<Location>(connection)?;
            if !current.grid.is_empty() || stored.local_path.as_deref() != media.to_str() {
                return Err(stale().into());
            }
            if anchor.start_us < 0
                || !anchor.bpm.is_finite()
                || anchor.bpm <= 0.0
                || anchor.beat <= 0
            {
                return Err(invalid("Invalid detected beatgrid anchor").into());
            }
            current.grid.push(anchor.clone());
            (None, Some(serde_json::to_string(&current.grid)?))
        }
        PreparationEdit::Grid { before, after } => {
            if current.grid != before {
                return Err(stale().into());
            }
            if before == after && !keep_equal_override {
                return Ok(current);
            }
            if after
                .iter()
                .any(|grid| !grid.bpm.is_finite() || grid.bpm <= 0.0 || grid.beat <= 0)
            {
                return Err(invalid("Invalid beatgrid anchor").into());
            }
            current.grid = after.to_vec();
            (None, Some(serde_json::to_string(after)?))
        }
    };

    if version < PREPARATION_VERSION {
        connection.batch_execute(&format!(
            "CREATE TABLE preparation_edits (
                    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                    marks_json TEXT CHECK (json_valid(marks_json)),
                    grid_json TEXT CHECK (json_valid(grid_json))
                );
                PRAGMA user_version = {PREPARATION_VERSION};"
        ))?;
    }
    sql_query(
        "INSERT INTO preparation_edits (track_id, marks_json, grid_json) VALUES (?, ?, ?)
             ON CONFLICT (track_id) DO UPDATE SET
               marks_json = coalesce(excluded.marks_json, preparation_edits.marks_json),
               grid_json = coalesce(excluded.grid_json, preparation_edits.grid_json)",
    )
    .bind::<BigInt, _>(id)
    .bind::<Nullable<Text>, _>(marks_json)
    .bind::<Nullable<Text>, _>(grid_json)
    .execute(connection)?;
    Ok(current)
}
