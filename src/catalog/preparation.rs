use std::path::Path;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Double, Nullable, Text},
};

use super::{
    CensorRegion, GridAnchor, MarkKind, PositionMark, Result, TrackPreparation,
    duplicates::ensure_active_track,
    invalid,
    sqlite::{Id, PREPARATION_VERSION, check_catalog, open_for_write, open_read_only},
};

mod analysis_lock;
pub(super) mod censor;
#[cfg(feature = "desktop")]
pub(crate) use analysis_lock::AnalysisLocked;
pub(crate) use analysis_lock::ensure_analysis_unlocked;
use analysis_lock::write_analysis_lock;
pub(super) use analysis_lock::{analysis_lock_table_exists, track_analysis_locked};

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
    #[diesel(sql_type = Nullable<Text>)]
    color_json: Option<String>,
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
    AddHotCue {
        slot: usize,
        position_us: i64,
    },
    Grid {
        before: &'a [GridAnchor],
        after: &'a [GridAnchor],
    },
    /// Add a detected grid only while the file and empty grid still match.
    DetectedGrid {
        media: &'a Path,
        anchor: &'a GridAnchor,
    },
    Censor {
        before: &'a [CensorRegion],
        after: &'a [CensorRegion],
    },
    AnalysisLock {
        before: bool,
        after: bool,
    },
}

/// Read the effective cues, saved loops, beatgrid, and censor regions for a Wavebox track.
pub fn catalog_track_preparation(path: &Path, id: i64) -> Result<TrackPreparation> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        read_preparation(connection, id, version)
    })
}

pub(super) fn read_fixed_anlz_grid(path: &Path) -> Result<Option<GridAnchor>> {
    let mut analysis = rbox::anlz::Anlz::load(path)?;
    let Some(grid) = analysis.get_beat_grid()? else {
        return Ok(None);
    };
    let Some(first) = grid.beats.first() else {
        return Ok(None);
    };
    if first.tempo == 0 || !(1..=4).contains(&first.beat_number) {
        return Ok(None);
    }
    let interval_ms = 6_000_000.0 / f64::from(first.tempo);
    if grid.beats.iter().enumerate().any(|(index, beat)| {
        let measured = f64::from(beat.time) - f64::from(first.time);
        let beat_number = (usize::from(first.beat_number) - 1 + index) % 4 + 1;
        beat.tempo != first.tempo
            || usize::from(beat.beat_number) != beat_number
            || (measured - index as f64 * interval_ms).abs() > 2.0
    }) {
        return Ok(None);
    }
    Ok(Some(GridAnchor {
        start_us: (i64::from(first.time) + i64::from(grid.grid_offset())) * 1_000,
        bpm: f64::from(first.tempo) / 100.0,
        meter: "4/4".into(),
        beat: i64::from(first.beat_number),
    }))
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
        let (color, join) = if source_mark_colors_exist(connection)? {
            (
                "c.color_json",
                "LEFT JOIN source_mark_colors c ON c.track_id = m.track_id AND c.ordinal = m.ordinal",
            )
        } else {
            ("NULL", "")
        };
        sql_query(format!(
            "SELECT m.name, m.kind, m.slot, m.start_us, m.end_us, {color} AS color_json
                           FROM position_marks m {join} WHERE m.track_id = ? ORDER BY m.ordinal"
        ))
        .bind::<BigInt, _>(id)
        .load::<ImportedMark>(connection)?
        .into_iter()
        .map(|mark| {
            let kind = match mark.kind.as_str() {
                "cue" => MarkKind::Cue,
                "loop" => MarkKind::Loop,
                _ => return Err(invalid("Unknown preparation mark kind")),
            };
            Ok(PositionMark {
                name: mark.name,
                kind,
                slot: mark.slot,
                start_us: mark.start_us,
                end_us: mark.end_us,
                color: mark
                    .color_json
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?,
            })
        })
        .collect::<std::result::Result<_, _>>()?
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
    let analysis_locked = track_analysis_locked(connection, id)?;
    let censor_regions = censor::read(connection, id)?;
    Ok((
        TrackPreparation {
            marks,
            grid,
            analysis_locked,
            censor_regions,
        },
        flags,
    ))
}

fn source_mark_colors_exist(connection: &mut SqliteConnection) -> Result<bool> {
    Ok(sql_query(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'source_mark_colors') AS id",
    )
    .get_result::<Id>(connection)?
    .id != 0)
}

pub(super) fn save_source_cue_colors(
    connection: &mut SqliteConnection,
    id: i64,
    marks: &[PositionMark],
) -> Result<()> {
    if marks.iter().all(|mark| mark.color.is_none()) {
        return Ok(());
    }
    connection.batch_execute(
        "CREATE TABLE IF NOT EXISTS source_mark_colors (
            track_id INTEGER NOT NULL,
            ordinal INTEGER NOT NULL,
            color_json TEXT NOT NULL CHECK (json_valid(color_json)),
            PRIMARY KEY (track_id, ordinal),
            FOREIGN KEY (track_id, ordinal) REFERENCES position_marks(track_id, ordinal) ON DELETE CASCADE
        )",
    )?;
    for (ordinal, color) in marks
        .iter()
        .enumerate()
        .filter_map(|(ordinal, mark)| mark.color.map(|color| (ordinal, color)))
    {
        sql_query(
            "INSERT INTO source_mark_colors (track_id, ordinal, color_json) VALUES (?, ?, ?)",
        )
        .bind::<BigInt, _>(id)
        .bind::<BigInt, _>(i64::try_from(ordinal)?)
        .bind::<Text, _>(serde_json::to_string(&color)?)
        .execute(connection)?;
    }
    Ok(())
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
            ensure_analysis_unlocked(current.analysis_locked)?;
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
            if before != after {
                ensure_analysis_unlocked(current.analysis_locked)?;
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
        PreparationEdit::Censor { before, after } => {
            if current.censor_regions != before {
                return Err(stale().into());
            }
            let after = censor::ordered_regions(after.to_vec())?;
            if after != current.censor_regions {
                censor::write(connection, id, &after)?;
                current.censor_regions = after;
            }
            return Ok(current);
        }
        PreparationEdit::AnalysisLock { before, after } => {
            if current.analysis_locked != before {
                return Err(stale().into());
            }
            if before != after {
                write_analysis_lock(connection, id, after)?;
                current.analysis_locked = after;
            }
            return Ok(current);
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
