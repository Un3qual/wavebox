use std::path::Path;
#[cfg(feature = "desktop")]
use std::time::Duration;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection, sql_query,
    sql_types::{BigInt, Binary, Nullable},
};

#[cfg(feature = "desktop")]
use super::{
    CatalogTrack, TrackPreparation, preparation::read_preparation, sqlite::catalog_track_by_id_in,
};
use super::{
    Result, invalid,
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

#[cfg(test)]
fn read(path: &Path, bank: usize) -> Result<[Option<PadAssignment>; PAD_COUNT]> {
    let bank = bank_index(bank)?;
    if !path.try_exists()? {
        return Ok([None; PAD_COUNT]);
    }
    open_read_only(path)?.transaction(|connection| read_assignments(connection, bank))
}

#[cfg(feature = "desktop")]
pub(crate) type SampleTrack = (CatalogTrack, TrackPreparation);

#[cfg(feature = "desktop")]
type BankTracks = [Option<(PadAssignment, Result<SampleTrack>)>; PAD_COUNT];

#[cfg(feature = "desktop")]
pub(crate) fn read_track(path: &Path, id: i64) -> Result<SampleTrack> {
    open_read_only(path)?.transaction(|connection| read_track_in(connection, id))
}

#[cfg(feature = "desktop")]
fn read_track_in(connection: &mut SqliteConnection, id: i64) -> Result<SampleTrack> {
    let track = catalog_track_by_id_in(connection, id)?.ok_or("Catalog track no longer exists")?;
    Ok((track, read_preparation(connection, id)?))
}

#[cfg(feature = "desktop")]
pub(crate) fn read_bank(path: &Path, bank: usize, only_pads: &[usize]) -> Result<BankTracks> {
    let bank = bank_index(bank)?;
    if !path.try_exists()? {
        return Ok(std::array::from_fn(|_| None));
    }
    open_read_only(path)?.transaction(|connection| {
        let pads = read_assignments(connection, bank)?;
        Ok(std::array::from_fn(|index| {
            let assignment =
                pads[index].filter(|_| only_pads.is_empty() || only_pads.contains(&index))?;
            Some((assignment, read_track_in(connection, assignment.track_id)))
        }))
    })
}

fn read_assignments(
    connection: &mut SqliteConnection,
    bank: i64,
) -> Result<[Option<PadAssignment>; PAD_COUNT]> {
    let mut pads = [None; PAD_COUNT];
    let assignments = sql_query(
        "SELECT pad, track_id, playback_mode, start_us, end_us, gain, beat_sync
             FROM sampler_bank_pads WHERE bank = ?",
    )
    .bind::<BigInt, _>(bank)
    .load::<AssignmentRow>(connection)?;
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
            mix: PadMix {
                gain: u8::try_from(assignment.gain)?,
                sync: assignment.beat_sync != 0,
            },
        });
    }
    Ok(pads)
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
    let connection = &mut *open_read_only(path)?;
    let saved = sql_query("SELECT tempo, steps, bars FROM sampler_patterns WHERE slot = ?")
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

fn pattern_slot(slot: usize) -> Result<i64> {
    if slot >= PATTERN_SLOTS {
        return Err(invalid("Invalid sampler pattern slot").into());
    }
    Ok(i64::try_from(slot)?)
}

#[cfg(test)]
mod tests {
    use diesel::{SqliteConnection, connection::SimpleConnection};

    use super::*;
    use crate::catalog::sqlite::{initialize_catalog, open_for_write};

    fn legacy_catalog(path: &Path) -> SqliteConnection {
        std::fs::File::create(path).unwrap();
        let mut connection = open_for_write(path).unwrap();
        initialize_catalog(&mut connection).unwrap();
        connection
            .batch_execute("INSERT INTO sources VALUES (1, 'test');")
            .unwrap();
        connection
    }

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
        legacy_catalog(&path)
            .batch_execute(
                "INSERT INTO tracks (id, source_id, external_key, location, local_path)
                   SELECT 41, id, 'sample', 'file:///shot.wav', '/shot.wav' FROM sources;
                 CREATE TABLE sampler_bank_pads (
                   bank INTEGER NOT NULL, pad INTEGER NOT NULL CHECK (pad BETWEEN 0 AND 3),
                   track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                   playback_mode INTEGER NOT NULL, start_us INTEGER NOT NULL, end_us INTEGER,
                   PRIMARY KEY (bank, pad));
                 INSERT INTO sampler_bank_pads VALUES (0, 2, 41, 2, 500000, 750000);",
            )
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
        legacy_catalog(&path)
            .batch_execute(
                "CREATE TABLE sampler_patterns (slot INTEGER PRIMARY KEY, tempo INTEGER NOT NULL,
                     steps BLOB NOT NULL CHECK (length(steps) = 16));
                 INSERT INTO sampler_patterns VALUES (0, 111, X'04000000000000000000000000000002');",
            )
            .unwrap();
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
        legacy_catalog(&path)
            .batch_execute(
                "INSERT INTO tracks (id, source_id, external_key, location, local_path)
                 SELECT 11, id, 'sample', 'file:///shot.wav', '/shot.wav' FROM sources;
                 CREATE TABLE sampler_bank_pads (
                     bank INTEGER NOT NULL,
                     pad INTEGER NOT NULL,
                     track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                     PRIMARY KEY (bank, pad)
                 );
                 INSERT INTO sampler_bank_pads VALUES (0, 0, 11), (1, 0, 11);",
            )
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
        legacy_catalog(&path)
            .batch_execute(
                "INSERT INTO tracks (id, source_id, external_key, location, local_path)
                 SELECT 11, id, 'sample', 'file:///shot.wav', '/shot.wav' FROM sources",
            )
            .unwrap();

        assert_eq!(read(&path, 0).unwrap(), [None; PAD_COUNT]);
        open_for_write(&path)
            .unwrap()
            .batch_execute(
                "CREATE TABLE sampler_pads (pad INTEGER PRIMARY KEY, track_id INTEGER NOT NULL REFERENCES tracks(id));
                 INSERT INTO sampler_pads VALUES (0, 11), (3, 11);",
            )
            .unwrap();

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
