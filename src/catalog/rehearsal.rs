use std::path::Path;

use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, connection::SimpleConnection, sql_query,
    sql_types::BigInt,
};

use super::{
    Result,
    sqlite::{Id, open_read_only, update_catalog},
};

#[derive(QueryableByName)]
struct CuePair {
    #[diesel(sql_type = BigInt)]
    exit_us: i64,
    #[diesel(sql_type = BigInt)]
    entry_us: i64,
}

pub(crate) fn read_rehearsal(
    path: &Path,
    [outgoing, incoming]: [i64; 2],
) -> Result<Option<[i64; 2]>> {
    let connection = &mut open_read_only(path)?;
    let exists = sql_query(
        "SELECT EXISTS(
            SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'rehearsal_cues'
        ) AS id",
    )
    .get_result::<Id>(connection)?;
    if exists.id == 0 {
        return Ok(None);
    }
    Ok(sql_query(
        "SELECT exit_us, entry_us FROM rehearsal_cues WHERE outgoing_id = ? AND incoming_id = ?",
    )
    .bind::<BigInt, _>(outgoing)
    .bind::<BigInt, _>(incoming)
    .get_result::<CuePair>(connection)
    .optional()?
    .map(|points| [points.exit_us, points.entry_us]))
}

pub(crate) fn save_rehearsal(
    path: &Path,
    [outgoing, incoming]: [i64; 2],
    [exit_us, entry_us]: [i64; 2],
) -> Result<()> {
    update_catalog(path, |connection| {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS rehearsal_cues (
                outgoing_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                incoming_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                exit_us INTEGER NOT NULL CHECK (exit_us >= 0),
                entry_us INTEGER NOT NULL CHECK (entry_us >= 0),
                PRIMARY KEY (outgoing_id, incoming_id)
            )",
        )?;
        sql_query(
            "INSERT INTO rehearsal_cues (outgoing_id, incoming_id, exit_us, entry_us)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (outgoing_id, incoming_id)
             DO UPDATE SET exit_us = excluded.exit_us, entry_us = excluded.entry_us",
        )
        .bind::<BigInt, _>(outgoing)
        .bind::<BigInt, _>(incoming)
        .bind::<BigInt, _>(exit_us)
        .bind::<BigInt, _>(entry_us)
        .execute(connection)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::sqlite::update_catalog;

    #[test]
    fn cue_pairs_are_saved_by_ordered_track_ids_and_can_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.sqlite");
        crate::create_native_playlist(&path, "Rehearsal").unwrap();
        update_catalog(&path, |connection| {
            diesel::sql_query(
                "INSERT INTO tracks (id, source_id, external_key, location)
                 SELECT 11, id, 'a', 'a' FROM sources
                 UNION ALL SELECT 12, id, 'b', 'b' FROM sources",
            )
            .execute(connection)?;
            Ok(())
        })
        .unwrap();

        assert_eq!(read_rehearsal(&path, [11, 12]).unwrap(), None);
        save_rehearsal(&path, [11, 12], [1_000_000, 2_000_000]).unwrap();
        assert_eq!(
            read_rehearsal(&path, [11, 12]).unwrap(),
            Some([1_000_000, 2_000_000])
        );
        assert_eq!(read_rehearsal(&path, [12, 11]).unwrap(), None);
        assert!(save_rehearsal(&path, [11, 13], [0, 1]).is_err());
        assert!(save_rehearsal(&path, [11, 12], [-1, 0]).is_err());
        assert_eq!(
            read_rehearsal(&path, [11, 12]).unwrap(),
            Some([1_000_000, 2_000_000])
        );
        save_rehearsal(&path, [11, 12], [3, 4]).unwrap();
        assert_eq!(read_rehearsal(&path, [11, 12]).unwrap(), Some([3, 4]));
    }
}
