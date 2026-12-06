use std::{
    collections::HashMap,
    io::ErrorKind,
    ops::{Deref, DerefMut},
    path::Path,
};

use diesel::{
    Connection, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Bool, Double, Integer, Nullable, Text},
};

use super::{
    ImportedTrack, PlaylistImport, Result, SmartPlaylistRules,
    duplicates::check_duplicate_source,
    invalid,
    metadata::{SourceTrack, write_source_metadata},
    my_tags::MyTagNames,
    preparation::save_source_cue_colors,
    smart::{parse_rules, read_rules},
};

pub(super) mod migrations;

const APPLICATION_ID: i64 = 0x5756_4258; // WVBX
const SCHEMA_VERSION: i64 = 1;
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

fn check_catalog(connection: &mut SqliteConnection) -> Result<i64> {
    match catalog_version(connection)? {
        (APPLICATION_ID, version @ SCHEMA_VERSION..=CURRENT_VERSION) => Ok(version),
        (APPLICATION_ID, version) => {
            Err(invalid(format!("Unsupported Wavebox catalog version {version}")).into())
        }
        _ => Err(invalid("The destination already contains an unrelated SQLite database").into()),
    }
}

pub(super) fn open_catalog_file(path: &Path) -> Result<(SqliteConnection, i64)> {
    let mut url = catalog_url(path)?;
    url.set_query(Some("mode=ro"));
    let mut connection = SqliteConnection::establish(url.as_str())?;
    let version = check_catalog(&mut connection)?;
    Ok((connection, version))
}

pub(super) fn vacuum_into(connection: &mut SqliteConnection, path: &Path) -> Result<()> {
    connection.batch_execute("PRAGMA busy_timeout = 5000;")?;
    sql_query("VACUUM INTO ?")
        .bind::<Text, _>(path.to_str().ok_or("Choose a UTF-8 catalog path")?)
        .execute(connection)?;
    Ok(())
}

pub(super) struct ReadCatalog {
    connection: SqliteConnection,
    _scratch: Option<tempfile::TempDir>,
}

impl Deref for ReadCatalog {
    type Target = SqliteConnection;

    fn deref(&self) -> &Self::Target {
        &self.connection
    }
}

impl DerefMut for ReadCatalog {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.connection
    }
}

pub(super) fn open_read_only(path: &Path) -> Result<ReadCatalog> {
    let (mut connection, version) = open_catalog_file(path)?;
    if version == CURRENT_VERSION {
        return Ok(ReadCatalog {
            connection,
            _scratch: None,
        });
    }

    // Use the same migration as the write path without changing the original catalog.
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("catalog.sqlite");
    vacuum_into(&mut connection, &path)?;
    let mut snapshot = open_for_write(&path)?;
    snapshot.immediate_transaction(|connection| {
        let version = check_catalog(connection)?;
        migrations::migrate(connection, version)
    })?;
    drop(snapshot);
    let (connection, _) = open_catalog_file(&path)?;
    Ok(ReadCatalog {
        connection,
        _scratch: Some(scratch),
    })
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

#[cfg(feature = "desktop")]
pub(crate) struct CatalogNavigation {
    pub folders: Vec<Vec<String>>,
    pub playlists: Vec<CatalogPlaylist>,
    pub rows: Result<Option<CatalogPageRows>>,
}

#[cfg(feature = "desktop")]
#[derive(Clone, Copy)]
pub(crate) enum CatalogPage {
    AllTracks,
    Playlist(i64),
}

#[cfg(feature = "desktop")]
pub(crate) struct CatalogPageRows {
    pub page: CatalogPage,
    pub tracks: Vec<CatalogTrack>,
    pub rules: Option<SmartPlaylistRules>,
}

#[cfg(feature = "desktop")]
pub(crate) fn catalog_navigation(
    path: &Path,
    select: impl FnOnce(&[CatalogPlaylist]) -> Result<Option<CatalogPage>>,
) -> Result<CatalogNavigation> {
    open_read_only(path)?.transaction(|connection| {
        let folders = super::native::native_folders_in(connection)?;
        let playlists = catalog_playlists_in(connection)?;
        let rows = select(&playlists).and_then(|page| {
            page.map(|page| {
                let (tracks, rules) = match page {
                    CatalogPage::Playlist(id) => playlist_candidates_in(connection, id)?,
                    CatalogPage::AllTracks => (catalog_tracks_in(connection)?, None),
                };
                Ok(CatalogPageRows {
                    page,
                    tracks,
                    rules,
                })
            })
            .transpose()
        });
        Ok(CatalogNavigation {
            folders,
            playlists,
            rows,
        })
    })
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

    let rows = sql_query(
        "SELECT p.id, p.path_json, s.xml_path AS source, r.rules_json
         FROM playlists p JOIN sources s ON s.id = p.source_id
         LEFT JOIN smart_playlist_rules r ON r.playlist_id = p.id
         LEFT JOIN rekordbox_playlist_order o ON o.playlist_id = p.id
         LEFT JOIN playlists c ON c.source_id = p.source_id AND c.path_json = '[]'
         ORDER BY CASE WHEN EXISTS (SELECT 1 FROM rekordbox_playlist_order)
                       THEN coalesce(c.id, p.id) ELSE p.id END,
                  o.position IS NULL, o.position, p.id",
    )
    .load::<Row>(connection)?;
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
    connection.transaction(catalog_tracks_in)
}

pub(super) fn catalog_tracks_in(connection: &mut SqliteConnection) -> Result<Vec<CatalogTrack>> {
    Ok(sql_query("SELECT * FROM catalog_track_rows ORDER BY id").load(connection)?)
}

/// Read tracks in playlist order, including repeated entries, from the saved catalog.
pub fn catalog_playlist_tracks(path: &Path, id: i64) -> Result<Vec<CatalogTrack>> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| playlist_tracks_in(connection, id))
}

pub(super) fn playlist_tracks_in(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<Vec<CatalogTrack>> {
    let (mut tracks, rules) = playlist_candidates_in(connection, id)?;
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
    connection.transaction(|connection| playlist_candidates_in(connection, id))
}

fn playlist_candidates_in(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<(Vec<CatalogTrack>, Option<SmartPlaylistRules>)> {
    let rules = read_rules(connection, id)?;
    let entries_id = if rules.is_some() {
        super::smart::imported_rules_scope(connection, id)?
    } else {
        Some(id)
    };
    let Some(entries_id) = entries_id else {
        return Ok((catalog_tracks_in(connection)?, rules));
    };
    let tracks = sql_query(
        "SELECT t.* FROM catalog_track_rows t JOIN playlist_entries e ON e.track_id = t.id
         WHERE e.playlist_id = ? ORDER BY e.position",
    )
    .bind::<BigInt, _>(entries_id)
    .load(connection)?;
    Ok((tracks, rules))
}

pub(super) fn catalog_rows_in(
    connection: &mut SqliteConnection,
    ids: &[i64],
) -> Result<Vec<CatalogTrack>> {
    Ok(sql_query(
        "SELECT * FROM catalog_track_rows WHERE id IN (SELECT value FROM json_each(?)) ORDER BY id",
    )
    .bind::<Text, _>(serde_json::to_string(ids)?)
    .load(connection)?)
}

#[cfg(feature = "desktop")]
pub(crate) fn catalog_metadata_rows(path: &Path, ids: &[i64]) -> Result<Vec<CatalogTrack>> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| catalog_rows_in(connection, ids))
}

#[cfg(feature = "desktop")]
pub(crate) fn catalog_track_by_id(path: &Path, id: i64) -> Result<Option<CatalogTrack>> {
    open_read_only(path)?.transaction(|connection| catalog_track_by_id_in(connection, id))
}

#[cfg(feature = "desktop")]
pub(super) fn catalog_track_by_id_in(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<Option<CatalogTrack>> {
    let id = super::duplicates::resolve_duplicate_id(connection, id)?;
    Ok(catalog_rows_in(connection, &[id])?.pop())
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
    let track_id = write_source_metadata(
        connection,
        SourceTrack::Index {
            source: source_id,
            key,
            location: &track.location,
            local_path,
            refresh: true,
        },
        [
            track.title.as_deref(),
            track.artist.as_deref(),
            track.album.as_deref(),
            track.genre.as_deref(),
            track.comment.as_deref(),
        ],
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
            assert_eq!(open_catalog_file(&path)?.1, version);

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
