use std::path::Path;
#[cfg(feature = "desktop")]
use std::time::Duration;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Binary},
};

use super::{
    Result, invalid,
    metadata::table_exists,
    sqlite::{Id, open_read_only, update_catalog},
};

pub(crate) const PAD_COUNT: usize = 4;
pub(crate) const BANK_COUNT: usize = 4;

#[derive(QueryableByName)]
struct Assignment {
    #[diesel(sql_type = BigInt)]
    pad: i64,
    #[diesel(sql_type = BigInt)]
    track_id: i64,
}

pub(crate) fn read(path: &Path, bank: usize) -> Result<[Option<i64>; PAD_COUNT]> {
    let bank = bank_index(bank)?;
    let mut pads = [None; PAD_COUNT];
    if !path.try_exists()? {
        return Ok(pads);
    }
    open_read_only(path)?.transaction(|connection| {
        let assignments = if table_exists(connection, "sampler_bank_pads")? {
            sql_query("SELECT pad, track_id FROM sampler_bank_pads WHERE bank = ?")
                .bind::<BigInt, _>(bank)
                .load::<Assignment>(connection)?
        } else if bank == 0 && table_exists(connection, "sampler_pads")? {
            sql_query("SELECT pad, track_id FROM sampler_pads").load::<Assignment>(connection)?
        } else {
            return Ok(pads);
        };
        for assignment in assignments {
            let slot = pads
                .get_mut(usize::try_from(assignment.pad)?)
                .ok_or_else(|| invalid("Invalid sampler pad in catalog"))?;
            *slot = Some(assignment.track_id);
        }
        Ok(pads)
    })
}

pub(crate) fn assign(path: &Path, bank: usize, pad: usize, track_id: Option<i64>) -> Result<()> {
    let bank = bank_index(bank)?;
    if pad >= PAD_COUNT {
        return Err(invalid("Invalid sampler pad").into());
    }
    let pad = i64::try_from(pad)?;
    update_catalog(path, |connection| {
        ensure_bank_table(connection)?;
        if let Some(track_id) = track_id {
            let track_id = super::duplicates::resolve_duplicate_id(connection, track_id)?;
            let changed = sql_query(
                "INSERT INTO sampler_bank_pads (bank, pad, track_id)
                 SELECT ?, ?, id FROM tracks WHERE id = ? AND local_path IS NOT NULL
                 ON CONFLICT (bank, pad) DO UPDATE SET track_id = excluded.track_id",
            )
            .bind::<BigInt, _>(bank)
            .bind::<BigInt, _>(pad)
            .bind::<BigInt, _>(track_id)
            .execute(connection)?;
            if changed == 0 {
                return Err(invalid("Sampler pads require a local catalog track").into());
            }
        } else {
            sql_query("DELETE FROM sampler_bank_pads WHERE bank = ? AND pad = ?")
                .bind::<BigInt, _>(bank)
                .bind::<BigInt, _>(pad)
                .execute(connection)?;
        }
        Ok(())
    })
}

fn bank_index(bank: usize) -> Result<i64> {
    if bank >= BANK_COUNT {
        return Err(invalid("Invalid sampler bank").into());
    }
    Ok(i64::try_from(bank)?)
}

fn ensure_bank_table(connection: &mut SqliteConnection) -> Result<()> {
    if table_exists(connection, "sampler_bank_pads")? {
        return Ok(());
    }
    connection.batch_execute(
        "CREATE TABLE sampler_bank_pads (
            bank INTEGER NOT NULL CHECK (bank BETWEEN 0 AND 3),
            pad INTEGER NOT NULL CHECK (pad BETWEEN 0 AND 3),
            track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
            PRIMARY KEY (bank, pad)
        )",
    )?;
    if table_exists(connection, "sampler_pads")? {
        sql_query("INSERT INTO sampler_bank_pads (bank, pad, track_id) SELECT 0, pad, track_id FROM sampler_pads")
            .execute(connection)?;
    }
    Ok(())
}

pub(crate) const PATTERN_SLOTS: usize = 4;
pub(crate) const STEPS: usize = 16;
pub(crate) const MIN_TEMPO: u16 = 60;
pub(crate) const MAX_TEMPO: u16 = 200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Pattern {
    pub tempo: u16,
    pub steps: [u8; STEPS],
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            tempo: 120,
            steps: [0; STEPS],
        }
    }
}

impl Pattern {
    pub(crate) fn valid(self) -> bool {
        (MIN_TEMPO..=MAX_TEMPO).contains(&self.tempo)
            && self.steps.iter().all(|&step| step < 1 << PAD_COUNT)
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn step_at(self, elapsed: Duration) -> Option<usize> {
        let clock = elapsed.as_nanos() * u128::from(self.tempo) * 4;
        const MINUTE_NS: u128 = 60_000_000_000;
        if clock >= MINUTE_NS * STEPS as u128 {
            return None;
        }
        Some((((clock + MINUTE_NS / 2) / MINUTE_NS) as usize).min(STEPS - 1))
    }
}

#[derive(QueryableByName)]
struct SavedPattern {
    #[diesel(sql_type = BigInt)]
    tempo: i64,
    #[diesel(sql_type = Binary)]
    steps: Vec<u8>,
}

pub(crate) fn read_pattern(path: &Path, slot: usize) -> Result<Option<Pattern>> {
    let slot = pattern_slot(slot)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    let connection = &mut open_read_only(path)?;
    let exists = sql_query(
        "SELECT EXISTS(
            SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'sampler_patterns'
        ) AS id",
    )
    .get_result::<Id>(connection)?;
    if exists.id == 0 {
        return Ok(None);
    }
    let saved = sql_query("SELECT tempo, steps FROM sampler_patterns WHERE slot = ?")
        .bind::<BigInt, _>(slot)
        .get_result::<SavedPattern>(connection)
        .optional()?;
    saved
        .map(|saved| {
            let pattern = Pattern {
                tempo: u16::try_from(saved.tempo)?,
                steps: saved
                    .steps
                    .try_into()
                    .map_err(|_| invalid("Invalid sampler pattern length"))?,
            };
            if !pattern.valid() {
                return Err(invalid("Invalid sampler pattern").into());
            }
            Ok(pattern)
        })
        .transpose()
}

pub(crate) fn save_pattern(path: &Path, slot: usize, pattern: Pattern) -> Result<()> {
    let slot = pattern_slot(slot)?;
    if !pattern.valid() {
        return Err(invalid("Invalid sampler pattern").into());
    }
    update_catalog(path, |connection| {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS sampler_patterns (
                slot INTEGER PRIMARY KEY CHECK (slot BETWEEN 0 AND 3),
                tempo INTEGER NOT NULL CHECK (tempo BETWEEN 60 AND 200),
                steps BLOB NOT NULL CHECK (length(steps) = 16)
            )",
        )?;
        sql_query(
            "INSERT INTO sampler_patterns (slot, tempo, steps) VALUES (?, ?, ?)
             ON CONFLICT (slot) DO UPDATE SET tempo = excluded.tempo, steps = excluded.steps",
        )
        .bind::<BigInt, _>(slot)
        .bind::<BigInt, _>(i64::from(pattern.tempo))
        .bind::<Binary, _>(pattern.steps.as_slice())
        .execute(connection)?;
        Ok(())
    })
}

fn pattern_slot(slot: usize) -> Result<i64> {
    if slot >= PATTERN_SLOTS {
        return Err(invalid("Invalid sampler pattern slot").into());
    }
    Ok(i64::try_from(slot)?)
}

#[cfg(test)]
mod tests {
    use diesel::RunQueryDsl;

    use super::*;
    use crate::catalog::sqlite::update_catalog;

    #[test]
    fn patterns_store_tempo_and_all_pad_triggers_per_slot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite");
        crate::create_native_playlist(&path, "Samples").unwrap();
        assert_eq!(read_pattern(&path, 0).unwrap(), None);

        let mut pattern = Pattern {
            tempo: 137,
            ..Default::default()
        };
        pattern.steps[0] = 0b0101;
        pattern.steps[15] = 0b1000;
        save_pattern(&path, 0, pattern).unwrap();
        save_pattern(&path, 3, Pattern::default()).unwrap();
        assert_eq!(read_pattern(&path, 0).unwrap(), Some(pattern));
        assert_eq!(read_pattern(&path, 3).unwrap(), Some(Pattern::default()));
        assert_eq!(read_pattern(&path, 1).unwrap(), None);

        let mut invalid = pattern;
        invalid.steps[9] = 0b10000;
        assert!(save_pattern(&path, 0, invalid).is_err());
        assert_eq!(read_pattern(&path, 0).unwrap(), Some(pattern));
    }

    #[test]
    fn pad_assignments_reopen_and_clear_independently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite");
        crate::create_native_playlist(&path, "Samples").unwrap();
        update_catalog(&path, |connection| {
            diesel::sql_query(
                "INSERT INTO tracks (id, source_id, external_key, location, local_path)
                 SELECT 11, id, 'sample', 'file:///shot.wav', '/shot.wav' FROM sources",
            )
            .execute(connection)?;
            Ok(())
        })
        .unwrap();

        assert_eq!(read(&path, 0).unwrap(), [None; 4]);
        update_catalog(&path, |connection| {
            connection.batch_execute(
                "CREATE TABLE sampler_pads (pad INTEGER PRIMARY KEY, track_id INTEGER NOT NULL REFERENCES tracks(id));
                 INSERT INTO sampler_pads VALUES (0, 11), (3, 11);",
            )?;
            Ok(())
        }).unwrap();

        assert_eq!(read(&path, 0).unwrap(), [Some(11), None, None, Some(11)]);
        assert_eq!(read(&path, 1).unwrap(), [None; 4]);
        assert!(assign(&path, 1, 0, Some(99)).is_err());
        assign(&path, 1, 0, Some(11)).unwrap();
        assign(&path, 3, 3, Some(11)).unwrap();
        assert_eq!(read(&path, 0).unwrap(), [Some(11), None, None, Some(11)]);
        assert_eq!(read(&path, 1).unwrap(), [Some(11), None, None, None]);
        assert_eq!(read(&path, 2).unwrap(), [None; 4]);
        assert_eq!(read(&path, 3).unwrap(), [None, None, None, Some(11)]);
        assign(&path, 0, 3, None).unwrap();
        assert_eq!(read(&path, 0).unwrap(), [Some(11), None, None, None]);
        assert_eq!(read(&path, 3).unwrap(), [None, None, None, Some(11)]);
        assert!(read(&path, 4).is_err());
        assert!(assign(&path, 4, 0, None).is_err());
    }
}
