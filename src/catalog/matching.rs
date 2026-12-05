use std::{collections::BTreeSet, path::Path};

use diesel::{
    Connection, QueryableByName, RunQueryDsl, SqliteConnection, connection::SimpleConnection,
    sql_query, sql_types::BigInt,
};

use super::{
    Result,
    duplicates::resolve_duplicate_id,
    invalid,
    metadata::table_exists,
    sqlite::{open_read_only, update_catalog},
};

#[derive(QueryableByName)]
struct Pair {
    #[diesel(sql_type = BigInt)]
    low_id: i64,
    #[diesel(sql_type = BigInt)]
    high_id: i64,
}

fn ordered([a, b]: [i64; 2]) -> Option<[i64; 2]> {
    (a != b).then_some([a.min(b), a.max(b)])
}

fn normalize(connection: &mut SqliteConnection, [a, b]: [i64; 2]) -> Result<Option<[i64; 2]>> {
    Ok(ordered([
        resolve_duplicate_id(connection, a)?,
        resolve_duplicate_id(connection, b)?,
    ]))
}

fn stored_pairs(connection: &mut SqliteConnection) -> Result<Vec<Pair>> {
    if !table_exists(connection, "matching_tracks")? {
        return Ok(Vec::new());
    }
    Ok(sql_query("SELECT low_id, high_id FROM matching_tracks").load(connection)?)
}

pub(crate) fn pairs(path: &Path) -> Result<BTreeSet<[i64; 2]>> {
    open_read_only(path)?.transaction(|connection| {
        let mut pairs = BTreeSet::new();
        for row in stored_pairs(connection)? {
            if let Some(pair) = normalize(connection, [row.low_id, row.high_id])? {
                pairs.insert(pair);
            }
        }
        Ok(pairs)
    })
}

pub(crate) fn set_pair(path: &Path, ids: [i64; 2], saved: bool) -> Result<()> {
    update_catalog(path, |connection| {
        let [low, high] =
            normalize(connection, ids)?.ok_or_else(|| invalid("Select two different tracks"))?;
        if saved {
            connection.batch_execute(
                "CREATE TABLE IF NOT EXISTS matching_tracks (
                    low_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                    high_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                    PRIMARY KEY(low_id, high_id),
                    CHECK(low_id < high_id)
                 )",
            )?;
            sql_query("INSERT OR IGNORE INTO matching_tracks (low_id, high_id) VALUES (?, ?)")
                .bind::<BigInt, _>(low)
                .bind::<BigInt, _>(high)
                .execute(connection)?;
        } else {
            for row in stored_pairs(connection)? {
                if normalize(connection, [row.low_id, row.high_id])? == Some([low, high]) {
                    sql_query("DELETE FROM matching_tracks WHERE low_id = ? AND high_id = ?")
                        .bind::<BigInt, _>(row.low_id)
                        .bind::<BigInt, _>(row.high_id)
                        .execute(connection)?;
                }
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_matches_are_symmetric_idempotent_and_removable() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let path = temporary.path().join("Catalog.sqlite");
        crate::create_native_playlist(&path, "Local")?;
        update_catalog(&path, |connection| {
            sql_query(
                "INSERT INTO tracks (id, source_id, external_key, location)
                 SELECT 11, id, 'a', 'a' FROM sources
                 UNION ALL SELECT 12, id, 'b', 'b' FROM sources",
            )
            .execute(connection)?;
            Ok(())
        })?;
        assert!(pairs(&path)?.is_empty());
        assert!(set_pair(&path, [11, 11], true).is_err());
        assert!(set_pair(&path, [11, 99], true).is_err());
        set_pair(&path, [12, 11], true)?;
        set_pair(&path, [11, 12], true)?;
        assert_eq!(pairs(&path)?, BTreeSet::from([[11, 12]]));
        set_pair(&path, [12, 11], false)?;
        assert!(pairs(&path)?.is_empty());
        Ok(())
    }
}
