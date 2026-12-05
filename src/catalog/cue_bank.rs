use std::path::Path;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Text},
};
use serde::{Deserialize, Serialize};

use super::{
    HOT_CUE_COUNT, Result,
    duplicates::ensure_active_track,
    invalid,
    sqlite::{Id, open_read_only, update_catalog, write_catalog},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CueBankPoint {
    pub start_us: i64,
    pub end_us: Option<i64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CueBankEntry {
    pub track_id: i64,
    pub point: CueBankPoint,
}

#[derive(Debug, Eq, PartialEq)]
pub struct CueBank {
    pub id: i64,
    pub name: String,
    pub slots: [Option<CueBankEntry>; HOT_CUE_COUNT],
}

#[derive(QueryableByName)]
struct StoredBank {
    #[diesel(sql_type = BigInt)]
    id: i64,
    #[diesel(sql_type = Text)]
    name: String,
    #[diesel(sql_type = Text)]
    slots_json: String,
}

impl StoredBank {
    fn decode(self) -> Result<CueBank> {
        Ok(CueBank {
            id: self.id,
            name: self.name,
            slots: serde_json::from_str(&self.slots_json)?,
        })
    }
}

fn banks_exist(connection: &mut SqliteConnection) -> Result<bool> {
    Ok(
        sql_query("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'cue_banks') AS id")
            .get_result::<Id>(connection)?
            .id
            != 0,
    )
}

/// Read named cue banks in creation order. An earlier catalog has no cue banks.
pub fn catalog_cue_banks(path: &Path) -> Result<Vec<CueBank>> {
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    open_read_only(path)?.transaction(|connection| {
        if !banks_exist(connection)? {
            return Ok(Vec::new());
        }
        sql_query("SELECT id, name, slots_json FROM cue_banks ORDER BY id")
            .load::<StoredBank>(connection)?
            .into_iter()
            .map(StoredBank::decode)
            .collect()
    })
}

/// Create a named bank with eight empty slots.
pub fn create_cue_bank(path: &Path, name: &str) -> Result<i64> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(invalid("Enter a valid cue bank name").into());
    }
    let slots = serde_json::to_string(&[None::<CueBankEntry>; HOT_CUE_COUNT])?;
    write_catalog(path, |connection| {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS cue_banks (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL COLLATE NOCASE UNIQUE,
                slots_json TEXT NOT NULL CHECK (json_valid(slots_json))
            )",
        )?;
        Ok(sql_query(
            "INSERT INTO cue_banks (name, slots_json) VALUES (?, ?)
             ON CONFLICT(name) DO NOTHING RETURNING id",
        )
        .bind::<Text, _>(name)
        .bind::<Text, _>(&slots)
        .get_result::<Id>(connection)
        .optional()?
        .ok_or_else(|| invalid("A cue bank already has that name"))?
        .id)
    })
}

/// Save or clear one slot after checking the previously viewed value.
pub fn save_cue_bank_slot(
    path: &Path,
    bank_id: i64,
    slot: usize,
    before: Option<CueBankEntry>,
    after: Option<CueBankEntry>,
) -> Result<()> {
    if slot >= HOT_CUE_COUNT {
        return Err(invalid("Invalid cue bank slot").into());
    }
    if after.is_some_and(|entry| {
        let point = entry.point;
        point.start_us < 0 || point.end_us.is_some_and(|end| end <= point.start_us)
    }) {
        return Err(invalid("Invalid cue bank position or loop").into());
    }
    update_catalog(path, |connection| {
        let missing = || invalid("This cue bank is no longer in the catalog");
        if !banks_exist(connection)? {
            return Err(missing().into());
        }
        let mut bank = sql_query("SELECT id, name, slots_json FROM cue_banks WHERE id = ?")
            .bind::<BigInt, _>(bank_id)
            .get_result::<StoredBank>(connection)
            .optional()?
            .ok_or_else(missing)?
            .decode()?;
        if bank.slots[slot] != before {
            return Err(
                invalid("This cue bank slot changed. Review it before editing again.").into(),
            );
        }
        if let Some(entry) = after {
            ensure_active_track(connection, entry.track_id)?;
            if sql_query("SELECT id FROM tracks WHERE id = ?")
                .bind::<BigInt, _>(entry.track_id)
                .get_result::<Id>(connection)
                .optional()?
                .is_none()
            {
                return Err(invalid("The cue bank track is no longer in the catalog").into());
            }
        }
        bank.slots[slot] = after;
        sql_query("UPDATE cue_banks SET slots_json = ? WHERE id = ?")
            .bind::<Text, _>(serde_json::to_string(&bank.slots)?)
            .bind::<BigInt, _>(bank_id)
            .execute(connection)?;
        Ok(())
    })
}
