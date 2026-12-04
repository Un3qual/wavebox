use std::{collections::HashMap, path::Path};

use diesel::{
    Connection, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Double, Nullable, Text},
};

use super::{ImportedTrack, PlaylistImport, Result, invalid};

const APPLICATION_ID: i64 = 0x5756_4258; // WVBX
const SCHEMA_VERSION: i64 = 1;

#[derive(QueryableByName)]
struct Id {
    #[diesel(sql_type = BigInt)]
    id: i64,
}

fn catalog_url(path: &Path) -> Result<url::Url> {
    let path = std::path::absolute(path)?;
    url::Url::from_file_path(&path).map_err(|_| invalid("Invalid catalog path").into())
}

fn initialize(connection: &mut SqliteConnection) -> Result<()> {
    let app = sql_query("SELECT application_id AS id FROM pragma_application_id")
        .get_result::<Id>(connection)?
        .id;
    let version = sql_query("SELECT user_version AS id FROM pragma_user_version")
        .get_result::<Id>(connection)?
        .id;
    match (app, version) {
        (APPLICATION_ID, SCHEMA_VERSION) => Ok(()),
        (0, 0)
            if sql_query("SELECT COUNT(*) AS id FROM sqlite_schema")
                .get_result::<Id>(connection)?
                .id
                == 0 =>
        {
            connection.batch_execute(include_str!("schema_v1.sql"))?;
            connection.batch_execute(&format!(
                "PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {SCHEMA_VERSION};"
            ))?;
            Ok(())
        }
        (APPLICATION_ID, _) => {
            Err(invalid(format!("Unsupported Wavebox catalog version {version}")).into())
        }
        _ => Err(invalid("The destination already contains an unrelated SQLite database").into()),
    }
}

pub(super) fn write_playlist(path: &Path, imported: &PlaylistImport) -> Result<i64> {
    let url = catalog_url(path)?;
    let mut connection = SqliteConnection::establish(url.as_str())?;
    connection.batch_execute("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")?;
    connection.immediate_transaction::<_, Box<dyn std::error::Error + Send + Sync>, _>(
        |connection| {
            initialize(connection)?;
            refresh_playlist(connection, imported)
        },
    )
}

fn refresh_playlist(connection: &mut SqliteConnection, imported: &PlaylistImport) -> Result<i64> {
    let source = imported
        .source
        .to_str()
        .ok_or_else(|| invalid("The XML path is not valid UTF-8"))?;
    let source_id = sql_query(
        "INSERT INTO sources (xml_path) VALUES (?)
         ON CONFLICT (xml_path) DO UPDATE SET xml_path = excluded.xml_path RETURNING id",
    )
    .bind::<Text, _>(source)
    .get_result::<Id>(connection)?
    .id;
    let path = serde_json::to_string(&imported.path)?;
    let playlist_id = sql_query(
        "INSERT INTO playlists (source_id, path_json) VALUES (?, ?)
         ON CONFLICT (source_id, path_json) DO UPDATE SET path_json = excluded.path_json RETURNING id",
    ).bind::<BigInt, _>(source_id).bind::<Text, _>(path).get_result::<Id>(connection)?.id;
    sql_query("DELETE FROM playlist_entries WHERE playlist_id = ?")
        .bind::<BigInt, _>(playlist_id)
        .execute(connection)?;

    let mut track_ids = HashMap::new();
    for (position, key) in imported.entry_keys.iter().enumerate() {
        let track_id = match track_ids.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => *entry.insert(refresh_track(
                connection,
                source_id,
                key,
                &imported.tracks[key],
            )?),
        };
        sql_query(
            "INSERT INTO playlist_entries (playlist_id, position, track_id) VALUES (?, ?, ?)",
        )
        .bind::<BigInt, _>(playlist_id)
        .bind::<BigInt, _>(i64::try_from(position)?)
        .bind::<BigInt, _>(track_id)
        .execute(connection)?;
    }
    Ok(playlist_id)
}

fn refresh_track(
    connection: &mut SqliteConnection,
    source_id: i64,
    key: &str,
    track: &ImportedTrack,
) -> Result<i64> {
    let local_path = track.local_path.as_deref().and_then(Path::to_str);
    let track_id = sql_query(
        "INSERT INTO tracks (source_id, external_key, title, artist, album, location, local_path)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (source_id, external_key) DO UPDATE SET title = excluded.title,
         artist = excluded.artist, album = excluded.album, location = excluded.location,
         local_path = excluded.local_path RETURNING id",
    )
    .bind::<BigInt, _>(source_id)
    .bind::<Text, _>(key)
    .bind::<Nullable<Text>, _>(track.title.as_deref())
    .bind::<Nullable<Text>, _>(track.artist.as_deref())
    .bind::<Nullable<Text>, _>(track.album.as_deref())
    .bind::<Text, _>(&track.location)
    .bind::<Nullable<Text>, _>(local_path)
    .get_result::<Id>(connection)?
    .id;

    sql_query("DELETE FROM position_marks WHERE track_id = ?")
        .bind::<BigInt, _>(track_id)
        .execute(connection)?;
    sql_query("DELETE FROM grid_anchors WHERE track_id = ?")
        .bind::<BigInt, _>(track_id)
        .execute(connection)?;

    for (ordinal, mark) in track.position_marks.iter().enumerate() {
        sql_query(
            "INSERT INTO position_marks (track_id, ordinal, name, kind, slot, start_us, end_us)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind::<BigInt, _>(track_id)
        .bind::<BigInt, _>(i64::try_from(ordinal)?)
        .bind::<Text, _>(&mark.name)
        .bind::<Text, _>(mark.kind)
        .bind::<Nullable<BigInt>, _>(mark.slot)
        .bind::<BigInt, _>(mark.start_us)
        .bind::<Nullable<BigInt>, _>(mark.end_us)
        .execute(connection)?;
    }
    for (ordinal, grid) in track.grid_anchors.iter().enumerate() {
        sql_query(
            "INSERT INTO grid_anchors (track_id, ordinal, start_us, bpm, meter, beat)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind::<BigInt, _>(track_id)
        .bind::<BigInt, _>(i64::try_from(ordinal)?)
        .bind::<BigInt, _>(grid.start_us)
        .bind::<Double, _>(grid.bpm)
        .bind::<Text, _>(&grid.meter)
        .bind::<BigInt, _>(grid.beat)
        .execute(connection)?;
    }
    Ok(track_id)
}
