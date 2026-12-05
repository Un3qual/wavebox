use std::{collections::HashMap, io::ErrorKind, path::Path};

use diesel::{
    Connection, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Bool, Double, Integer, Nullable, Text},
};

use super::{
    ImportedTrack, PlaylistImport, Result, SmartPlaylistRules,
    duplicates::{active_tracks_filter, check_duplicate_source},
    invalid,
    my_tags::MyTagNames,
    preparation::{analysis_lock_table_exists, save_source_cue_colors},
    smart::{parse_rules, read_rules, rules_table_exists},
};

pub(super) mod migrations;

const APPLICATION_ID: i64 = 0x5756_4258; // WVBX
const SCHEMA_VERSION: i64 = 1;
pub(super) const PREPARATION_VERSION: i64 = 2;
const CURRENT_VERSION: i64 = 3;

#[derive(QueryableByName)]
pub(super) struct Id {
    #[diesel(sql_type = BigInt)]
    pub(super) id: i64,
}

fn catalog_url(path: &Path) -> Result<url::Url> {
    let path = std::path::absolute(path)?;
    url::Url::from_file_path(&path).map_err(|_| invalid("Invalid catalog path").into())
}

fn catalog_version(connection: &mut SqliteConnection) -> Result<(i64, i64)> {
    let app = sql_query("SELECT application_id AS id FROM pragma_application_id")
        .get_result::<Id>(connection)?
        .id;
    let version = sql_query("SELECT user_version AS id FROM pragma_user_version")
        .get_result::<Id>(connection)?
        .id;
    Ok((app, version))
}

pub(super) fn check_catalog(connection: &mut SqliteConnection) -> Result<i64> {
    match catalog_version(connection)? {
        (APPLICATION_ID, version @ SCHEMA_VERSION..=CURRENT_VERSION) => Ok(version),
        (APPLICATION_ID, version) => {
            Err(invalid(format!("Unsupported Wavebox catalog version {version}")).into())
        }
        _ => Err(invalid("The destination already contains an unrelated SQLite database").into()),
    }
}

pub(super) fn open_read_only(path: &Path) -> Result<SqliteConnection> {
    let mut url = catalog_url(path)?;
    url.set_query(Some("mode=ro"));
    let mut connection = SqliteConnection::establish(url.as_str())?;
    check_catalog(&mut connection)?;
    Ok(connection)
}

pub(super) fn open_for_write(path: &Path) -> Result<SqliteConnection> {
    let mut url = catalog_url(path)?;
    url.set_query(Some("mode=rw"));
    let mut connection = SqliteConnection::establish(url.as_str())?;
    connection.batch_execute("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")?;
    Ok(connection)
}

#[derive(Debug)]
pub struct CatalogPlaylist {
    pub id: i64,
    pub path: Vec<String>,
    pub source: String,
    /// The defining catalog filters for a Smart Playlist.
    pub smart_rules: Option<SmartPlaylistRules>,
}

/// Open an existing catalog read-only and list the imported playlists.
pub fn catalog_playlists(path: &Path) -> Result<Vec<CatalogPlaylist>> {
    let mut connection = open_read_only(path)?;
    connection.transaction(catalog_playlists_in)
}

pub(super) fn catalog_playlists_in(
    connection: &mut SqliteConnection,
) -> Result<Vec<CatalogPlaylist>> {
    #[derive(QueryableByName)]
    struct Row {
        #[diesel(sql_type = BigInt)]
        id: i64,
        #[diesel(sql_type = Text)]
        path_json: String,
        #[diesel(sql_type = Text)]
        source: String,
        #[diesel(sql_type = Nullable<Text>)]
        rules_json: Option<String>,
    }

    let current = check_catalog(connection)? == CURRENT_VERSION;
    let has_collection_order = current || sql_query(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'rekordbox_playlist_order') AS id",
    )
    .get_result::<Id>(connection)?
    .id != 0;
    let (rules, smart_join) = if current || rules_table_exists(connection)? {
        (
            "r.rules_json",
            "LEFT JOIN smart_playlist_rules r ON r.playlist_id = p.id",
        )
    } else {
        ("NULL", "")
    };
    let select = format!(
        "SELECT p.id, p.path_json, s.xml_path AS source, {rules} AS rules_json
         FROM playlists p JOIN sources s ON s.id = p.source_id {smart_join}"
    );
    let query = if has_collection_order {
        let order = if current {
            "CASE WHEN EXISTS (SELECT 1 FROM rekordbox_playlist_order)
                  THEN coalesce(c.id, p.id) ELSE p.id END"
        } else {
            "coalesce(c.id, p.id)"
        };
        format!(
            "{select}
         LEFT JOIN rekordbox_playlist_order o ON o.playlist_id = p.id
         LEFT JOIN playlists c ON c.source_id = p.source_id AND c.path_json = '[]'
         ORDER BY {order}, o.position IS NULL, o.position, p.id"
        )
    } else {
        format!("{select} ORDER BY p.id")
    };
    let rows = sql_query(query).load::<Row>(connection)?;
    rows.into_iter()
        .map(|row| {
            Ok(CatalogPlaylist {
                id: row.id,
                path: serde_json::from_str(&row.path_json)?,
                source: row.source,
                smart_rules: row.rules_json.as_deref().map(parse_rules).transpose()?,
            })
        })
        .collect()
}

#[derive(Debug, QueryableByName)]
pub struct CatalogTrack {
    #[diesel(sql_type = BigInt)]
    pub id: i64,
    #[diesel(sql_type = Nullable<Text>)]
    pub title: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    pub artist: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    pub label: Option<String>,
    #[diesel(sql_type = Nullable<Integer>)]
    pub play_count: Option<i32>,
    #[diesel(sql_type = Nullable<Text>)]
    pub album: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    pub genre: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    pub comment: Option<String>,
    #[diesel(sql_type = Nullable<Integer>)]
    pub rating: Option<i32>,
    #[diesel(sql_type = Nullable<Integer>)]
    color_id: Option<i32>,
    #[diesel(sql_type = Text)]
    my_tags: MyTagNames,
    #[diesel(sql_type = Text)]
    pub location: String,
    #[diesel(sql_type = Nullable<Text>)]
    pub local_path: Option<String>,
    #[diesel(sql_type = Nullable<Double>)]
    pub bpm: Option<f64>,
    /// Imported tempo metadata, independent of the effective beatgrid.
    #[diesel(sql_type = Nullable<Double>)]
    pub source_bpm: Option<f64>,
    #[diesel(sql_type = Nullable<Integer>)]
    pub key_code: Option<i32>,
    #[diesel(sql_type = Bool)]
    pub analysis_locked: bool,
    /// The imported addition date, or the UTC day it entered Wavebox.
    #[diesel(sql_type = Nullable<Text>)]
    pub date_added: Option<String>,
}

impl CatalogTrack {
    pub fn color(&self) -> Option<super::TrackColor> {
        super::TrackColor::from_device_id(u8::try_from(self.color_id?).ok()?)
    }

    pub fn my_tags(&self) -> &[String] {
        &self.my_tags.0
    }
}

/// Read each track in an existing catalog once, including tracks outside of playlists.
pub fn catalog_tracks(path: &Path) -> Result<Vec<CatalogTrack>> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        catalog_tracks_in(connection, version)
    })
}

pub(super) fn catalog_tracks_in(
    connection: &mut SqliteConnection,
    version: i64,
) -> Result<Vec<CatalogTrack>> {
    let query = track_query(connection, version, "")?;
    Ok(sql_query(format!("{query} ORDER BY t.id")).load(connection)?)
}

/// Read tracks in playlist order, including repeated entries, from the saved catalog.
pub fn catalog_playlist_tracks(path: &Path, id: i64) -> Result<Vec<CatalogTrack>> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        playlist_tracks_in(connection, id, version)
    })
}

pub(super) fn playlist_tracks_in(
    connection: &mut SqliteConnection,
    id: i64,
    version: i64,
) -> Result<Vec<CatalogTrack>> {
    let (mut tracks, rules) = playlist_candidates_in(connection, id, version)?;
    if let Some(rules) = rules {
        let matcher = rules.matcher();
        tracks.retain(|track| matcher.matches_catalog_track(track));
    }
    Ok(tracks)
}

#[cfg(feature = "desktop")]
pub(crate) fn catalog_playlist_candidates(
    path: &Path,
    id: i64,
) -> Result<(Vec<CatalogTrack>, Option<SmartPlaylistRules>)> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        playlist_candidates_in(connection, id, version)
    })
}

fn playlist_candidates_in(
    connection: &mut SqliteConnection,
    id: i64,
    version: i64,
) -> Result<(Vec<CatalogTrack>, Option<SmartPlaylistRules>)> {
    let rules = read_rules(connection, id)?;
    let entries_id = if rules.is_some() {
        super::smart::imported_rules_scope(connection, id)?
    } else {
        Some(id)
    };
    let Some(entries_id) = entries_id else {
        return Ok((catalog_tracks_in(connection, version)?, rules));
    };
    let query = track_query(
        connection,
        version,
        "JOIN playlist_entries e ON e.track_id = t.id",
    )?;
    let tracks = sql_query(format!(
        "{query} WHERE e.playlist_id = ? ORDER BY e.position"
    ))
    .bind::<BigInt, _>(entries_id)
    .load(connection)?;
    Ok((tracks, rules))
}

fn track_query(
    connection: &mut SqliteConnection,
    version: i64,
    entry_join: &str,
) -> Result<String> {
    if version == CURRENT_VERSION {
        return Ok(format!("SELECT t.* FROM catalog_track_rows t {entry_join}"));
    }
    let projection = track_projection(connection, version)?;
    let active = active_tracks_filter(connection)?;
    Ok(format!(
        "SELECT t.* FROM ({projection} WHERE 1 = 1 {active}) t {entry_join}"
    ))
}

// Legacy readers and the migration use the same effective metadata rules.
fn track_projection(connection: &mut SqliteConnection, version: i64) -> Result<String> {
    let source_bpm =
        "(SELECT bpm FROM grid_anchors WHERE track_id = t.id ORDER BY ordinal LIMIT 1)";
    let (bpm, edits) = if version >= PREPARATION_VERSION {
        (
            format!(
                "CASE WHEN ep.grid_json IS NULL THEN {source_bpm}
                ELSE json_extract(ep.grid_json, '$[0].bpm') END"
            ),
            "LEFT JOIN preparation_edits ep ON ep.track_id = t.id",
        )
    } else {
        (source_bpm.to_owned(), "")
    };
    let tagged_bpm = if super::metadata::table_exists(connection, "track_source_tempos")? {
        "(SELECT bpm FROM track_source_tempos WHERE track_id = t.id)"
    } else {
        "NULL"
    };
    let has_keys =
        sql_query("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'track_keys') AS id")
            .get_result::<Id>(connection)?
            .id
            != 0;
    let key = if has_keys {
        "(SELECT code FROM track_keys WHERE track_id = t.id)"
    } else {
        "NULL"
    };
    let (metadata, metadata_joins) = super::metadata::metadata_projection(connection)?;
    let has_dates = sql_query(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'track_added_dates') AS id",
    )
    .get_result::<Id>(connection)?
    .id != 0;
    let (date, date_join) = if has_dates {
        (
            "added.day",
            "LEFT JOIN track_added_dates added ON added.track_id = t.id",
        )
    } else {
        ("NULL", "")
    };
    let (date, label, plays, rb_join) =
        if super::metadata::table_exists(connection, "rekordbox_track_metadata")? {
            (
                format!("CASE WHEN rb.track_id IS NULL THEN {date} ELSE rb.date_added END"),
                "rb.label",
                "rb.play_count",
                "LEFT JOIN rekordbox_track_metadata rb ON rb.track_id = t.id",
            )
        } else {
            (date.to_owned(), "NULL", "NULL", "")
        };
    let locked = if analysis_lock_table_exists(connection)? {
        "EXISTS(SELECT 1 FROM track_analysis_locks WHERE track_id = t.id)"
    } else {
        "0"
    };
    Ok(format!(
        "SELECT t.id, {metadata}, t.location, t.local_path, coalesce({bpm}, {tagged_bpm}) AS bpm,
          {tagged_bpm} AS source_bpm, {key} AS key_code, {date} AS date_added, {locked} AS analysis_locked,
          {label} AS label, {plays} AS play_count
         FROM tracks t {edits} {metadata_joins} {date_join} {rb_join}"
    ))
}

pub(super) fn catalog_rows_in(
    connection: &mut SqliteConnection,
    ids: &[i64],
    version: i64,
) -> Result<Vec<CatalogTrack>> {
    let query = track_query(connection, version, "")?;
    Ok(sql_query(format!(
        "{query} WHERE t.id IN (SELECT value FROM json_each(?)) ORDER BY t.id"
    ))
    .bind::<Text, _>(serde_json::to_string(ids)?)
    .load(connection)?)
}

#[cfg(feature = "desktop")]
pub(crate) fn catalog_metadata_rows(path: &Path, ids: &[i64]) -> Result<Vec<CatalogTrack>> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        catalog_rows_in(connection, ids, version)
    })
}

#[cfg(feature = "desktop")]
pub(crate) fn catalog_track_by_id(path: &Path, id: i64) -> Result<Option<CatalogTrack>> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        let id = super::duplicates::resolve_duplicate_id(connection, id)?;
        Ok(catalog_rows_in(connection, &[id], version)?.pop())
    })
}

pub(super) fn catalog_destination(path: &Path) -> Result<std::path::PathBuf> {
    let path = std::path::absolute(path)?;
    let file_name = path
        .file_name()
        .ok_or_else(|| invalid("Invalid catalog filename"))?;
    let parent = path
        .parent()
        .ok_or_else(|| invalid("Invalid catalog directory"))?
        .canonicalize()?;
    Ok(parent.join(file_name))
}

pub(super) fn write_playlist(path: &Path, imported: &PlaylistImport) -> Result<i64> {
    let path = checked_catalog_destination(path, &imported.source, imported.tracks.values())?;
    write_catalog(&path, |connection| refresh_playlist(connection, imported))
}

pub(super) fn checked_catalog_destination<'a>(
    path: &Path,
    source: &'a Path,
    tracks: impl IntoIterator<Item = &'a ImportedTrack>,
) -> Result<std::path::PathBuf> {
    let path = catalog_destination(path)?;
    for input in std::iter::once(source).chain(
        tracks
            .into_iter()
            .filter_map(|track| track.local_path.as_deref()),
    ) {
        if path == input || same_file::is_same_file(&path, input).unwrap_or(false) {
            return Err(invalid(format!(
                "Catalog destination refers to input file {}",
                input.display()
            ))
            .into());
        }
    }
    Ok(path)
}

pub(super) fn write_catalog<T>(
    path: &Path,
    operation: impl Fn(&mut SqliteConnection) -> Result<T>,
) -> Result<T> {
    let path = catalog_destination(path)?;
    let destination_exists = match path.symlink_metadata() {
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if !destination_exists {
        // Build newly created catalogs beside their destination and publish without overwriting.
        let parent = path
            .parent()
            .ok_or_else(|| invalid("Invalid catalog directory"))?;
        let staged = tempfile::NamedTempFile::new_in(parent)?;
        let mut connection = open_for_write(staged.path())?;
        let result = connection.immediate_transaction(|connection| {
            initialize_catalog(connection)?;
            migrations::migrate(connection, SCHEMA_VERSION)?;
            operation(connection)
        })?;
        drop(connection);
        match staged.persist_noclobber(&path) {
            Ok(_) => return Ok(result),
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.error.into()),
        }
    }
    update_catalog(&path, operation)
}

pub(super) fn initialize_catalog(connection: &mut SqliteConnection) -> Result<()> {
    connection.batch_execute(include_str!("schema_v1.sql"))?;
    connection.batch_execute(&format!(
        "PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {SCHEMA_VERSION};"
    ))?;
    Ok(())
}

pub(super) fn update_catalog<T>(
    path: &Path,
    operation: impl FnOnce(&mut SqliteConnection) -> Result<T>,
) -> Result<T> {
    let mut connection = open_for_write(path)?;
    connection.immediate_transaction(|connection| {
        let version = check_catalog(connection)?;
        migrations::migrate(connection, version)?;
        operation(connection)
    })
}

pub(super) fn insert_playlist_entry(
    connection: &mut SqliteConnection,
    playlist_id: i64,
    position: usize,
    track_id: i64,
) -> Result<()> {
    sql_query("INSERT INTO playlist_entries (playlist_id, position, track_id) VALUES (?, ?, ?)")
        .bind::<BigInt, _>(playlist_id)
        .bind::<BigInt, _>(i64::try_from(position)?)
        .bind::<BigInt, _>(track_id)
        .execute(connection)?;
    Ok(())
}

pub(super) fn import_source(connection: &mut SqliteConnection, source: &Path) -> Result<i64> {
    let source = source
        .to_str()
        .ok_or_else(|| invalid("The XML path is not valid UTF-8"))?;
    Ok(sql_query(
        "INSERT INTO sources (xml_path) VALUES (?)
         ON CONFLICT (xml_path) DO UPDATE SET xml_path = excluded.xml_path RETURNING id",
    )
    .bind::<Text, _>(source)
    .get_result::<Id>(connection)?
    .id)
}

pub(super) fn import_playlist_id(
    connection: &mut SqliteConnection,
    source_id: i64,
    path: &[String],
) -> Result<i64> {
    let path = serde_json::to_string(path)?;
    Ok(sql_query(
        "INSERT INTO playlists (source_id, path_json) VALUES (?, ?)
         ON CONFLICT (source_id, path_json) DO UPDATE SET path_json = excluded.path_json RETURNING id",
    ).bind::<BigInt, _>(source_id).bind::<Text, _>(path).get_result::<Id>(connection)?.id)
}

pub(super) fn replace_playlist_entries(
    connection: &mut SqliteConnection,
    playlist_id: i64,
    tracks: impl IntoIterator<Item = i64>,
) -> Result<()> {
    sql_query("DELETE FROM playlist_entries WHERE playlist_id = ?")
        .bind::<BigInt, _>(playlist_id)
        .execute(connection)?;
    for (position, track_id) in tracks.into_iter().enumerate() {
        insert_playlist_entry(connection, playlist_id, position, track_id)?;
    }
    Ok(())
}

fn refresh_playlist(connection: &mut SqliteConnection, imported: &PlaylistImport) -> Result<i64> {
    let source_id = import_source(connection, &imported.source)?;
    let playlist_id = import_playlist_id(connection, source_id, &imported.path)?;
    let mut track_ids = HashMap::new();
    let mut entries = Vec::with_capacity(imported.entry_keys.len());
    for key in &imported.entry_keys {
        let track_id = match track_ids.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => *entry.insert(refresh_track(
                connection,
                source_id,
                key,
                &imported.tracks[key],
            )?),
        };
        entries.push(track_id);
    }
    replace_playlist_entries(connection, playlist_id, entries)?;
    Ok(playlist_id)
}

pub(super) fn refresh_track(
    connection: &mut SqliteConnection,
    source_id: i64,
    key: &str,
    track: &ImportedTrack,
) -> Result<i64> {
    let local_path = track.local_path.as_deref().and_then(Path::to_str);
    let canonical =
        check_duplicate_source(connection, source_id, key, &track.location, local_path)?;
    let track_id = sql_query(
        "INSERT INTO tracks (source_id, external_key, title, artist, album, location, local_path)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (source_id, external_key) DO UPDATE SET title = excluded.title,
         artist = excluded.artist, album = excluded.album,
         local_path = CASE WHEN tracks.location = excluded.location
                           THEN coalesce(tracks.local_path, excluded.local_path)
                           ELSE excluded.local_path END,
         location = excluded.location RETURNING id",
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

    super::metadata::refresh_source_metadata(
        connection,
        track_id,
        track.genre.as_deref(),
        track.comment.as_deref(),
        track.rating,
    )?;
    super::track_color::refresh_track_color(connection, track_id, track.color)?;
    if let Some(bpm) = track.average_bpm {
        sql_query(
            "INSERT INTO track_source_tempos (track_id, bpm) VALUES (?, ?)
             ON CONFLICT (track_id) DO UPDATE SET bpm = excluded.bpm",
        )
        .bind::<BigInt, _>(track_id)
        .bind::<Double, _>(bpm)
        .execute(connection)?;
    } else {
        sql_query("DELETE FROM track_source_tempos WHERE track_id = ?")
            .bind::<BigInt, _>(track_id)
            .execute(connection)?;
    }
    if let Some(key) = track.key {
        super::harmonic::import_key_in(connection, canonical.unwrap_or(track_id), key)?;
    }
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
        .bind::<Text, _>(mark.kind.as_sql())
        .bind::<Nullable<BigInt>, _>(mark.slot)
        .bind::<BigInt, _>(mark.start_us)
        .bind::<Nullable<BigInt>, _>(mark.end_us)
        .execute(connection)?;
    }
    save_source_cue_colors(connection, track_id, &track.position_marks)?;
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
    Ok(canonical.unwrap_or(track_id))
}

#[cfg(test)]
mod schema_tests {
    use super::*;

    #[test]
    fn new_catalog_has_the_current_schema_before_its_first_write() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("catalog.sqlite");
        write_catalog(&path, |connection| {
            assert_eq!(check_catalog(connection)?, 3);
            assert!(super::super::metadata::table_exists(
                connection,
                "track_metadata_edits"
            )?);
            assert!(super::super::metadata::table_exists(
                connection,
                "sampler_bank_pads"
            )?);
            connection.batch_execute(
                "INSERT INTO sources VALUES (1, 'test');
                 INSERT INTO tracks (id, source_id, external_key, title, location)
                    VALUES (1, 1, 'track', 'New Track', 'file:///new.wav');",
            )?;
            Ok(())
        })?;
        assert!(catalog_tracks(&path)?[0].date_added.is_some());
        Ok(())
    }

    #[test]
    fn legacy_catalogs_upgrade_in_the_write_transaction() -> Result<()> {
        for version in [1, 2] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("catalog.sqlite");
            std::fs::File::create(&path)?;
            let mut connection = open_for_write(&path)?;
            initialize_catalog(&mut connection)?;
            connection.batch_execute(&format!(
                "PRAGMA user_version = {version};
                 INSERT INTO sources VALUES (1, 'test');
                 INSERT INTO playlists VALUES (1, 1, '[\"Set\"]');
                 INSERT INTO tracks (id, source_id, external_key, title, location)
                    VALUES (1, 1, 'track', 'Old Track', 'file:///old.wav');
                 INSERT INTO playlist_entries VALUES (1, 0, 1), (1, 1, 1);
                 INSERT INTO grid_anchors VALUES (1, 0, 0, 120, '4/4', 1);"
            ))?;
            if version == 2 {
                connection.batch_execute(
                    r#"CREATE TABLE preparation_edits (
                           track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                           marks_json TEXT CHECK (json_valid(marks_json)),
                           grid_json TEXT CHECK (json_valid(grid_json))
                       );
                       INSERT INTO preparation_edits (track_id, grid_json) VALUES
                           (1, '[{"start_us":20000,"bpm":125,"meter":"4/4","beat":1}]');"#,
                )?;
            }
            drop(connection);

            let original = std::fs::read(&path)?;
            let bpm = if version == 1 { 120.0 } else { 125.0 };
            assert_eq!(catalog_tracks(&path)?[0].bpm, Some(bpm));
            assert_eq!(catalog_playlist_tracks(&path, 1)?.len(), 2);
            assert_eq!(std::fs::read(&path)?, original);

            let failed = update_catalog(&path, |connection| {
                assert_eq!(check_catalog(connection)?, 3);
                Err::<(), _>(invalid("Abort after migration").into())
            });
            assert!(failed.is_err());
            assert_eq!(check_catalog(&mut open_read_only(&path)?)?, version);

            update_catalog(&path, |_| Ok(()))?;
            update_catalog(&path, |connection| {
                assert_eq!(check_catalog(connection)?, 3);
                Ok(())
            })?;
            let mut tracks = catalog_tracks(&path)?;
            let track = tracks.pop().unwrap();
            assert_eq!(track.title.as_deref(), Some("Old Track"));
            assert_eq!(track.bpm, Some(bpm));
            assert!(track.date_added.is_none());
            assert_eq!(catalog_playlist_tracks(&path, 1)?.len(), 2);
            assert_eq!(
                super::super::catalog_track_preparation(&path, 1)?.grid[0].bpm,
                bpm
            );
        }
        Ok(())
    }
}
