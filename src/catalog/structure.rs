use std::path::Path;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Text},
};
use serde::{Deserialize, Serialize};

use super::{
    Result,
    duplicates::ensure_active_track,
    invalid,
    metadata::table_exists,
    sqlite::{open_read_only, update_catalog},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LabelKind {
    Phrase,
    Vocal,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct StructureLabel {
    pub kind: LabelKind,
    pub start_us: i64,
    pub end_us: i64,
    pub name: String,
}

pub(crate) fn load(catalog: &Path, id: i64) -> Result<Vec<StructureLabel>> {
    open_read_only(catalog)?.transaction(|connection| read(connection, id))
}

pub(crate) fn save(
    catalog: &Path,
    id: i64,
    before: &[StructureLabel],
    after: &[StructureLabel],
) -> Result<()> {
    let json = serde_json::to_string(after)?;
    update_catalog(catalog, |connection| {
        ensure_active_track(connection, id)?;
        if read(connection, id)? != before {
            return Err(invalid("Structure labels changed since they were opened").into());
        }
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS track_structure_labels (
                track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                labels_json TEXT NOT NULL CHECK (json_valid(labels_json))
            )",
        )?;
        sql_query(
            "INSERT INTO track_structure_labels (track_id, labels_json) VALUES (?, ?)
             ON CONFLICT (track_id) DO UPDATE SET labels_json = excluded.labels_json",
        )
        .bind::<BigInt, _>(id)
        .bind::<Text, _>(&json)
        .execute(connection)?;
        Ok(())
    })
}

fn read(connection: &mut SqliteConnection, id: i64) -> Result<Vec<StructureLabel>> {
    if !table_exists(connection, "track_structure_labels")? {
        return Ok(Vec::new());
    }
    #[derive(QueryableByName)]
    struct Row {
        #[diesel(sql_type = Text)]
        labels_json: String,
    }
    match sql_query("SELECT labels_json FROM track_structure_labels WHERE track_id = ?")
        .bind::<BigInt, _>(id)
        .get_result::<Row>(connection)
        .optional()?
    {
        Some(row) => Ok(serde_json::from_str(&row.labels_json)?),
        None => Ok(Vec::new()),
    }
}
