use diesel::{
    RunQueryDsl, SqliteConnection, connection::SimpleConnection, sql_query, sql_types::BigInt,
};

use crate::catalog::{Result, sqlite::Id};

#[derive(Debug)]
pub(crate) struct AnalysisLocked;

impl std::fmt::Display for AnalysisLocked {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Analysis Lock is on for this track")
    }
}

impl std::error::Error for AnalysisLocked {}

pub(crate) fn ensure_analysis_unlocked(locked: bool) -> Result<()> {
    if locked {
        return Err(AnalysisLocked.into());
    }
    Ok(())
}

pub(in crate::catalog) fn analysis_lock_table_exists(
    connection: &mut SqliteConnection,
) -> Result<bool> {
    Ok(sql_query(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'track_analysis_locks') AS id",
    )
    .get_result::<Id>(connection)?
    .id != 0)
}

pub(in crate::catalog) fn track_analysis_locked(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<bool> {
    Ok(analysis_lock_table_exists(connection)?
        && sql_query("SELECT EXISTS(SELECT 1 FROM track_analysis_locks WHERE track_id = ?) AS id")
            .bind::<BigInt, _>(id)
            .get_result::<Id>(connection)?
            .id
            != 0)
}

pub(super) fn write_analysis_lock(
    connection: &mut SqliteConnection,
    id: i64,
    locked: bool,
) -> Result<()> {
    if locked {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS track_analysis_locks (
                track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE
            )",
        )?;
        sql_query("INSERT INTO track_analysis_locks (track_id) VALUES (?)")
            .bind::<BigInt, _>(id)
            .execute(connection)?;
    } else {
        sql_query("DELETE FROM track_analysis_locks WHERE track_id = ?")
            .bind::<BigInt, _>(id)
            .execute(connection)?;
    }
    Ok(())
}
