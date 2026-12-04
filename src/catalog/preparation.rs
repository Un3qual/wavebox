use std::path::Path;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Nullable, Text},
};
use serde::de::DeserializeOwned;

use super::{
    MarkKind, Result, TrackPreparation, invalid,
    sqlite::{PREPARATION_VERSION, check_catalog, open_for_write, open_read_only},
};

#[derive(Default, QueryableByName)]
struct Overrides {
    #[diesel(sql_type = Nullable<Text>)]
    marks_json: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    grid_json: Option<String>,
}

#[derive(QueryableByName)]
struct JsonList {
    #[diesel(sql_type = Text)]
    data: String,
}

/// Read the effective cues, saved loops, and beatgrid for a Wavebox track.
pub fn catalog_track_preparation(path: &Path, id: i64) -> Result<TrackPreparation> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        read_preparation(connection, id, version)
    })
}

fn read_preparation(
    connection: &mut SqliteConnection,
    id: i64,
    version: i64,
) -> Result<TrackPreparation> {
    let source = sql_query(
        "SELECT json_object(
           'marks', json((SELECT json_group_array(json_object('name', name, 'kind', kind, 'slot', slot,
               'start_us', start_us, 'end_us', end_us)) FROM
               (SELECT * FROM position_marks WHERE track_id = t.id ORDER BY ordinal))),
           'grid', json((SELECT json_group_array(json_object('start_us', start_us,
               'bpm', bpm, 'meter', meter, 'beat', beat)) FROM
               (SELECT * FROM grid_anchors WHERE track_id = t.id ORDER BY ordinal)))
         ) AS data FROM tracks t WHERE t.id = ?",
    )
    .bind::<BigInt, _>(id)
    .get_result::<JsonList>(connection)
    .optional()?
    .ok_or_else(|| invalid(format!("Track {id} is no longer in the catalog")))?;
    let mut preparation: TrackPreparation = serde_json::from_str(&source.data)?;
    if version == PREPARATION_VERSION {
        let edits =
            sql_query("SELECT marks_json, grid_json FROM preparation_edits WHERE track_id = ?")
                .bind::<BigInt, _>(id)
                .get_result::<Overrides>(connection)
                .optional()?
                .unwrap_or_default();
        apply_override(&mut preparation.marks, edits.marks_json.as_deref())?;
        apply_override(&mut preparation.grid, edits.grid_json.as_deref())?;
    }
    Ok(preparation)
}

fn apply_override<T: DeserializeOwned>(data: &mut Vec<T>, edited: Option<&str>) -> Result<()> {
    if let Some(edited) = edited {
        *data = serde_json::from_str(edited)?;
    }
    Ok(())
}

/// Save changed preparation data sets after checking that their previous values still match.
pub fn save_track_preparation(
    path: &Path,
    id: i64,
    before: &TrackPreparation,
    after: &TrackPreparation,
) -> Result<TrackPreparation> {
    let mut connection = open_for_write(path)?;
    connection.immediate_transaction::<_, Box<dyn std::error::Error + Send + Sync>, _>(|connection| {
        let version = check_catalog(connection)?;
        let mut current = read_preparation(connection, id, version)?;
        let edit_marks = before.marks != after.marks;
        let edit_grid = before.grid != after.grid;
        if (edit_marks && current.marks != before.marks) || (edit_grid && current.grid != before.grid) {
            return Err(invalid("This track's preparation changed. Review the current values before editing again.").into());
        }
        if !edit_marks && !edit_grid {
            return Ok(current);
        }
        let marks_json = if edit_marks {
            if after.marks.iter().any(|mark| {
                mark.start_us < 0 || mark.slot.is_some_and(|slot| slot < 0)
                    || match mark.kind {
                        MarkKind::Cue => mark.end_us.is_some(),
                        MarkKind::Loop => mark.end_us.is_none_or(|end| end <= mark.start_us),
                    }
            }) {
                return Err(invalid("Invalid cue or loop position").into());
            }
            current.marks.clone_from(&after.marks);
            Some(serde_json::to_string(&after.marks)?)
        } else { None };
        let grid_json = if edit_grid {
            if after.grid.iter().any(|grid| !grid.bpm.is_finite() || grid.bpm <= 0.0 || grid.beat <= 0) {
                return Err(invalid("Invalid beatgrid anchor").into());
            }
            current.grid.clone_from(&after.grid);
            Some(serde_json::to_string(&after.grid)?)
        } else { None };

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
        ).bind::<BigInt, _>(id)
            .bind::<Nullable<Text>, _>(marks_json)
            .bind::<Nullable<Text>, _>(grid_json)
            .execute(connection)?;
        Ok(current)
    })
}
