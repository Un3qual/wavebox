use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Text},
};

use crate::catalog::{CensorRegion, Result, invalid, sqlite::Id};

#[derive(QueryableByName)]
struct Regions {
    #[diesel(sql_type = Text)]
    regions_json: String,
}

fn table_exists(connection: &mut SqliteConnection) -> Result<bool> {
    Ok(sql_query(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'track_censor_regions') AS id",
    )
    .get_result::<Id>(connection)?
    .id != 0)
}

pub(in crate::catalog) fn read(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<Vec<CensorRegion>> {
    if !table_exists(connection)? {
        return Ok(Vec::new());
    }
    match sql_query("SELECT regions_json FROM track_censor_regions WHERE track_id = ?")
        .bind::<BigInt, _>(id)
        .get_result::<Regions>(connection)
        .optional()?
    {
        Some(row) => ordered_regions(serde_json::from_str(&row.regions_json)?),
        None => Ok(Vec::new()),
    }
}

pub(in crate::catalog) fn ordered_regions(
    mut regions: Vec<CensorRegion>,
) -> Result<Vec<CensorRegion>> {
    if regions
        .iter()
        .any(|row| row.start_us < 0 || row.end_us <= row.start_us)
    {
        return Err(invalid("Set the Active Censor start before its end").into());
    }
    regions.sort_unstable_by_key(|row| row.start_us);
    if regions
        .windows(2)
        .any(|pair| pair[0].end_us > pair[1].start_us)
    {
        return Err(invalid("Active Censor regions cannot overlap").into());
    }
    Ok(regions)
}

pub(super) fn write(
    connection: &mut SqliteConnection,
    id: i64,
    regions: &[CensorRegion],
) -> Result<()> {
    if regions.is_empty() {
        sql_query("DELETE FROM track_censor_regions WHERE track_id = ?")
            .bind::<BigInt, _>(id)
            .execute(connection)?;
    } else {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS track_censor_regions (
                track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                regions_json TEXT NOT NULL CHECK (json_valid(regions_json))
            )",
        )?;
        sql_query(
            "INSERT INTO track_censor_regions (track_id, regions_json) VALUES (?, ?)
                ON CONFLICT (track_id) DO UPDATE SET regions_json = excluded.regions_json",
        )
        .bind::<BigInt, _>(id)
        .bind::<Text, _>(serde_json::to_string(regions)?)
        .execute(connection)?;
    }
    Ok(())
}
