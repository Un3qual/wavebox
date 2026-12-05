use std::path::Path;
#[cfg(feature = "desktop")]
use std::time::Duration;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Binary, Nullable, Text},
};

use super::{
    Result, invalid,
    metadata::table_exists,
    sqlite::{Id, open_read_only, update_catalog},
};

pub(crate) const PAD_COUNT: usize = 16;
pub(crate) const BANK_COUNT: usize = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i64)]
pub(crate) enum PlaybackMode {
    OneShot = 0,
    Gate = 1,
    Loop = 2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SampleRegion {
    pub start_us: i64,
    pub end_us: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PadAssignment {
    pub track_id: i64,
    pub mode: PlaybackMode,
    pub region: Option<SampleRegion>,
    pub mix: PadMix,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PadMix {
    pub gain: u8,
    pub sync: bool,
}

impl Default for PadMix {
    fn default() -> Self {
        Self {
            gain: 100,
            sync: false,
        }
    }
}

impl PadAssignment {
    pub(crate) fn one_shot(track_id: i64) -> Self {
        Self {
            track_id,
            mode: PlaybackMode::OneShot,
            region: None,
            mix: PadMix::default(),
        }
    }
}

#[derive(QueryableByName)]
struct AssignmentRow {
    #[diesel(sql_type = BigInt)]
    pad: i64,
    #[diesel(sql_type = BigInt)]
    track_id: i64,
    #[diesel(sql_type = BigInt)]
    playback_mode: i64,
    #[diesel(sql_type = BigInt)]
    start_us: i64,
    #[diesel(sql_type = Nullable<BigInt>)]
    end_us: Option<i64>,
    #[diesel(sql_type = BigInt)]
    gain: i64,
    #[diesel(sql_type = BigInt)]
    beat_sync: i64,
}

pub(crate) fn read(path: &Path, bank: usize) -> Result<[Option<PadAssignment>; PAD_COUNT]> {
    let bank = bank_index(bank)?;
    let mut pads = [None; PAD_COUNT];
    if !path.try_exists()? {
        return Ok(pads);
    }
    open_read_only(path)?.transaction(|connection| {
        let assignments = if table_exists(connection, "sampler_bank_pads")? {
            let query = if has_column(connection, "sampler_bank_pads", "gain")? {
                "SELECT pad, track_id, playback_mode, start_us, end_us, gain, beat_sync FROM sampler_bank_pads WHERE bank = ?"
            } else if has_column(connection, "sampler_bank_pads", "playback_mode")? {
                "SELECT pad, track_id, playback_mode, start_us, end_us, 100 AS gain, 0 AS beat_sync FROM sampler_bank_pads WHERE bank = ?"
            } else {
                "SELECT pad, track_id, 0 AS playback_mode, 0 AS start_us, NULL AS end_us, 100 AS gain, 0 AS beat_sync FROM sampler_bank_pads WHERE bank = ?"
            };
            sql_query(query).bind::<BigInt, _>(bank).load::<AssignmentRow>(connection)?
        } else if bank == 0 && table_exists(connection, "sampler_pads")? {
            sql_query("SELECT pad, track_id, 0 AS playback_mode, 0 AS start_us, NULL AS end_us, 100 AS gain, 0 AS beat_sync FROM sampler_pads")
                .load::<AssignmentRow>(connection)?
        } else {
            return Ok(pads);
        };
        for assignment in assignments {
            let slot = pads
                .get_mut(usize::try_from(assignment.pad)?)
                .ok_or_else(|| invalid("Invalid sampler pad in catalog"))?;
            let mode = match assignment.playback_mode {
                0 => PlaybackMode::OneShot,
                1 => PlaybackMode::Gate,
                2 => PlaybackMode::Loop,
                _ => return Err(invalid("Invalid sampler playback mode in catalog").into()),
            };
            *slot = Some(PadAssignment {
                track_id: assignment.track_id,
                mode,
                region: assignment.end_us.map(|end_us| SampleRegion {
                    start_us: assignment.start_us,
                    end_us,
                }),
                mix: PadMix { gain: u8::try_from(assignment.gain)?, sync: assignment.beat_sync != 0 },
            });
        }
        Ok(pads)
    })
}

pub(crate) fn assign(
    path: &Path,
    bank: usize,
    pad: usize,
    assignment: Option<PadAssignment>,
) -> Result<()> {
    let bank = bank_index(bank)?;
    let pad = pad_index(pad)?;
    update_catalog(path, |connection| {
        ensure_bank_table(connection)?;
        if let Some(assignment) = assignment {
            let track_id =
                super::duplicates::resolve_duplicate_id(connection, assignment.track_id)?;
            let changed = sql_query(
                "INSERT INTO sampler_bank_pads (bank, pad, track_id, playback_mode, start_us, end_us, gain, beat_sync)
                 SELECT ?, ?, id, ?, ?, ?, ?, ? FROM tracks WHERE id = ? AND local_path IS NOT NULL
                 ON CONFLICT (bank, pad) DO UPDATE SET track_id = excluded.track_id,
                     playback_mode = excluded.playback_mode, start_us = excluded.start_us,
                     end_us = excluded.end_us, gain = excluded.gain, beat_sync = excluded.beat_sync",
            )
            .bind::<BigInt, _>(bank)
            .bind::<BigInt, _>(pad)
            .bind::<BigInt, _>(assignment.mode as i64)
            .bind::<BigInt, _>(assignment.region.map_or(0, |region| region.start_us))
            .bind::<Nullable<BigInt>, _>(assignment.region.map(|region| region.end_us))
            .bind::<BigInt, _>(i64::from(assignment.mix.gain))
            .bind::<BigInt, _>(i64::from(assignment.mix.sync))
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

pub(crate) fn assign_empty(path: &Path, bank: usize, ids: &[i64]) -> Result<Vec<(usize, i64)>> {
    let bank = bank_index(bank)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    update_catalog(path, |connection| {
        ensure_bank_table(connection)?;
        let used = sql_query("SELECT pad AS id FROM sampler_bank_pads WHERE bank = ?")
            .bind::<BigInt, _>(bank)
            .load::<Id>(connection)?;
        let mut available =
            (0..PAD_COUNT).filter(|&pad| !used.iter().any(|row| row.id == pad as i64));
        let mut assigned = Vec::new();
        let mut slot = available.next();
        for &id in ids {
            let Some(pad) = slot else { break };
            let track = super::duplicates::resolve_duplicate_id(connection, id)?;
            let change = sql_query(
                "INSERT INTO sampler_bank_pads (bank, pad, track_id)
                 SELECT ?, ?, id FROM tracks WHERE id = ? AND local_path IS NOT NULL",
            )
            .bind::<BigInt, _>(bank)
            .bind::<BigInt, _>(pad as i64)
            .bind::<BigInt, _>(track)
            .execute(connection)?;
            if change > 0 {
                assigned.push((pad, id));
                slot = available.next();
            }
        }
        Ok(assigned)
    })
}

#[cfg(any(test, feature = "desktop"))]
pub(crate) fn set_mode(path: &Path, bank: usize, pad: usize, mode: PlaybackMode) -> Result<()> {
    let bank = bank_index(bank)?;
    let pad = pad_index(pad)?;
    update_catalog(path, |connection| {
        ensure_bank_table(connection)?;
        let changed =
            sql_query("UPDATE sampler_bank_pads SET playback_mode = ? WHERE bank = ? AND pad = ?")
                .bind::<BigInt, _>(mode as i64)
                .bind::<BigInt, _>(bank)
                .bind::<BigInt, _>(pad)
                .execute(connection)?;
        if changed == 0 {
            return Err(invalid("Assign a track before changing the sampler mode").into());
        }
        Ok(())
    })
}

#[cfg(any(test, feature = "desktop"))]
pub(crate) fn set_mix(path: &Path, bank: usize, pad: usize, mix: PadMix) -> Result<()> {
    let bank = bank_index(bank)?;
    let pad = pad_index(pad)?;
    update_catalog(path, |connection| {
        ensure_bank_table(connection)?;
        let changed = sql_query(
            "UPDATE sampler_bank_pads SET gain = ?, beat_sync = ? WHERE bank = ? AND pad = ?",
        )
        .bind::<BigInt, _>(i64::from(mix.gain))
        .bind::<BigInt, _>(i64::from(mix.sync))
        .bind::<BigInt, _>(bank)
        .bind::<BigInt, _>(pad)
        .execute(connection)?;
        if changed == 0 {
            return Err(invalid("Assign a track before changing the sampler slot mix").into());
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

fn pad_index(pad: usize) -> Result<i64> {
    if pad >= PAD_COUNT {
        return Err(invalid("Invalid sampler pad").into());
    }
    Ok(i64::try_from(pad)?)
}

fn has_column(connection: &mut SqliteConnection, table: &str, column: &str) -> Result<bool> {
    Ok(
        sql_query("SELECT 1 AS id FROM pragma_table_info(?) WHERE name = ?")
            .bind::<Text, _>(table)
            .bind::<Text, _>(column)
            .get_result::<Id>(connection)
            .optional()?
            .is_some(),
    )
}

fn ensure_bank_table(connection: &mut SqliteConnection) -> Result<()> {
    if !table_exists(connection, "sampler_bank_pads")? {
        create_bank_table(connection)?;
        if table_exists(connection, "sampler_pads")? {
            sql_query("INSERT INTO sampler_bank_pads (bank, pad, track_id) SELECT 0, pad, track_id FROM sampler_pads")
                .execute(connection)?;
        }
    } else if !has_column(connection, "sampler_bank_pads", "gain")? {
        let has_modes = has_column(connection, "sampler_bank_pads", "playback_mode")?;
        connection
            .batch_execute("ALTER TABLE sampler_bank_pads RENAME TO previous_sampler_bank_pads")?;
        create_bank_table(connection)?;
        let copy = if has_modes {
            "INSERT INTO sampler_bank_pads (bank, pad, track_id, playback_mode, start_us, end_us)
                SELECT bank, pad, track_id, playback_mode, start_us, end_us FROM previous_sampler_bank_pads"
        } else {
            "INSERT INTO sampler_bank_pads (bank, pad, track_id) SELECT bank, pad, track_id FROM previous_sampler_bank_pads"
        };
        connection.batch_execute(copy)?;
        connection.batch_execute("DROP TABLE previous_sampler_bank_pads")?;
    }
    Ok(())
}

fn create_bank_table(connection: &mut SqliteConnection) -> Result<()> {
    connection.batch_execute(
        "CREATE TABLE sampler_bank_pads (
            bank INTEGER NOT NULL CHECK (bank BETWEEN 0 AND 3),
            pad INTEGER NOT NULL CHECK (pad BETWEEN 0 AND 15),
            track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
            playback_mode INTEGER NOT NULL DEFAULT 0 CHECK (playback_mode BETWEEN 0 AND 2),
            start_us INTEGER NOT NULL DEFAULT 0 CHECK (start_us >= 0),
            end_us INTEGER CHECK (end_us > start_us),
            gain INTEGER NOT NULL DEFAULT 100 CHECK (gain BETWEEN 0 AND 150),
            beat_sync INTEGER NOT NULL DEFAULT 0 CHECK (beat_sync IN (0, 1)),
            PRIMARY KEY (bank, pad)
        )",
    )?;
    Ok(())
}

pub(crate) const PATTERN_SLOTS: usize = 4;
pub(crate) const STEPS_PER_BAR: usize = 16;
pub(crate) const MAX_STEPS: usize = STEPS_PER_BAR * 4;
pub(crate) const MIN_TEMPO: u16 = 60;
pub(crate) const MAX_TEMPO: u16 = 200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Pattern {
    pub tempo: u16,
    pub bars: u8,
    pub steps: [u16; MAX_STEPS],
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            tempo: 120,
            bars: 1,
            steps: [0; MAX_STEPS],
        }
    }
}

impl Pattern {
    pub(crate) fn valid(self) -> bool {
        (MIN_TEMPO..=MAX_TEMPO).contains(&self.tempo)
            && matches!(self.bars, 1 | 2 | 4)
            && self.steps[self.step_count()..]
                .iter()
                .all(|&step| step == 0)
    }

    pub(crate) fn step_count(&self) -> usize {
        usize::from(self.bars) * STEPS_PER_BAR
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn step_at(self, elapsed: Duration) -> Option<usize> {
        let clock = elapsed.as_nanos() * u128::from(self.tempo) * 4;
        const MINUTE_NS: u128 = 60_000_000_000;
        let end = self.step_count();
        if clock >= MINUTE_NS * end as u128 {
            return None;
        }
        Some((((clock + MINUTE_NS / 2) / MINUTE_NS) as usize).min(end - 1))
    }
}

#[derive(QueryableByName)]
struct SavedPattern {
    #[diesel(sql_type = BigInt)]
    tempo: i64,
    #[diesel(sql_type = Binary)]
    steps: Vec<u8>,
    #[diesel(sql_type = BigInt)]
    bars: i64,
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
    let query = if has_column(connection, "sampler_patterns", "bars")? {
        "SELECT tempo, steps, bars FROM sampler_patterns WHERE slot = ?"
    } else {
        "SELECT tempo, steps, 1 AS bars FROM sampler_patterns WHERE slot = ?"
    };
    let saved = sql_query(query)
        .bind::<BigInt, _>(slot)
        .get_result::<SavedPattern>(connection)
        .optional()?;
    saved
        .map(|saved| {
            let mut pattern = Pattern {
                tempo: u16::try_from(saved.tempo)?,
                bars: u8::try_from(saved.bars)?,
                ..Pattern::default()
            };
            if !pattern.valid() {
                return Err(invalid("Invalid sampler pattern").into());
            }
            let count = pattern.step_count();
            if saved.bars == 1 && saved.steps.len() == STEPS_PER_BAR {
                for (step, value) in pattern.steps.iter_mut().zip(saved.steps) {
                    *step = u16::from(value);
                }
            } else if saved.steps.len() == count * 2 {
                for (step, pair) in pattern.steps.iter_mut().zip(saved.steps.chunks_exact(2)) {
                    *step = u16::from_le_bytes([pair[0], pair[1]]);
                }
            } else {
                return Err(invalid("Invalid sampler pattern length").into());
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
        ensure_pattern_table(connection)?;
        let bytes: Vec<_> = pattern.steps[..pattern.step_count()]
            .iter()
            .flat_map(|step| step.to_le_bytes())
            .collect();
        sql_query(
            "INSERT INTO sampler_patterns (slot, tempo, steps, bars) VALUES (?, ?, ?, ?)
             ON CONFLICT (slot) DO UPDATE SET tempo = excluded.tempo, steps = excluded.steps, bars = excluded.bars",
        )
        .bind::<BigInt, _>(slot)
        .bind::<BigInt, _>(i64::from(pattern.tempo))
        .bind::<Binary, _>(bytes)
        .bind::<BigInt, _>(i64::from(pattern.bars))
        .execute(connection)?;
        Ok(())
    })
}

fn ensure_pattern_table(connection: &mut SqliteConnection) -> Result<()> {
    if has_column(connection, "sampler_patterns", "bars")? {
        return Ok(());
    }
    let legacy = table_exists(connection, "sampler_patterns")?;
    if legacy {
        connection
            .batch_execute("ALTER TABLE sampler_patterns RENAME TO previous_sampler_patterns")?;
    }
    connection.batch_execute(
        "CREATE TABLE sampler_patterns (
            slot INTEGER PRIMARY KEY CHECK (slot BETWEEN 0 AND 3),
            tempo INTEGER NOT NULL CHECK (tempo BETWEEN 60 AND 200),
            bars INTEGER NOT NULL CHECK (bars IN (1, 2, 4)),
            steps BLOB NOT NULL CHECK (length(steps) = bars * 32 OR (bars = 1 AND length(steps) = 16))
        )",
    )?;
    if legacy {
        connection.batch_execute(
            "INSERT INTO sampler_patterns (slot, tempo, steps, bars)
                SELECT slot, tempo, steps, 1 FROM previous_sampler_patterns;
             DROP TABLE previous_sampler_patterns",
        )?;
    }
    Ok(())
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
    fn bulk_assignment_leaves_occupied_pads_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite");
        crate::create_native_playlist(&path, "Samples").unwrap();
        update_catalog(&path, |connection| {
            connection.batch_execute(
                "INSERT INTO tracks (id, source_id, external_key, location, local_path)
                   SELECT 41, id, 'old', 'file:///old.wav', '/old.wav' FROM sources;
                 INSERT INTO tracks (id, source_id, external_key, location, local_path)
                   SELECT 42, id, 'first', 'file:///first.wav', '/first.wav' FROM sources;
                 INSERT INTO tracks (id, source_id, external_key, location, local_path)
                   SELECT 43, id, 'second', 'file:///second.wav', '/second.wav' FROM sources;",
            )?;
            Ok(())
        })
        .unwrap();
        assign(&path, 1, 1, Some(PadAssignment::one_shot(41))).unwrap();
        assert_eq!(
            assign_empty(&path, 1, &[42, 999, 43]).unwrap(),
            [(0, 42), (2, 43)]
        );
        let pads = read(&path, 1).unwrap();
        assert_eq!(
            pads[..3],
            [42, 41, 43].map(|id| Some(PadAssignment::one_shot(id)))
        );
    }

    #[test]
    fn legacy_sample_bank_keeps_existing_assignments_and_accepts_pad_sixteen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite");
        crate::create_native_playlist(&path, "Samples").unwrap();
        update_catalog(&path, |connection| {
            connection.batch_execute(
                "INSERT INTO tracks (id, source_id, external_key, location, local_path)
                   SELECT 41, id, 'sample', 'file:///shot.wav', '/shot.wav' FROM sources;
                 CREATE TABLE sampler_bank_pads (
                   bank INTEGER NOT NULL, pad INTEGER NOT NULL CHECK (pad BETWEEN 0 AND 3),
                   track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                   playback_mode INTEGER NOT NULL, start_us INTEGER NOT NULL, end_us INTEGER,
                   PRIMARY KEY (bank, pad));
                 INSERT INTO sampler_bank_pads VALUES (0, 2, 41, 2, 500000, 750000);",
            )?;
            Ok(())
        })
        .unwrap();
        let legacy = read(&path, 0).unwrap()[2].unwrap();
        assert_eq!(legacy.mode, PlaybackMode::Loop);
        assert_eq!(legacy.mix, PadMix::default());
        assign(&path, 0, 15, Some(legacy)).unwrap();
        let settings = PadMix {
            gain: 60,
            sync: true,
        };
        set_mix(&path, 0, 15, settings).unwrap();
        let pads = read(&path, 0).unwrap();
        assert_eq!(pads[2], Some(legacy));
        assert_eq!(pads[15].unwrap().mix, settings);
        assert!(set_mix(&path, 0, 16, settings).is_err());
    }

    #[test]
    fn widened_sampler_patterns_keep_legacy_beats_and_save_four_bars() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite");
        crate::create_native_playlist(&path, "Samples").unwrap();
        update_catalog(&path, |connection| {
            connection.batch_execute(
                "CREATE TABLE sampler_patterns (slot INTEGER PRIMARY KEY, tempo INTEGER NOT NULL,
                     steps BLOB NOT NULL CHECK (length(steps) = 16));
                 INSERT INTO sampler_patterns VALUES (0, 111, X'04000000000000000000000000000002');",
            )?;
            Ok(())
        }).unwrap();
        let legacy = read_pattern(&path, 0).unwrap().unwrap();
        assert_eq!(
            (legacy.bars, legacy.tempo, legacy.steps[0], legacy.steps[15]),
            (1, 111, 4, 2)
        );
        let mut extended = Pattern {
            bars: 4,
            ..Pattern::default()
        };
        extended.steps[63] = 1 << 15;
        save_pattern(&path, 1, extended).unwrap();
        assert_eq!(read_pattern(&path, 0).unwrap(), Some(legacy));
        assert_eq!(read_pattern(&path, 1).unwrap(), Some(extended));
    }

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
        invalid.steps[17] = 0b10000;
        assert!(save_pattern(&path, 0, invalid).is_err());
        assert_eq!(read_pattern(&path, 0).unwrap(), Some(pattern));
    }

    #[test]
    fn existing_bank_pads_default_to_one_shot_and_modes_and_regions_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite");
        crate::create_native_playlist(&path, "Samples").unwrap();
        update_catalog(&path, |connection| {
            connection.batch_execute(
                "INSERT INTO tracks (id, source_id, external_key, location, local_path)
                 SELECT 11, id, 'sample', 'file:///shot.wav', '/shot.wav' FROM sources;
                 CREATE TABLE sampler_bank_pads (
                     bank INTEGER NOT NULL,
                     pad INTEGER NOT NULL,
                     track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                     PRIMARY KEY (bank, pad)
                 );
                 INSERT INTO sampler_bank_pads VALUES (0, 0, 11), (1, 0, 11);",
            )?;
            Ok(())
        })
        .unwrap();

        let shot = PadAssignment::one_shot(11);
        assert_eq!(read(&path, 0).unwrap()[0], Some(shot));
        set_mode(&path, 0, 0, PlaybackMode::Gate).unwrap();
        assert_eq!(read(&path, 0).unwrap()[0].unwrap().mode, PlaybackMode::Gate);
        assert_eq!(read(&path, 1).unwrap()[0], Some(shot));
        assert!(set_mode(&path, 1, 3, PlaybackMode::Loop).is_err());

        let captured = PadAssignment {
            track_id: 11,
            mode: PlaybackMode::Loop,
            region: Some(SampleRegion {
                start_us: 500_000,
                end_us: 750_000,
            }),
            mix: PadMix::default(),
        };
        assign(&path, 3, 2, Some(captured)).unwrap();
        assert_eq!(read(&path, 3).unwrap()[2], Some(captured));
        set_mode(&path, 3, 2, PlaybackMode::Gate).unwrap();
        assert_eq!(read(&path, 3).unwrap()[2].unwrap().region, captured.region);
        assign(&path, 3, 2, Some(shot)).unwrap();
        assert_eq!(read(&path, 3).unwrap()[2], Some(shot));
        assign(&path, 3, 2, None).unwrap();
        assert_eq!(read(&path, 3).unwrap()[2], None);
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

        assert_eq!(read(&path, 0).unwrap(), [None; PAD_COUNT]);
        update_catalog(&path, |connection| {
            connection.batch_execute(
                "CREATE TABLE sampler_pads (pad INTEGER PRIMARY KEY, track_id INTEGER NOT NULL REFERENCES tracks(id));
                 INSERT INTO sampler_pads VALUES (0, 11), (3, 11);",
            )?;
            Ok(())
        }).unwrap();

        let shot = Some(PadAssignment::one_shot(11));
        let bank = |first, last| {
            std::array::from_fn(|index| match index {
                0 => first,
                3 => last,
                _ => None,
            })
        };
        assert_eq!(read(&path, 0).unwrap(), bank(shot, shot));
        assert_eq!(read(&path, 1).unwrap(), [None; PAD_COUNT]);
        assert!(assign(&path, 1, 0, Some(PadAssignment::one_shot(99))).is_err());
        assign(&path, 1, 0, shot).unwrap();
        assign(&path, 3, 3, shot).unwrap();
        assert_eq!(read(&path, 0).unwrap(), bank(shot, shot));
        assert_eq!(read(&path, 1).unwrap(), bank(shot, None));
        assert_eq!(read(&path, 2).unwrap(), [None; PAD_COUNT]);
        assert_eq!(read(&path, 3).unwrap(), bank(None, shot));
        assign(&path, 0, 3, None).unwrap();
        assert_eq!(read(&path, 0).unwrap(), bank(shot, None));
        assert_eq!(read(&path, 3).unwrap(), bank(None, shot));
        assert!(read(&path, 4).is_err());
        assert!(assign(&path, 4, 0, None).is_err());
    }
}
