use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Bool, Nullable, Text},
};
use symphonia::{
    core::{
        codecs::{CODEC_TYPE_NULL, DecoderOptions},
        formats::FormatOptions,
        io::MediaSourceStream,
        meta::{Metadata, MetadataOptions, StandardTagKey, Value},
        probe::{Hint, ProbeResult},
    },
    default::{get_codecs, get_probe},
};

use super::{
    Result,
    duplicates::{lookup_merged_local_path, resolve_duplicate_id},
    invalid,
    sqlite::{
        CatalogPlaylist, Id, insert_playlist_entry, open_read_only, replace_playlist_entries,
        update_catalog, write_catalog,
    },
};

const LOCAL_SOURCE: &str = "wavebox:local";

impl CatalogPlaylist {
    /// Whether the playlist belongs to Wavebox and can be edited without a source refresh.
    pub fn is_native(&self) -> bool {
        self.source == LOCAL_SOURCE
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct LocalImportReport {
    pub added: usize,
    pub skipped: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaylistMove {
    Up,
    Down,
}

#[derive(QueryableByName)]
struct FolderPath {
    #[diesel(sql_type = Text)]
    path_json: String,
}

fn folder_table(connection: &mut SqliteConnection) -> Result<bool> {
    let found = sql_query(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'native_playlist_folders') AS id",
    )
    .get_result::<Id>(connection)?;
    Ok(found.id != 0)
}

/// Read the Wavebox folder hierarchy, including folders that do not contain any playlists.
pub fn catalog_native_folders(path: &Path) -> Result<Vec<Vec<String>>> {
    let mut connection = open_read_only(path)?;
    native_folders_in(&mut connection)
}

pub(super) fn native_folders_in(connection: &mut SqliteConnection) -> Result<Vec<Vec<String>>> {
    if !folder_table(connection)? {
        return Ok(Vec::new());
    }
    let mut folders = sql_query("SELECT path_json FROM native_playlist_folders")
        .load::<FolderPath>(connection)?
        .into_iter()
        .map(|row| serde_json::from_str::<Vec<String>>(&row.path_json))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    folders.sort();
    Ok(folders)
}

fn ensure_folder(connection: &mut SqliteConnection, folder: &[String]) -> Result<()> {
    if !folder.is_empty()
        && (!folder_table(connection)?
            || sql_query("SELECT 1 AS id FROM native_playlist_folders WHERE path_json = ?")
                .bind::<Text, _>(serde_json::to_string(folder)?)
                .get_result::<Id>(connection)
                .optional()?
                .is_none())
    {
        return Err(invalid("The destination folder no longer exists").into());
    }
    Ok(())
}

fn child_path(folder: &[String], label: &str) -> Result<Vec<String>> {
    let label = label.trim();
    if label.is_empty() || label.chars().any(char::is_control) {
        return Err(invalid("Enter a valid name").into());
    }
    let mut path = folder.to_vec();
    path.push(label.to_owned());
    Ok(path)
}

/// Create a persistent Wavebox folder under the specified existing folder or the root.
pub fn create_native_folder(path: &Path, name: &str, parent: &[String]) -> Result<Vec<String>> {
    let folder = child_path(parent, name)?;
    let encoded = serde_json::to_string(&folder)?;
    write_catalog(path, |connection| {
        ensure_folder(connection, parent)?;
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS native_playlist_folders (path_json TEXT PRIMARY KEY NOT NULL)",
        )?;
        let created = sql_query(
            "INSERT INTO native_playlist_folders (path_json)
             SELECT ? WHERE NOT EXISTS (
                 SELECT 1 FROM playlists p JOIN sources s ON s.id = p.source_id
                 WHERE s.xml_path = ? AND p.path_json = ?
             ) ON CONFLICT (path_json) DO NOTHING",
        )
        .bind::<Text, _>(&encoded)
        .bind::<Text, _>(LOCAL_SOURCE)
        .bind::<Text, _>(&encoded)
        .execute(connection)?;
        if created == 0 {
            return Err(invalid("This folder already contains that name").into());
        }
        Ok(())
    })?;
    Ok(folder)
}

fn ensure_name_is_not_folder(connection: &mut SqliteConnection, path: &str) -> Result<()> {
    if folder_table(connection)?
        && sql_query("SELECT 1 AS id FROM native_playlist_folders WHERE path_json = ?")
            .bind::<Text, _>(path)
            .get_result::<Id>(connection)
            .optional()?
            .is_some()
    {
        return Err(invalid("This folder already contains that name").into());
    }
    Ok(())
}

/// Create an empty playlist owned by Wavebox at the root.
pub fn create_native_playlist(path: &Path, name: &str) -> Result<i64> {
    create_native_playlist_in(path, name, &[])
}

/// Create an empty Wavebox playlist in an existing folder or the root.
pub fn create_native_playlist_in(path: &Path, name: &str, folder: &[String]) -> Result<i64> {
    create_playlist_with_entries(path, name, folder, &[])
}

#[cfg(any(feature = "desktop", test))]
pub(crate) fn save_setlist_playlist(path: &Path, name: &str, track_ids: &[i64]) -> Result<i64> {
    if track_ids.is_empty() {
        return Err(invalid("This setlist contains no catalog tracks").into());
    }
    create_playlist_with_entries(path, name, &[], track_ids)
}

fn create_playlist_with_entries(
    path: &Path,
    name: &str,
    folder: &[String],
    track_ids: &[i64],
) -> Result<i64> {
    write_catalog(path, |connection| {
        create_local_playlist(connection, name, folder, track_ids)
    })
}

pub(super) fn create_local_playlist(
    connection: &mut SqliteConnection,
    name: &str,
    folder: &[String],
    track_ids: &[i64],
) -> Result<i64> {
    let source = ensure_native_source(connection)?;
    create_playlist_for_source(connection, name, folder, source, track_ids)
}

fn ensure_native_source(connection: &mut SqliteConnection) -> Result<i64> {
    Ok(sql_query(
        "INSERT INTO sources (xml_path) VALUES (?)
         ON CONFLICT (xml_path) DO UPDATE SET xml_path = excluded.xml_path RETURNING id",
    )
    .bind::<Text, _>(LOCAL_SOURCE)
    .get_result::<Id>(connection)?
    .id)
}

fn create_playlist_for_source(
    connection: &mut SqliteConnection,
    name: &str,
    folder: &[String],
    source: i64,
    track_ids: &[i64],
) -> Result<i64> {
    let track_ids = track_ids
        .iter()
        .map(|&id| resolve_duplicate_id(connection, id))
        .collect::<Result<Vec<_>>>()?;
    let label = serde_json::to_string(&child_path(folder, name)?)?;
    ensure_folder(connection, folder)?;
    ensure_name_is_not_folder(connection, &label)?;
    let playlist = sql_query(
        "INSERT INTO playlists (source_id, path_json) VALUES (?, ?)
         ON CONFLICT (source_id, path_json) DO NOTHING RETURNING id",
    )
    .bind::<BigInt, _>(source)
    .bind::<Text, _>(&label)
    .get_result::<Id>(connection)
    .optional()?;
    let Some(playlist) = playlist else {
        if !track_ids.is_empty() {
            let existing =
                sql_query("SELECT id FROM playlists WHERE source_id = ? AND path_json = ?")
                    .bind::<BigInt, _>(source)
                    .bind::<Text, _>(&label)
                    .get_result::<Id>(connection)?;
            let entries = sql_query(
                "SELECT track_id AS id FROM playlist_entries WHERE playlist_id = ? ORDER BY position",
            )
            .bind::<BigInt, _>(existing.id)
            .load::<Id>(connection)?;
            if entries
                .iter()
                .map(|entry| entry.id)
                .eq(track_ids.iter().copied())
            {
                return Ok(existing.id);
            }
        }
        return Err(invalid(format!(
            "A Wavebox playlist named {name:?} already exists here"
        ))
        .into());
    };
    for (position, id) in track_ids.iter().copied().enumerate() {
        insert_playlist_entry(connection, playlist.id, position, id)?;
    }
    Ok(playlist.id)
}

/// Move or rename a Wavebox playlist, preserving its ID and entries.
pub fn organize_native_playlist(
    path: &Path,
    playlist: i64,
    name: &str,
    folder: &[String],
) -> Result<()> {
    let label = serde_json::to_string(&child_path(folder, name)?)?;
    update_catalog(path, |connection| {
        let source = native_source(connection, playlist)?;
        ensure_folder(connection, folder)?;
        ensure_name_is_not_folder(connection, &label)?;
        let updated = sql_query(
            "UPDATE playlists SET path_json = ? WHERE id = ? AND NOT EXISTS (
                 SELECT 1 FROM playlists WHERE source_id = ? AND path_json = ? AND id != ?
             )",
        )
        .bind::<Text, _>(&label)
        .bind::<BigInt, _>(playlist)
        .bind::<BigInt, _>(source)
        .bind::<Text, _>(&label)
        .bind::<BigInt, _>(playlist)
        .execute(connection)?;
        if updated == 0 {
            return Err(invalid("This folder already contains that name").into());
        }
        Ok(())
    })
}

fn native_source(connection: &mut SqliteConnection, playlist_id: i64) -> Result<i64> {
    let source = sql_query(
        "SELECT s.id FROM playlists p JOIN sources s ON s.id = p.source_id
         WHERE p.id = ? AND s.xml_path = ?",
    )
    .bind::<BigInt, _>(playlist_id)
    .bind::<Text, _>(LOCAL_SOURCE)
    .get_result::<Id>(connection)
    .optional()?
    .ok_or_else(|| invalid("Choose a Wavebox playlist to edit its tracks"))?;
    Ok(source.id)
}

fn manual_playlist_source(connection: &mut SqliteConnection, playlist: i64) -> Result<i64> {
    let source = native_source(connection, playlist)?;
    if super::smart::read_rules(connection, playlist)?.is_some() {
        return Err(invalid("Smart playlist tracks are determined by its rules").into());
    }
    Ok(source)
}

#[derive(Default)]
struct TrackTags {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    genre: Option<String>,
    comment: Option<String>,
}

impl TrackTags {
    fn capture(&mut self, mut metadata: Metadata<'_>) {
        let Some(revision) = metadata.skip_to_latest() else {
            return;
        };
        for tag in revision.tags() {
            let Value::String(value) = &tag.value else {
                continue;
            };
            let value = value.trim_matches(|ch: char| ch == '\0' || ch.is_whitespace());
            if value.is_empty() {
                continue;
            }
            let field = match tag.std_key {
                Some(StandardTagKey::TrackTitle) => &mut self.title,
                Some(StandardTagKey::Artist) => &mut self.artist,
                Some(StandardTagKey::Album) => &mut self.album,
                Some(StandardTagKey::Genre) => &mut self.genre,
                Some(StandardTagKey::Comment) => &mut self.comment,
                _ => continue,
            };
            field.get_or_insert_with(|| value.to_owned());
        }
    }
}

pub(super) struct LocalTrack {
    path: PathBuf,
    location: url::Url,
    tags: TrackTags,
}

pub(crate) fn has_audio_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "aac" | "aif" | "aifc" | "aiff" | "alac" | "flac" | "m4a" | "mp3" | "mp4" | "wav"
            )
        })
}

impl LocalTrack {
    pub(super) fn probe(path: PathBuf) -> Option<Self> {
        if !has_audio_extension(&path) {
            return None;
        }
        let path = path.canonicalize().ok()?;
        path.to_str()?;
        let location = url::Url::from_file_path(&path).ok()?;
        let mut reader = probe_container(&path, &MetadataOptions::default()).ok()?;
        let audio = reader
            .format
            .tracks()
            .iter()
            .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)?;
        let mut decoder = get_codecs()
            .make(&audio.codec_params, &DecoderOptions::default())
            .ok()?;
        let audio_id = audio.id;
        loop {
            let packet = reader.format.next_packet().ok()?;
            if packet.track_id() == audio_id
                && decoder
                    .decode(&packet)
                    .is_ok_and(|decoded| decoded.frames() > 0)
            {
                break;
            }
        }
        let mut tags = TrackTags::default();
        tags.capture(reader.format.metadata());
        if let Some(metadata) = reader.metadata.get() {
            tags.capture(metadata);
        }
        if tags.title.is_none() {
            tags.title = path
                .file_stem()
                .and_then(|name| name.to_str())
                .map(str::to_owned);
        }
        Some(Self {
            path,
            location,
            tags,
        })
    }

    fn lookup_or_insert(&self, connection: &mut SqliteConnection, source: i64) -> Result<i64> {
        #[derive(QueryableByName)]
        struct Match {
            #[diesel(sql_type = BigInt)]
            id: i64,
            #[diesel(sql_type = Bool)]
            preferred: bool,
        }
        let path = self
            .path
            .to_str()
            .ok_or_else(|| invalid("The audio path is not valid UTF-8"))?;
        if let Some(id) = lookup_merged_local_path(connection, path)? {
            return Ok(id);
        }
        // Favor the native copy or the source track already used by a native playlist.
        // Choose an imported copy by its path only if it identifies a single track.
        let matches = sql_query(
            "SELECT t.id, (t.source_id = ? OR EXISTS (
               SELECT 1 FROM playlist_entries e JOIN playlists p ON p.id = e.playlist_id
               WHERE e.track_id = t.id AND p.source_id = ?
             )) AS preferred FROM tracks t WHERE t.local_path = ?
             ORDER BY preferred DESC, t.id LIMIT 2",
        )
        .bind::<BigInt, _>(source)
        .bind::<BigInt, _>(source)
        .bind::<Text, _>(path)
        .load::<Match>(connection)?;
        if let Some(track) = matches
            .first()
            .filter(|track| track.preferred || matches.len() == 1)
        {
            return Ok(track.id);
        }
        let track = sql_query(
            "INSERT INTO tracks (source_id, external_key, title, artist, album, location, local_path)
             VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind::<BigInt, _>(source)
        .bind::<Text, _>(self.location.as_str())
        .bind::<Nullable<Text>, _>(self.tags.title.as_deref())
        .bind::<Nullable<Text>, _>(self.tags.artist.as_deref())
        .bind::<Nullable<Text>, _>(self.tags.album.as_deref())
        .bind::<Text, _>(self.location.as_str())
        .bind::<Text, _>(path)
        .get_result::<Id>(connection)?;
        super::metadata::refresh_source_metadata(
            connection,
            track.id,
            self.tags.genre.as_deref(),
            self.tags.comment.as_deref(),
            None,
        )?;
        Ok(track.id)
    }
}

fn ensure_local_media_tables(connection: &mut SqliteConnection) -> Result<()> {
    sql_query("CREATE INDEX IF NOT EXISTS tracks_by_local_path ON tracks(local_path)")
        .execute(connection)?;
    super::metadata::ensure_source_metadata(connection)
}

pub(super) fn create_local_playlist_from_audio(
    catalog: &Path,
    name: &str,
    folder: &[String],
    tracks: &[LocalTrack],
    order: &[usize],
) -> Result<i64> {
    write_catalog(catalog, |connection| {
        let source = ensure_native_source(connection)?;
        if !tracks.is_empty() {
            ensure_local_media_tables(connection)?;
        }
        let ids = tracks
            .iter()
            .map(|track| track.lookup_or_insert(connection, source))
            .collect::<Result<Vec<_>>>()?;
        let entries = order
            .iter()
            .map(|&position| ids[position])
            .collect::<Vec<_>>();
        create_playlist_for_source(connection, name, folder, source, &entries)
    })
}

pub(super) fn can_decode_audio(path: &Path) -> bool {
    LocalTrack::probe(path.to_owned()).is_some()
}

pub(super) fn probe_container(path: &Path, metadata: &MetadataOptions) -> Result<ProbeResult> {
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(&extension.to_ascii_lowercase());
    }
    let source = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    Ok(get_probe().format(&hint, source, &FormatOptions::default(), metadata)?)
}

#[cfg(feature = "desktop")]
pub(crate) fn reload_file_tags(catalog: &Path, id: i64) -> Result<()> {
    let path = super::sqlite::catalog_track_by_id(catalog, id)?
        .filter(|track| track.id == id)
        .and_then(|track| track.local_path)
        .ok_or_else(|| invalid("Track has no current local file"))?;
    let audio = LocalTrack::probe(PathBuf::from(&path))
        .ok_or_else(|| invalid("Could not read tags from the track's audio file"))?;
    update_catalog(catalog, |connection| {
        super::duplicates::ensure_active_track(connection, id)?;
        let changed = sql_query(
            "UPDATE tracks SET title = ?, artist = ?, album = ? WHERE id = ? AND local_path = ?",
        )
        .bind::<Nullable<Text>, _>(audio.tags.title.as_deref())
        .bind::<Nullable<Text>, _>(audio.tags.artist.as_deref())
        .bind::<Nullable<Text>, _>(audio.tags.album.as_deref())
        .bind::<BigInt, _>(id)
        .bind::<Text, _>(&path)
        .execute(connection)?;
        if changed != 1 {
            return Err(invalid("Track location changed before tags were reloaded").into());
        }
        ensure_local_media_tables(connection)?;
        sql_query("INSERT INTO track_source_metadata (track_id, genre, comment) VALUES (?, ?, ?)
                   ON CONFLICT (track_id) DO UPDATE SET genre = excluded.genre, comment = excluded.comment")
            .bind::<BigInt, _>(id)
            .bind::<Nullable<Text>, _>(audio.tags.genre.as_deref())
            .bind::<Nullable<Text>, _>(audio.tags.comment.as_deref())
            .execute(connection)?;
        if super::metadata::table_exists(connection, "track_metadata_edits")? {
            sql_query(
                "UPDATE track_metadata_edits SET title = NULL, artist = NULL, album = NULL,
                       genre = NULL, comment = NULL WHERE track_id = ?",
            )
            .bind::<BigInt, _>(id)
            .execute(connection)?;
        }
        Ok(())
    })
}

fn collect_tracks(paths: &[PathBuf], skipped: &mut usize) -> Vec<LocalTrack> {
    // Follow explicitly selected paths. Ignore links found during the folder walk.
    let mut pending = paths
        .iter()
        .rev()
        .filter_map(|path| match path.canonicalize() {
            Ok(path) => Some(path),
            Err(_) => {
                *skipped += 1;
                None
            }
        })
        .collect::<Vec<_>>();
    let mut tracks = Vec::new();
    while let Some(path) = pending.pop() {
        let Ok(metadata) = path.symlink_metadata() else {
            *skipped += 1;
            continue;
        };
        if metadata.is_dir() {
            let Ok(entries) = fs::read_dir(&path) else {
                *skipped += 1;
                continue;
            };
            let mut children = Vec::new();
            for entry in entries {
                match entry {
                    Ok(entry) => children.push(entry.path()),
                    Err(_) => *skipped += 1,
                }
            }
            children.sort_unstable();
            pending.extend(children.into_iter().rev());
        } else if metadata.is_file() {
            match LocalTrack::probe(path) {
                Some(track) => tracks.push(track),
                None => *skipped += 1,
            }
        } else {
            *skipped += 1;
        }
    }
    tracks
}

/// Append local audio in selection order, traversing folders in sorted order.
/// Existing tracks keep their preparation, and playlist entries may repeat.
pub fn add_local_audio(
    path: &Path,
    playlist_id: i64,
    paths: &[PathBuf],
) -> Result<LocalImportReport> {
    add_local_audio_with_ids(path, playlist_id, paths).map(|(report, _)| report)
}

pub(crate) fn add_local_audio_with_ids(
    path: &Path,
    playlist_id: i64,
    paths: &[PathBuf],
) -> Result<(LocalImportReport, Vec<i64>)> {
    let mut skipped = 0;
    let tracks = collect_tracks(paths, &mut skipped);
    update_catalog(path, |connection| {
        let source = manual_playlist_source(connection, playlist_id)?;
        if tracks.is_empty() {
            return Ok((LocalImportReport { added: 0, skipped }, Vec::new()));
        }
        ensure_local_media_tables(connection)?;
        let end = next_playlist_position(connection, playlist_id)?;
        let mut ids = Vec::with_capacity(tracks.len());
        for (offset, track) in tracks.iter().enumerate() {
            let id = track.lookup_or_insert(connection, source)?;
            insert_playlist_entry(connection, playlist_id, end + offset, id)?;
            ids.push(id);
        }
        Ok((
            LocalImportReport {
                added: ids.len(),
                skipped,
            },
            ids,
        ))
    })
}

/// Index local audio with the same probe and deduplication as playlist import.
#[cfg(feature = "desktop")]
pub(crate) fn import_audio_sources(path: &Path, paths: &[PathBuf]) -> Result<(Vec<i64>, usize)> {
    let mut skipped = 0;
    let tracks = collect_tracks(paths, &mut skipped);
    if tracks.is_empty() {
        return Ok((Vec::new(), skipped));
    }
    let ids = write_catalog(path, |connection| {
        let source = ensure_native_source(connection)?;
        ensure_local_media_tables(connection)?;
        tracks
            .iter()
            .map(|track| track.lookup_or_insert(connection, source))
            .collect()
    })?;
    Ok((ids, skipped))
}

/// The track a caller saw at one playlist position. Repeated tracks have distinct positions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaylistEntrySelection {
    pub position: usize,
    pub track_id: i64,
}

/// Append existing catalog tracks in the supplied order, preserving their preparation.
pub fn append_catalog_tracks(path: &Path, playlist: i64, track_ids: &[i64]) -> Result<()> {
    update_catalog(path, |connection| {
        manual_playlist_source(connection, playlist)?;
        let end = next_playlist_position(connection, playlist)?;
        for (offset, id) in track_ids.iter().copied().enumerate() {
            let canonical = resolve_duplicate_id(connection, id)?;
            insert_playlist_entry(connection, playlist, end + offset, canonical)?;
        }
        Ok(())
    })
}

fn next_playlist_position(connection: &mut SqliteConnection, playlist: i64) -> Result<usize> {
    let end = sql_query(
        "SELECT coalesce(max(position) + 1, 0) AS id FROM playlist_entries WHERE playlist_id = ?",
    )
    .bind::<BigInt, _>(playlist)
    .get_result::<Id>(connection)?;
    Ok(usize::try_from(end.id)?)
}

fn selected_playlist_entries(
    connection: &mut SqliteConnection,
    playlist: i64,
    selections: &[PlaylistEntrySelection],
) -> Result<Vec<(i64, bool)>> {
    manual_playlist_source(connection, playlist)?;
    let mut tracks: Vec<_> = sql_query(
        "SELECT track_id AS id FROM playlist_entries WHERE playlist_id = ? ORDER BY position",
    )
    .bind::<BigInt, _>(playlist)
    .load::<Id>(connection)?
    .into_iter()
    .map(|row| (row.id, false))
    .collect();
    for item in selections {
        let Some(track) = tracks
            .get_mut(item.position)
            .filter(|track| track.0 == item.track_id)
        else {
            return Err(invalid("The playlist has changed. Select the entries again").into());
        };
        track.1 = true;
    }
    Ok(tracks)
}

/// Remove the specified playlist entries together. Catalog tracks and preparation remain available.
pub fn remove_playlist_entries(
    path: &Path,
    playlist: i64,
    selections: &[PlaylistEntrySelection],
) -> Result<()> {
    update_catalog(path, |connection| {
        let tracks = selected_playlist_entries(connection, playlist, selections)?;
        replace_playlist_entries(
            connection,
            playlist,
            tracks
                .into_iter()
                .filter_map(|(id, selected)| (!selected).then_some(id)),
        )
    })
}

/// Move the selected entries past one adjacent unselected entry, retaining relative order.
pub fn move_playlist_entries(
    path: &Path,
    playlist: i64,
    selections: &[PlaylistEntrySelection],
    direction: PlaylistMove,
) -> Result<Vec<usize>> {
    update_catalog(path, |connection| {
        let mut tracks = selected_playlist_entries(connection, playlist, selections)?;
        let adjacent = 1..tracks.len();
        match direction {
            PlaylistMove::Up => {
                for i in adjacent {
                    if tracks[i].1 && !tracks[i - 1].1 {
                        tracks.swap(i, i - 1);
                    }
                }
            }
            PlaylistMove::Down => {
                for i in adjacent.rev() {
                    if !tracks[i].1 && tracks[i - 1].1 {
                        tracks.swap(i, i - 1);
                    }
                }
            }
        }
        let positions = tracks
            .iter()
            .enumerate()
            .filter_map(|(index, track)| track.1.then_some(index))
            .collect();
        replace_playlist_entries(connection, playlist, tracks.into_iter().map(|(id, _)| id))?;
        Ok(positions)
    })
}

/// Move selected occurrences as a block before a verified entry, or to the end.
#[cfg(any(feature = "desktop", test))]
pub(crate) fn reorder_playlist_entries(
    path: &Path,
    playlist: i64,
    selections: &[PlaylistEntrySelection],
    before: Option<PlaylistEntrySelection>,
) -> Result<Vec<usize>> {
    update_catalog(path, |connection| {
        let tracks = selected_playlist_entries(connection, playlist, selections)?;
        let destination = if let Some(before) = before {
            match tracks.get(before.position) {
                Some((id, false)) if *id == before.track_id => before.position,
                Some((id, true)) if *id == before.track_id => {
                    return Ok(tracks
                        .iter()
                        .enumerate()
                        .filter_map(|(position, (_, selected))| selected.then_some(position))
                        .collect());
                }
                _ => {
                    return Err(
                        invalid("The playlist has changed. Select the entries again").into(),
                    );
                }
            }
        } else {
            tracks.len()
        };
        let insert_at = tracks[..destination]
            .iter()
            .filter(|(_, selected)| !selected)
            .count();
        let (selected, mut remaining): (Vec<_>, Vec<_>) =
            tracks.into_iter().partition(|(_, selected)| *selected);
        let selected_range = insert_at..insert_at + selected.len();
        remaining.splice(insert_at..insert_at, selected);
        replace_playlist_entries(
            connection,
            playlist,
            remaining.into_iter().map(|(track_id, _)| track_id),
        )?;
        Ok(selected_range.collect())
    })
}

/// Move the zero-based entry within the full playlist order and return its new position.
pub fn move_playlist_entry(
    path: &Path,
    playlist_id: i64,
    position: usize,
    direction: PlaylistMove,
) -> Result<usize> {
    update_catalog(path, |connection| {
        manual_playlist_source(connection, playlist_id)?;
        let track_at = |connection: &mut SqliteConnection, position: usize| -> Result<Option<Id>> {
            Ok(sql_query("SELECT track_id AS id FROM playlist_entries WHERE playlist_id = ? AND position = ?")
                .bind::<BigInt, _>(playlist_id)
                .bind::<BigInt, _>(i64::try_from(position)?)
                .get_result::<Id>(connection).optional()?)
        };
        let track = track_at(connection, position)?
            .ok_or_else(|| invalid("The playlist entry no longer exists"))?;
        let neighbor = match direction {
            PlaylistMove::Up => position.checked_sub(1),
            PlaylistMove::Down => position.checked_add(1),
        };
        let Some(neighbor) = neighbor else {
            return Ok(position);
        };
        let Some(other_track) = track_at(connection, neighbor)? else {
            return Ok(position);
        };
        let current = i64::try_from(position)?;
        let next = i64::try_from(neighbor)?;
        sql_query(
            "UPDATE playlist_entries SET track_id = CASE position WHEN ? THEN ? ELSE ? END
             WHERE playlist_id = ? AND position IN (?, ?)",
        )
        .bind::<BigInt, _>(current)
        .bind::<BigInt, _>(other_track.id)
        .bind::<BigInt, _>(track.id)
        .bind::<BigInt, _>(playlist_id)
        .bind::<BigInt, _>(current)
        .bind::<BigInt, _>(next)
        .execute(connection)?;
        Ok(neighbor)
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::{
        PreparationEdit, catalog_playlist_tracks, catalog_playlists, catalog_track_preparation,
        save_track_preparation,
    };

    fn write_wav(path: &Path) -> Result<()> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(path, spec)?;
        for _ in 0..64 {
            wav.write_sample(1_i16)?;
        }
        wav.finalize()?;
        Ok(())
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn reload_tags_replaces_file_fields_and_preserves_catalog_only_metadata() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let path = directory.path().join("File title.wav");
        write_wav(&path)?;
        let audio = fs::read(&path)?;
        let playlist = create_native_playlist(&catalog, "Set")?;
        add_local_audio(&catalog, playlist, std::slice::from_ref(&path))?;
        let id = catalog_playlist_tracks(&catalog, playlist)?[0].id;
        crate::edit_catalog_metadata(
            &catalog,
            &[id],
            &crate::TrackMetadataEdit {
                title: Some("Edited title".into()),
                artist: Some("Edited artist".into()),
                rating: Some(4),
                my_tag: Some(crate::MyTagEdit::Assign("Peak Time".into())),
                ..Default::default()
            },
        )?;
        reload_file_tags(&catalog, id)?;
        let tracks = catalog_playlist_tracks(&catalog, playlist)?;
        assert_eq!(tracks[0].display_title(), "File title");
        assert!(tracks[0].artist.is_none());
        assert_eq!(tracks[0].rating, Some(4));
        assert_eq!(tracks[0].my_tags(), ["Peak Time"]);
        assert_eq!(fs::read(path)?, audio);
        Ok(())
    }

    #[test]
    fn creates_an_empty_named_playlist_in_a_fresh_catalog() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let id = create_native_playlist(&catalog, " First set ")?;
        let playlists = catalog_playlists(&catalog)?;
        assert_eq!(playlists[0].id, id);
        assert_eq!(playlists[0].path, ["First set"]);
        assert!(catalog_playlist_tracks(&catalog, id)?.is_empty());
        assert!(create_native_playlist(&catalog, "First set").is_err());
        assert!(create_native_playlist(&catalog, "").is_err());
        Ok(())
    }

    #[test]
    fn adds_folders_in_order_and_reuses_preparation_for_repeated_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let music = directory.path().join("Music");
        fs::create_dir_all(music.join("B"))?;
        let album_track = music.join("B").join("Track.WAV");
        let first_track = music.join("A.wav");
        write_wav(&album_track)?;
        write_wav(&first_track)?;
        fs::write(music.join("readme.txt"), "ignored")?;
        fs::write(music.join("broken.wav"), "not actually audio")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&music, music.join("B").join("cycle"))?;

        let first = create_native_playlist(&catalog, "First")?;
        let second = create_native_playlist(&catalog, "Second")?;
        let report = add_local_audio(&catalog, first, &[music])?;
        assert_eq!(report.added, 2);
        assert!(report.skipped >= 2);
        let tracks = catalog_playlist_tracks(&catalog, first)?;
        assert_eq!(tracks[0].title.as_deref(), Some("A"));
        assert_eq!(tracks[1].title.as_deref(), Some("Track"));
        let track_id = tracks[0].id;
        save_track_preparation(
            &catalog,
            track_id,
            PreparationEdit::AddHotCue {
                slot: 2,
                position_us: 500,
            },
        )?;
        add_local_audio(&catalog, second, std::slice::from_ref(&first_track))?;
        add_local_audio(&catalog, first, &[first_track])?;
        assert_eq!(catalog_playlist_tracks(&catalog, second)?[0].id, track_id);
        assert_eq!(
            catalog_track_preparation(&catalog, track_id)?.marks[0].slot,
            Some(2)
        );
        assert_eq!(
            move_playlist_entry(&catalog, first, 2, PlaylistMove::Up)?,
            1
        );
        let order: Vec<_> = catalog_playlist_tracks(&catalog, first)?
            .into_iter()
            .map(|track| track.id)
            .collect();
        assert_eq!(order, [track_id, track_id, tracks[1].id]);
        assert_eq!(
            move_playlist_entry(&catalog, first, 0, PlaylistMove::Up)?,
            0
        );
        assert!(move_playlist_entry(&catalog, first, 3, PlaylistMove::Down).is_err());
        Ok(())
    }

    #[test]
    fn reads_tagged_local_audio_without_rewriting_the_file() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("File name.wav");
        write_wav(&path)?;
        let mut frames = Vec::new();
        for (id, value) in [
            (b"TIT2", "Tagged title"),
            (b"TPE1", "Tagged artist"),
            (b"TALB", "Tagged album"),
        ] {
            frames.extend_from_slice(id);
            frames.extend_from_slice(&u32::try_from(value.len() + 1)?.to_be_bytes());
            frames.extend([0, 0, 3]); // Frame flags and UTF-8 encoding.
            frames.extend_from_slice(value.as_bytes());
        }
        // The fixture fits in one synchsafe byte in the ID3v2 header size field.
        assert!(frames.len() < 128);
        let mut bytes = b"ID3\x04\x00\x00\x00\x00\x00".to_vec();
        bytes.push(u8::try_from(frames.len())?);
        bytes.extend(frames);
        bytes.extend(fs::read(&path)?);
        fs::write(&path, &bytes)?;

        let catalog = directory.path().join("catalog.sqlite");
        let id = create_native_playlist(&catalog, "Tagged")?;
        assert_eq!(
            add_local_audio(&catalog, id, std::slice::from_ref(&path))?.added,
            1
        );
        let tracks = catalog_playlist_tracks(&catalog, id)?;
        assert_eq!(tracks[0].title.as_deref(), Some("Tagged title"));
        assert_eq!(tracks[0].artist.as_deref(), Some("Tagged artist"));
        assert_eq!(tracks[0].album.as_deref(), Some("Tagged album"));
        assert_eq!(fs::read(path)?, bytes);
        Ok(())
    }

    #[test]
    fn native_playlist_can_use_a_prepared_imported_track() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let xml = directory.path().join("source.xml");
        let audio = directory.path().join("Prepared.wav");
        write_wav(&audio)?;
        let location = url::Url::from_file_path(audio.canonicalize()?).unwrap();
        fs::write(
            &xml,
            format!(
                r#"<DJ_PLAYLISTS><COLLECTION><TRACK TrackID="1" Location="{location}">
                    <TEMPO Inizio="0" Bpm="120" Metro="4/4" Battito="1"/>
                </TRACK></COLLECTION><PLAYLISTS><NODE Type="0"><NODE Type="1" Name="Imported" KeyType="0">
                    <TRACK Key="1"/>
                </NODE></NODE></PLAYLISTS></DJ_PLAYLISTS>"#,
            ),
        )?;
        let imported = crate::import_rekordbox_playlist(&xml, &catalog, &["Imported".into()])?;
        let native = create_native_playlist(&catalog, "Native")?;
        assert!(
            add_local_audio(&catalog, imported.playlist_id, std::slice::from_ref(&audio)).is_err()
        );
        add_local_audio(&catalog, native, &[audio])?;
        let imported_tracks = catalog_playlist_tracks(&catalog, imported.playlist_id)?;
        let native_tracks = catalog_playlist_tracks(&catalog, native)?;
        assert_eq!(native_tracks[0].id, imported_tracks[0].id);
        assert_eq!(native_tracks[0].bpm, Some(120.0));
        Ok(())
    }
    #[test]
    fn native_folders_survive_without_playlists_and_moves_keep_identity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let gigs = create_native_folder(&catalog, "Gigs", &[])?;
        let winter = create_native_folder(&catalog, "Winter", &gigs)?;
        assert_eq!(
            catalog_native_folders(&catalog)?,
            [gigs.clone(), winter.clone()]
        );
        let id = create_native_playlist_in(&catalog, "Saturday", &winter)?;
        assert!(create_native_folder(&catalog, "Saturday", &winter).is_err());
        assert!(organize_native_playlist(&catalog, id, "Saturday", &["Missing".into()]).is_err());
        organize_native_playlist(&catalog, id, "Friday", &gigs)?;
        let playlists = catalog_playlists(&catalog)?;
        assert_eq!(playlists[0].id, id);
        assert_eq!(playlists[0].path, ["Gigs", "Friday"]);
        Ok(())
    }

    #[test]
    fn setlist_preserves_repeat_plays_and_rolls_back_an_invalid_track() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let audio = directory.path().join("track.wav");
        write_wav(&audio)?;
        let source = create_native_playlist(&catalog, "Source")?;
        add_local_audio(&catalog, source, &[audio])?;
        let track = catalog_playlist_tracks(&catalog, source)?[0].id;

        assert!(save_setlist_playlist(&catalog, "Set", &[track, i64::MAX]).is_err());
        let playlist = save_setlist_playlist(&catalog, "Set", &[track, track])?;
        assert_eq!(
            save_setlist_playlist(&catalog, "Set", &[track, track])?,
            playlist
        );
        assert!(save_setlist_playlist(&catalog, "Set", &[track]).is_err());
        assert_eq!(
            catalog_playlist_tracks(&catalog, playlist)?
                .iter()
                .map(|track| track.id)
                .collect::<Vec<_>>(),
            [track, track]
        );
        Ok(())
    }

    #[test]
    fn dropping_playlist_entries_preserves_occurrences_and_rejects_a_stale_target() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let files = ["a.wav", "b.wav", "c.wav", "d.wav"].map(|name| directory.path().join(name));
        for path in &files {
            write_wav(path)?;
        }
        let source = create_native_playlist(&catalog, "Source")?;
        add_local_audio(&catalog, source, &files)?;
        let tracks = catalog_playlist_tracks(&catalog, source)?;
        let (a, b, c, d) = (tracks[0].id, tracks[1].id, tracks[2].id, tracks[3].id);
        let set = create_native_playlist(&catalog, "Set")?;
        append_catalog_tracks(&catalog, set, &[a, b, a, c, d])?;
        let selection = [
            PlaylistEntrySelection {
                position: 2,
                track_id: a,
            },
            PlaylistEntrySelection {
                position: 0,
                track_id: a,
            },
            PlaylistEntrySelection {
                position: 3,
                track_id: c,
            },
        ];
        let drop_before = PlaylistEntrySelection {
            position: 4,
            track_id: d,
        };
        assert_eq!(
            reorder_playlist_entries(&catalog, set, &selection, Some(drop_before))?,
            [1, 2, 3]
        );
        assert!(reorder_playlist_entries(&catalog, set, &selection, Some(drop_before)).is_err());
        let d = PlaylistEntrySelection {
            position: 4,
            track_id: d,
        };
        assert!(
            reorder_playlist_entries(
                &catalog,
                set,
                &[d],
                Some(PlaylistEntrySelection {
                    position: 0,
                    track_id: a
                })
            )
            .is_err()
        );
        let ids = catalog_playlist_tracks(&catalog, set)?
            .into_iter()
            .map(|track| track.id)
            .collect::<Vec<_>>();
        assert_eq!(ids, [b, a, a, c, d.track_id]);
        Ok(())
    }

    #[test]
    fn bulk_edits_keep_source_order_repeated_entries_and_preparation() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let files: Vec<_> = ["a.wav", "b.wav", "c.wav", "d.wav"]
            .map(|name| directory.path().join(name))
            .into();
        for path in &files {
            write_wav(path)?;
        }
        let from = create_native_playlist(&catalog, "Source")?;
        let to = create_native_playlist(&catalog, "Target")?;
        add_local_audio(&catalog, from, &files)?;
        let tracks: Vec<_> = catalog_playlist_tracks(&catalog, from)?
            .into_iter()
            .map(|row| row.id)
            .collect();
        let a = tracks[0];
        let b = tracks[1];
        let c = tracks[2];
        let d = tracks[3];
        save_track_preparation(
            &catalog,
            b,
            PreparationEdit::AddHotCue {
                slot: 1,
                position_us: 10,
            },
        )?;
        append_catalog_tracks(&catalog, to, &[a, b, a, c, d])?;
        let selected = [
            PlaylistEntrySelection {
                position: 1,
                track_id: b,
            },
            PlaylistEntrySelection {
                position: 3,
                track_id: c,
            },
        ];
        assert_eq!(
            move_playlist_entries(&catalog, to, &selected, PlaylistMove::Up)?,
            [0, 2]
        );
        assert!(remove_playlist_entries(&catalog, to, &selected).is_err());
        remove_playlist_entries(
            &catalog,
            to,
            &[
                PlaylistEntrySelection {
                    position: 0,
                    track_id: b,
                },
                PlaylistEntrySelection {
                    position: 2,
                    track_id: c,
                },
            ],
        )?;
        let remaining: Vec<_> = catalog_playlist_tracks(&catalog, to)?
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(remaining, [a, a, d]);
        assert_eq!(catalog_playlist_tracks(&catalog, from)?.len(), 4);
        assert_eq!(
            catalog_track_preparation(&catalog, b)?.marks[0].slot,
            Some(1)
        );
        assert!(files[1].exists());
        assert!(append_catalog_tracks(&catalog, to, &[a, i64::MAX]).is_err());
        assert_eq!(catalog_playlist_tracks(&catalog, to)?.len(), 3);
        Ok(())
    }
}
