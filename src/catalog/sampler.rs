use std::path::Path;

use diesel::{
    QueryableByName, RunQueryDsl, connection::SimpleConnection, sql_query, sql_types::BigInt,
};

use super::{
    Result, invalid,
    sqlite::{Id, open_read_only, update_catalog},
};

pub(crate) const PAD_COUNT: usize = 4;

#[derive(QueryableByName)]
struct Assignment {
    #[diesel(sql_type = BigInt)]
    pad: i64,
    #[diesel(sql_type = BigInt)]
    track_id: i64,
}

pub(crate) fn read(path: &Path) -> Result<[Option<i64>; PAD_COUNT]> {
    let mut pads = [None; PAD_COUNT];
    if !path.try_exists()? {
        return Ok(pads);
    }
    let connection = &mut open_read_only(path)?;
    let exists = sql_query(
        "SELECT EXISTS(
            SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'sampler_pads'
        ) AS id",
    )
    .get_result::<Id>(connection)?;
    if exists.id != 0 {
        for assignment in
            sql_query("SELECT pad, track_id FROM sampler_pads").load::<Assignment>(connection)?
        {
            let slot = pads
                .get_mut(usize::try_from(assignment.pad)?)
                .ok_or_else(|| invalid("Invalid sampler pad in catalog"))?;
            *slot = Some(assignment.track_id);
        }
    }
    Ok(pads)
}

pub(crate) fn assign(path: &Path, pad: usize, track_id: Option<i64>) -> Result<()> {
    if pad >= PAD_COUNT {
        return Err(invalid("Invalid sampler pad").into());
    }
    let pad = i64::try_from(pad)?;
    update_catalog(path, |connection| {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS sampler_pads (
                pad INTEGER PRIMARY KEY CHECK (pad BETWEEN 0 AND 3),
                track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE
            )",
        )?;
        if let Some(track_id) = track_id {
            let track_id = super::duplicates::resolve_duplicate_id(connection, track_id)?;
            let changed = sql_query(
                "INSERT INTO sampler_pads (pad, track_id)
                 SELECT ?, id FROM tracks WHERE id = ? AND local_path IS NOT NULL
                 ON CONFLICT (pad) DO UPDATE SET track_id = excluded.track_id",
            )
            .bind::<BigInt, _>(pad)
            .bind::<BigInt, _>(track_id)
            .execute(connection)?;
            if changed == 0 {
                return Err(invalid("Sampler pads require a local catalog track").into());
            }
        } else {
            sql_query("DELETE FROM sampler_pads WHERE pad = ?")
                .bind::<BigInt, _>(pad)
                .execute(connection)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use diesel::RunQueryDsl;

    use super::*;
    use crate::catalog::sqlite::update_catalog;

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

        assert_eq!(read(&path).unwrap(), [None; 4]);
        assign(&path, 0, Some(11)).unwrap();
        assign(&path, 3, Some(11)).unwrap();
        assert_eq!(read(&path).unwrap(), [Some(11), None, None, Some(11)]);
        assert!(assign(&path, 0, Some(99)).is_err());
        assign(&path, 3, None).unwrap();
        assert_eq!(read(&path).unwrap(), [Some(11), None, None, None]);
    }
}
