use diesel::{
    OptionalExtension, RunQueryDsl, SqliteConnection, connection::SimpleConnection, sql_query,
    sql_types::Text,
};

use super::{CURRENT_VERSION, Id, Result, track_projection};
use crate::catalog::{duplicates::active_tracks_filter, metadata::table_exists};

pub(super) fn migrate(connection: &mut SqliteConnection, version: i64) -> Result<()> {
    if version == CURRENT_VERSION {
        return Ok(());
    }

    let has_bank = table_exists(connection, "sampler_bank_pads")?;
    let rebuild_bank = has_bank && !has_column(connection, "sampler_bank_pads", "gain")?;
    let rebuild_patterns = table_exists(connection, "sampler_patterns")?
        && !has_column(connection, "sampler_patterns", "bars")?;
    if rebuild_bank {
        connection
            .batch_execute("ALTER TABLE sampler_bank_pads RENAME TO previous_sampler_bank_pads")?;
    }
    if rebuild_patterns {
        connection
            .batch_execute("ALTER TABLE sampler_patterns RENAME TO previous_sampler_patterns")?;
    }

    connection.batch_execute(include_str!("../schema_v3.sql"))?;

    if rebuild_bank {
        let copy = if has_column(connection, "previous_sampler_bank_pads", "playback_mode")? {
            "INSERT INTO sampler_bank_pads (bank, pad, track_id, playback_mode, start_us, end_us)
             SELECT bank, pad, track_id, playback_mode, start_us, end_us FROM previous_sampler_bank_pads"
        } else {
            "INSERT INTO sampler_bank_pads (bank, pad, track_id)
             SELECT bank, pad, track_id FROM previous_sampler_bank_pads"
        };
        connection.batch_execute(copy)?;
        connection.batch_execute("DROP TABLE previous_sampler_bank_pads")?;
    } else if !has_bank && table_exists(connection, "sampler_pads")? {
        connection.batch_execute(
            "INSERT INTO sampler_bank_pads (bank, pad, track_id)
             SELECT 0, pad, track_id FROM sampler_pads",
        )?;
    }
    if rebuild_patterns {
        connection.batch_execute(
            "INSERT INTO sampler_patterns (slot, tempo, steps, bars)
             SELECT slot, tempo, steps, 1 FROM previous_sampler_patterns;
             DROP TABLE previous_sampler_patterns",
        )?;
    }

    let projection = track_projection(connection, CURRENT_VERSION)?;
    let active = active_tracks_filter(connection)?;
    connection.batch_execute(&format!(
        "CREATE VIEW catalog_track_rows AS {projection} WHERE 1 = 1 {active};
         PRAGMA user_version = {CURRENT_VERSION};"
    ))?;
    Ok(())
}

pub(in crate::catalog) fn has_column(
    connection: &mut SqliteConnection,
    table: &str,
    column: &str,
) -> Result<bool> {
    Ok(
        sql_query("SELECT 1 AS id FROM pragma_table_info(?) WHERE name = ?")
            .bind::<Text, _>(table)
            .bind::<Text, _>(column)
            .get_result::<Id>(connection)
            .optional()?
            .is_some(),
    )
}
