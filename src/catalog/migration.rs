use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    path::{Path, PathBuf},
};

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection, sql_query,
    sql_types::{BigInt, Bool, Integer, Nullable, Text},
};
use serde::Serialize;

use super::{
    ImportReport, ImportWarning, ImportedTrack, Result, SmartPlaylistRules,
    duplicates::verify_relinked_audio,
    invalid,
    rekordbox_xml::{local_file_path, read_import},
    sqlite::{
        CatalogPlaylist, Id, checked_catalog_destination, import_playlist_id, import_source,
        open_read_only, refresh_track, replace_playlist_entries, update_catalog, write_catalog,
    },
};

pub(super) const MAX_MIGRATION_WARNINGS: usize = 100;

#[derive(Debug, Default)]
pub(super) struct CollectionImport {
    pub source: PathBuf,
    pub tracks: Vec<(String, ImportedTrack)>,
    pub rekordbox_metadata: HashMap<String, RekordboxTrackMetadata>,
    pub playlists: Vec<CollectionPlaylist>,
    pub warnings: Vec<ImportWarning>,
    pub omitted_warnings: usize,
    pub rekordbox: RekordboxMigrationReport,
}

impl CollectionImport {
    pub(super) fn new(source: PathBuf) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }
}

#[derive(Debug)]
pub(super) struct CollectionPlaylist {
    pub path: Vec<String>,
    pub entry_keys: Vec<String>,
    pub smart_rules: Option<SmartPlaylistRules>,
}

#[derive(Debug)]
pub(super) struct RekordboxTrackMetadata {
    pub source_has_date: bool,
    pub date_added: Option<String>,
    pub label: Option<String>,
    pub play_count: Option<i32>,
}

impl RekordboxTrackMetadata {
    pub(super) fn date(value: &str) -> Option<String> {
        let date = value.get(..10)?;
        if value.len() != 10 && !matches!(value.as_bytes()[10], b' ' | b'T') {
            return None;
        }
        let parsed = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
        (parsed.to_string() == date).then(|| date.to_owned())
    }
}

#[derive(Debug, Serialize)]
pub struct CollectionImportReport {
    pub collection_id: i64,
    pub playlists: usize,
    pub tracks: usize,
    /// Number of tracks with unavailable media in the resulting collection.
    pub missing: usize,
    /// Other source issues. Use `catalog_missing_media` for missing paths.
    pub warnings: Vec<ImportWarning>,
    pub omitted_warnings: usize,
    pub rekordbox: RekordboxMigrationReport,
}

#[derive(Debug, Default, Serialize)]
pub struct RekordboxMigrationReport {
    /// Smart playlists whose native conditions were translated into editable rules.
    pub smart_playlists_translated: usize,
    /// Smart playlists whose saved membership was imported as an ordinary playlist.
    pub smart_playlists_snapshotted: usize,
    /// Unsupported history folders, nested lists and history types from the source.
    pub history_items_skipped: usize,
    pub omitted_items: usize,
    pub items: Vec<RekordboxMigrationItem>,
}

#[derive(Debug, Serialize)]
pub struct RekordboxMigrationItem {
    pub action: RekordboxMigrationAction,
    pub source_id: String,
    pub path: Vec<String>,
    /// Saved playlist entries retained or stored plays skipped, depending on action.
    pub entries: usize,
    /// Condition elements found in a readable native smart playlist rule document.
    pub rule_count: Option<usize>,
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RekordboxMigrationAction {
    SmartPlaylistTranslated,
    SmartPlaylistSnapshot,
    SkippedHistoryFolder,
    SkippedDisconnectedHistory,
    SkippedHistoryType,
}

impl RekordboxMigrationReport {
    pub(super) fn record(&mut self, item: RekordboxMigrationItem) {
        match item.action {
            RekordboxMigrationAction::SmartPlaylistTranslated => {
                self.smart_playlists_translated += 1
            }
            RekordboxMigrationAction::SmartPlaylistSnapshot => {
                self.smart_playlists_snapshotted += 1
            }
            _ => self.history_items_skipped += 1,
        }
        if self.items.len() < MAX_MIGRATION_WARNINGS {
            self.items.push(item);
        } else {
            self.omitted_items += 1;
        }
    }
}

impl CatalogPlaylist {
    /// The all-tracks view generated when importing an external collection.
    pub fn is_collection(&self) -> bool {
        self.path.is_empty()
    }
}

/// Import one playlist from a read-only Rekordbox XML export into a Wavebox catalog.
pub fn import_rekordbox_playlist(
    xml_path: &Path,
    catalog_path: &Path,
    playlist_path: &[String],
) -> Result<ImportReport> {
    let imported = read_import(xml_path, Some(playlist_path))?;
    let playlist = imported
        .playlists
        .first()
        .ok_or_else(|| invalid("Missing selected playlist"))?;
    let (playlist_id, _) = write_import(&imported, catalog_path, Some(playlist))?;
    Ok(ImportReport {
        playlist_id,
        path: playlist_path.to_vec(),
        entries: playlist.entry_keys.len(),
        tracks: imported.tracks.len(),
        warnings: imported.warnings,
    })
}

/// Import the collection and nested playlists in one transaction. Reimport
/// refreshes playlists present in the source and keeps local preparation edits.
pub fn import_rekordbox_collection(
    xml_path: &Path,
    catalog_path: &Path,
) -> Result<CollectionImportReport> {
    write_collection(read_import(xml_path, None)?, catalog_path)
}

/// Import a Rekordbox 6 or 7 master database from a file, backup folder, or Backup Library ZIP.
/// ZIP input uses the root `master.db` and matching DAT analysis. Audio remains in place.
/// History lists keep their source folder paths under Rekordbox History.
/// Source files are read-only. Unsupported smart rules retain their saved entries.
pub fn import_rekordbox_database(
    source: &Path,
    catalog_path: &Path,
) -> Result<CollectionImportReport> {
    write_collection(
        super::rekordbox_database::read_database(source)?,
        catalog_path,
    )
}

pub(super) fn write_collection(
    imported: CollectionImport,
    catalog_path: &Path,
) -> Result<CollectionImportReport> {
    let (collection_id, missing) = write_import(&imported, catalog_path, None)?;
    Ok(CollectionImportReport {
        collection_id,
        playlists: imported.playlists.len(),
        tracks: imported.tracks.len(),
        missing,
        warnings: imported.warnings,
        omitted_warnings: imported.omitted_warnings,
        rekordbox: imported.rekordbox,
    })
}

fn write_import(
    imported: &CollectionImport,
    catalog_path: &Path,
    selected: Option<&CollectionPlaylist>,
) -> Result<(i64, usize)> {
    let path = checked_catalog_destination(
        catalog_path,
        &imported.source,
        imported.tracks.iter().map(|(_, track)| track),
    )?;
    write_catalog(&path, |connection| {
        let source_id = import_source(connection, &imported.source)?;
        let primary_path = selected
            .map(|playlist| playlist.path.as_slice())
            .unwrap_or_default();
        let primary_id = import_playlist_id(connection, source_id, primary_path)?;
        if selected.is_none() {
            sql_query(
                "DELETE FROM rekordbox_playlist_order WHERE playlist_id IN (SELECT id FROM playlists WHERE source_id = ?)",
            ).bind::<BigInt, _>(source_id).execute(connection)?;
            set_order(connection, primary_id, 0)?;
            sql_query(
                "DELETE FROM rekordbox_track_metadata WHERE track_id IN (
                           SELECT id FROM tracks WHERE source_id = ?)",
            )
            .bind::<BigInt, _>(source_id)
            .execute(connection)?;
        }
        let mut keys = HashMap::with_capacity(imported.tracks.len());
        let mut entries = Vec::with_capacity(imported.tracks.len());
        for (key, track) in &imported.tracks {
            let id = refresh_track(connection, source_id, key, track)?;
            if let Some(metadata) = imported.rekordbox_metadata.get(key) {
                sql_query(
                    "INSERT INTO rekordbox_track_metadata (track_id, date_added, label, play_count)
                     VALUES (?, CASE WHEN ? THEN ? ELSE (
                         SELECT day FROM track_added_dates WHERE track_id = ?
                     ) END, ?, ?)",
                )
                .bind::<BigInt, _>(id)
                .bind::<Bool, _>(metadata.source_has_date)
                .bind::<Nullable<Text>, _>(metadata.date_added.as_deref())
                .bind::<BigInt, _>(id)
                .bind::<Nullable<Text>, _>(metadata.label.as_deref())
                .bind::<Nullable<Integer>, _>(metadata.play_count)
                .execute(connection)?;
            }
            entries.push(id);
            keys.insert(key, id);
        }
        if let Some(playlist) = selected {
            replace_playlist_entries(
                connection,
                primary_id,
                playlist.entry_keys.iter().map(|key| keys[key]),
            )?;
            return Ok((primary_id, 0));
        }
        replace_playlist_entries(connection, primary_id, entries)?;
        for (index, playlist) in imported.playlists.iter().enumerate() {
            let id = import_playlist_id(connection, source_id, &playlist.path)?;
            replace_playlist_entries(
                connection,
                id,
                playlist.entry_keys.iter().map(|key| keys[key]),
            )?;
            super::smart::refresh_imported_rules(connection, id, playlist.smart_rules.as_ref())?;
            set_order(connection, id, index + 1)?;
        }
        Ok((primary_id, missing_media_in(connection, primary_id)?.len()))
    })
}

fn set_order(connection: &mut SqliteConnection, playlist_id: i64, position: usize) -> Result<()> {
    sql_query("INSERT INTO rekordbox_playlist_order (playlist_id, position) VALUES (?, ?)")
        .bind::<BigInt, _>(playlist_id)
        .bind::<BigInt, _>(i64::try_from(position)?)
        .execute(connection)?;
    Ok(())
}

#[derive(Debug, QueryableByName, Serialize)]
pub struct MissingMediaTrack {
    #[diesel(sql_type = BigInt)]
    pub id: i64,
    #[diesel(sql_type = Nullable<Text>)]
    pub title: Option<String>,
    #[diesel(sql_type = Text)]
    pub location: String,
    #[diesel(sql_type = Nullable<Text>)]
    pub local_path: Option<String>,
}

/// List unavailable tracks in the selected playlist's migrated collection.
/// A single-playlist import without a collection is scoped to that playlist.
pub fn catalog_missing_media(path: &Path, playlist_id: i64) -> Result<Vec<MissingMediaTrack>> {
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let scope = migration_scope(connection, playlist_id)?;
        missing_media_in(connection, scope)
    })
}

fn migration_scope(connection: &mut SqliteConnection, playlist_id: i64) -> Result<i64> {
    Ok(sql_query(
        "SELECT coalesce(c.id, p.id) AS id FROM playlists p JOIN sources s ON s.id = p.source_id
         LEFT JOIN playlists c ON c.source_id = p.source_id AND c.path_json = '[]'
         WHERE p.id = ? AND s.xml_path != 'wavebox:local'",
    )
    .bind::<BigInt, _>(playlist_id)
    .get_result::<Id>(connection)
    .optional()?
    .ok_or_else(|| invalid("Choose an imported playlist or collection"))?
    .id)
}

fn missing_media_in(
    connection: &mut SqliteConnection,
    playlist_id: i64,
) -> Result<Vec<MissingMediaTrack>> {
    let tracks = sql_query(
        "SELECT t.id, t.title, t.location, t.local_path FROM playlist_entries e
         JOIN tracks t ON t.id = e.track_id WHERE e.playlist_id = ?
         GROUP BY t.id ORDER BY min(e.position)",
    )
    .bind::<BigInt, _>(playlist_id)
    .load::<MissingMediaTrack>(connection)?;
    Ok(tracks
        .into_iter()
        .filter(|track| {
            !track
                .local_path
                .as_deref()
                .is_some_and(|path| Path::new(path).is_file())
        })
        .collect())
}

#[derive(Debug, Default, Eq, PartialEq, Serialize)]
pub struct RelinkReport {
    pub relinked: usize,
    pub ambiguous: usize,
    pub unmatched: usize,
}

/// Relink unavailable local files from an imported collection within a user-selected folder.
/// When names collide, the longest unique original path suffix wins. Never
/// guess between tied files or assign one file to distinct original paths.
pub fn relink_missing_media(path: &Path, playlist_id: i64, folder: &Path) -> Result<RelinkReport> {
    let folder = folder.canonicalize()?;
    if !folder.is_dir() {
        return Err(invalid("Choose a folder to search for audio files").into());
    }
    let tracks = catalog_missing_media(path, playlist_id)?;
    let originals: Vec<_> = tracks
        .iter()
        .map(|track| local_file_path(&track.location))
        .collect();
    let names: HashSet<_> = originals
        .iter()
        .flatten()
        .filter_map(|path| filename(path))
        .collect();
    let candidates = find_candidates(folder, &names)?;
    let mut report = RelinkReport::default();
    let mut matches = Vec::new();
    let mut claims = HashMap::<&Path, HashSet<&Path>>::new();
    for (track, original) in tracks.iter().zip(&originals) {
        let Some(original) = original.as_deref() else {
            report.unmatched += 1;
            continue;
        };
        let options = filename(original)
            .and_then(|name| candidates.get(&name))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut ranked = options
            .iter()
            .map(|candidate| (matching_suffix(original, candidate), candidate.as_path()));
        if let Some(first) = ranked.next() {
            let (best, tied) =
                ranked.fold((first, false), |(best, tied), candidate| {
                    match candidate.0.cmp(&best.0) {
                        std::cmp::Ordering::Greater => (candidate, false),
                        std::cmp::Ordering::Equal => (best, true),
                        std::cmp::Ordering::Less => (best, tied),
                    }
                });
            if tied {
                report.ambiguous += 1;
            } else {
                claims.entry(best.1).or_default().insert(original);
                matches.push((track, best.1));
            }
        } else {
            report.unmatched += 1;
        }
    }
    let relinks: Vec<_> = matches
        .into_iter()
        .filter(|(_, candidate)| {
            if claims[candidate].len() > 1 {
                report.ambiguous += 1;
                false
            } else {
                true
            }
        })
        .collect();
    if relinks.is_empty() {
        return Ok(report);
    }
    update_catalog(path, |connection| {
        let scope = migration_scope(connection, playlist_id)?;
        for (track, candidate) in &relinks {
            verify_relinked_audio(connection, track.id, candidate)?;
            let local_path = candidate
                .to_str()
                .ok_or_else(|| invalid("Audio path must be UTF-8"))?;
            let changed = sql_query(
                "UPDATE tracks SET local_path = ? WHERE id = ? AND location = ? AND local_path IS ?
                 AND EXISTS (SELECT 1 FROM playlist_entries WHERE playlist_id = ? AND track_id = tracks.id)",
            )
            .bind::<Text, _>(local_path)
            .bind::<BigInt, _>(track.id)
            .bind::<Text, _>(&track.location)
            .bind::<Nullable<Text>, _>(track.local_path.as_deref())
            .bind::<BigInt, _>(scope)
            .execute(connection)?;
            if changed != 1
                || !candidate.is_file()
                || track
                    .local_path
                    .as_deref()
                    .is_some_and(|old| Path::new(old).is_file())
            {
                return Err(invalid(
                    "Missing media changed during relink. Review the list and retry.",
                )
                .into());
            }
        }
        Ok(())
    })?;
    report.relinked = relinks.len();
    Ok(report)
}

fn filename(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_str()?.to_lowercase())
}

fn matching_suffix(original: &Path, candidate: &Path) -> usize {
    original
        .components()
        .rev()
        .zip(candidate.components().rev())
        .take_while(|(left, right)| left.as_os_str().eq_ignore_ascii_case(right.as_os_str()))
        .count()
}

fn find_candidates(
    folder: PathBuf,
    names: &HashSet<String>,
) -> Result<HashMap<String, Vec<PathBuf>>> {
    let mut candidates = HashMap::<String, Vec<PathBuf>>::new();
    let mut folders = vec![folder];
    if names.is_empty() {
        return Ok(candidates);
    }
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let path = entry.path();
            if file_type.is_dir() {
                folders.push(path);
            } else if file_type.is_file()
                && let Some(name) = filename(&path).filter(|name| names.contains(name))
                && path.to_str().is_some()
                && File::open(&path)
                    .ok()
                    .and_then(|file| rodio::Decoder::try_from(file).ok())
                    .is_some()
            {
                candidates.entry(name).or_default().push(path);
            }
        }
    }
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{
        PreparationEdit, catalog_playlist_tracks, catalog_playlists, catalog_track_preparation,
        import_apple_music_xml, import_rekordbox_playlist, save_track_preparation,
    };

    const XML: &str = include_str!("../../tests/fixtures/rekordbox-playlist.xml");

    fn write_wav(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::test_audio::write_wav(path, 1, 44_100, [1_i16]).unwrap();
    }

    #[test]
    fn apple_xml_keeps_local_playlist_order_and_relinks_without_modifying_the_export() {
        let sandbox = tempfile::tempdir().unwrap();
        let folder = sandbox.path();
        let xml = folder.join("Library.xml");
        let db = folder.join("catalog.sqlite");
        let local = folder.join("Élan & Beat.wav");
        write_wav(&local);
        let moved = folder.join("New/Artist/Album/missing.wav");
        write_wav(&moved);

        let source = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Library Persistent ID</key><string>1122334455667788</string>
  <key>Tracks</key><dict>
    <key>7</key><dict>
      <key>Track ID</key><integer>7</integer>
      <key>Persistent ID</key><string>1111000022220000</string>
      <key>Track Type</key><string>File</string>
      <key>Name</key><string>Élan &amp; Beat</string>
      <key>Artist</key><string>Test Artist</string>
      <key>BPM</key><integer>123</integer>
      <key>Rating</key><integer>80</integer>
      <key>Location</key><string>@LOCAL@</string>
    </dict>
    <key>9</key><dict>
      <key>Track ID</key><integer>9</integer>
      <key>Persistent ID</key><string>3333000044440000</string>
      <key>Track Type</key><string>File</string>
      <key>Name</key><string>Moved</string>
      <key>Location</key><string>file://localhost/Old/Artist/Album/missing.wav</string>
    </dict>
    <key>10</key><dict>
      <key>Track Type</key><string>Remote</string>
      <key>Apple Music</key><true/>
      <key>Location</key><string>@LOCAL@</string>
    </dict>
    <key>11</key><dict>
      <key>Track Type</key><string>File</string>
      <key>Has Video</key><true/>
      <key>Location</key><string>@LOCAL@</string>
    </dict>
  </dict>
  <key>Playlists</key><array>
    <dict>
      <key>Name</key><string>Library</string>
      <key>Master</key><true/>
    </dict>
    <dict>
      <key>Name</key><string>Warmup</string>
      <key>Playlist Persistent ID</key><string>5555000066660000</string>
      <key>Parent Persistent ID</key><string>7777000088880000</string>
      <key>Playlist Items</key><array>
        <dict><key>Track ID</key><integer>9</integer></dict>
        <dict><key>Track ID</key><integer>10</integer></dict>
        <dict><key>Track ID</key><integer>7</integer></dict>
        <dict><key>Track ID</key><integer>11</integer></dict>
        <dict><key>Track ID</key><integer>9</integer></dict>
        <dict><key>Track ID</key><integer>999</integer></dict>
      </array>
    </dict>
    <dict>
      <key>Name</key><string>Club</string>
      <key>Folder</key><true/>
      <key>Playlist Persistent ID</key><string>7777000088880000</string>
      <key>Parent Persistent ID</key><string>99990000AAAA0000</string>
    </dict>
    <dict>
      <key>Name</key><string>Sets</string>
      <key>Folder</key><true/>
      <key>Playlist Persistent ID</key><string>99990000AAAA0000</string>
    </dict>
  </array>
</dict></plist>"#
            .replace(
                "@LOCAL@",
                &url::Url::from_file_path(&local)
                    .unwrap()
                    .as_str()
                    .replace('&', "&amp;"),
            );
        fs::write(&xml, &source).unwrap();
        assert!(import_apple_music_xml(&xml, &xml).is_err());
        let report = import_apple_music_xml(&xml, &db).unwrap();
        assert_eq!(
            (
                report.collection.playlists,
                report.collection.tracks,
                report.collection.missing
            ),
            (1, 2, 1)
        );
        assert_eq!(
            (
                report.nonlocal_tracks,
                report.unsupported_tracks,
                report.skipped_entries
            ),
            (1, 1, 3)
        );
        let playlists = catalog_playlists(&db).unwrap();
        let playlist = &playlists[1];
        assert_eq!(playlist.path, ["Sets", "Club", "Warmup"]);
        let tracks = catalog_playlist_tracks(&db, playlist.id).unwrap();
        assert_eq!(
            tracks
                .iter()
                .map(|track| track.display_title())
                .collect::<Vec<_>>(),
            ["Moved", "Élan & Beat", "Moved"]
        );
        assert_eq!(tracks[0].id, tracks[2].id);
        assert_eq!(tracks[1].source_bpm, Some(123.0));
        assert_eq!(tracks[1].rating, Some(4));
        assert_eq!(
            tracks[1].local_path.as_deref().map(Path::new),
            Some(local.as_path())
        );

        let mark = super::super::PositionMark::hot_cue(0, 0);
        save_track_preparation(
            &db,
            tracks[1].id,
            PreparationEdit::Marks {
                before: &[],
                after: std::slice::from_ref(&mark),
            },
        )
        .unwrap();

        let relink = relink_missing_media(&db, playlist.id, &folder.join("New")).unwrap();
        assert_eq!(relink.relinked, 1);
        assert!(catalog_missing_media(&db, playlist.id).unwrap().is_empty());
        assert_eq!(fs::read_to_string(&xml).unwrap(), source);

        let changed_ids = source
            .replace("<key>7</key>", "<key>70</key>")
            .replace("<integer>7</integer>", "<integer>70</integer>");
        fs::write(&xml, &changed_ids).unwrap();
        let reimport = import_apple_music_xml(&xml, &db).unwrap();
        assert_eq!(
            reimport.collection.collection_id,
            report.collection.collection_id
        );
        assert_eq!(reimport.collection.missing, 0);
        let refreshed = catalog_playlist_tracks(&db, playlist.id).unwrap();
        assert_eq!(refreshed[1].id, tracks[1].id);
        assert_eq!(
            catalog_track_preparation(&db, tracks[1].id).unwrap().marks,
            [mark],
        );
        assert_eq!(
            refreshed[0].local_path.as_deref().map(Path::new),
            Some(moved.canonicalize().unwrap().as_path())
        );
        assert_eq!(fs::read_to_string(&xml).unwrap(), changed_ids);

        let single = folder.join("Warmup.xml");
        let (header, _) = changed_ids.split_once("<key>Playlists</key>").unwrap();
        let isolated_playlist = format!(
            r#"{header}
<key>Playlists</key><array><dict>
  <key>Name</key><string>Warmup</string>
  <key>All Items</key><true/>
  <key>Playlist Items</key><array>
    <dict><key>Track ID</key><integer>70</integer></dict>
    <dict><key>Track ID</key><integer>70</integer></dict>
  </array>
</dict></array></dict></plist>"#
        );
        fs::write(&single, &isolated_playlist).unwrap();
        let single_report = import_apple_music_xml(&single, &db).unwrap();
        assert_ne!(
            single_report.collection.collection_id,
            report.collection.collection_id
        );
        let playlists = catalog_playlists(&db).unwrap();
        let leaf = playlists
            .iter()
            .find(|playlist| playlist.path == ["Warmup"])
            .unwrap();
        let single_tracks = catalog_playlist_tracks(&db, leaf.id).unwrap();
        assert_eq!(single_tracks.len(), 2);
        assert_eq!(single_tracks[0].id, single_tracks[1].id);
        assert_eq!(single_tracks[0].display_title(), "Élan & Beat");
    }

    #[test]
    fn migrates_nested_xml_in_order_with_stable_shared_tracks_and_preparation() {
        let sandbox = tempfile::tempdir().unwrap();
        let directory = sandbox.path();
        let xml = directory.join("source.xml");
        let db = directory.join("catalog.sqlite");
        let location = url::Url::from_directory_path(directory).unwrap();
        let source = XML
            .replace("@MEDIA@", location.path().trim_matches('/'))
            .replace("Entries=\"3\">\n    <TRACK", "Entries=\"4\">\n    <TRACK")
            .replace(
                "</COLLECTION>",
                "<TRACK TrackID=\"10\" Name=\"Unplaylisted\"/></COLLECTION>",
            );
        fs::write(&xml, &source).unwrap();
        write_wav(&directory.join("Élan %20.wav"));
        let other_path = vec!["Other".to_owned(), "A/B".to_owned()];
        let existing = import_rekordbox_playlist(&xml, &db, &other_path).unwrap();
        let existing_id = catalog_playlist_tracks(&db, existing.playlist_id).unwrap()[0].id;
        let original = catalog_track_preparation(&db, existing_id).unwrap();
        let mut edited = original.marks.clone();
        edited[0].name = "Custom".into();
        save_track_preparation(
            &db,
            existing_id,
            PreparationEdit::Marks {
                before: &original.marks,
                after: &edited,
            },
        )
        .unwrap();

        let report = import_rekordbox_collection(&xml, &db).unwrap();
        assert_eq!((report.playlists, report.tracks, report.missing), (3, 4, 3));
        let playlists = catalog_playlists(&db).unwrap();
        assert!(playlists[0].is_collection());
        assert_eq!(playlists[0].id, report.collection_id);
        assert_eq!(playlists[1].path, ["Test & Sets", "A/B"]);
        assert_eq!(playlists[2].path, ["Test & Sets", "Empty"]);
        assert_eq!(playlists[3].path, other_path);
        assert_eq!(playlists[3].id, existing.playlist_id);
        let tracks = catalog_playlist_tracks(&db, report.collection_id).unwrap();
        assert_eq!(tracks[0].id, existing_id);
        assert_eq!(tracks[3].title.as_deref(), Some("Unplaylisted"));
        let repeated = catalog_playlist_tracks(&db, playlists[1].id).unwrap();
        assert_eq!(
            repeated.iter().map(|track| track.id).collect::<Vec<_>>(),
            [existing_id, tracks[1].id, existing_id]
        );
        assert_eq!(
            catalog_track_preparation(&db, existing_id).unwrap().marks,
            edited
        );

        // A malformed reimport fails before changing the catalog.
        fs::write(&xml, source.replace("Key=\"7\"", "Key=\"70\"")).unwrap();
        assert!(import_rekordbox_collection(&xml, &db).is_err());
        assert_eq!(
            catalog_playlist_tracks(&db, playlists[1].id).unwrap().len(),
            3
        );
        assert_eq!(
            catalog_track_preparation(&db, existing_id).unwrap().marks,
            edited
        );
    }

    #[test]
    fn folder_relink_skips_ties_prefers_suffix_and_survives_import() {
        let sandbox = tempfile::tempdir().unwrap();
        let directory = sandbox.path();
        let xml = directory.join("source.xml");
        let db = directory.join("catalog.sqlite");
        let lost = directory.join("Old/Artist/Album");
        let location = url::Url::from_directory_path(&lost).unwrap();
        let source = XML.replace("@MEDIA@", location.path().trim_matches('/'));
        fs::write(&xml, &source).unwrap();
        let imported = import_rekordbox_collection(&xml, &db).unwrap();
        let songs = directory.join("New");
        let nested = songs.join("Artist/Album/missing.wav");
        write_wav(&nested);
        write_wav(&songs.join("Other/missing.wav"));
        write_wav(&songs.join("A/Élan %20.wav"));
        write_wav(&songs.join("B/Élan %20.wav"));
        let playlists = catalog_playlists(&db).unwrap();
        let report = relink_missing_media(&db, playlists[1].id, &songs).unwrap();
        assert_eq!(
            report,
            RelinkReport {
                relinked: 1,
                ambiguous: 1,
                unmatched: 1
            }
        );
        let after = catalog_playlist_tracks(&db, imported.collection_id).unwrap();
        assert_eq!(
            after[1].local_path.as_deref(),
            nested.canonicalize().unwrap().to_str()
        );
        assert!(after[1].location.ends_with("/Old/Artist/Album/missing.wav"));
        assert_eq!(
            catalog_missing_media(&db, playlists[1].id).unwrap().len(),
            2
        );
        assert_eq!(fs::read_to_string(&xml).unwrap(), source);

        let again = import_rekordbox_collection(&xml, &db).unwrap();
        assert_eq!(again.collection_id, imported.collection_id);
        assert_eq!(again.missing, 2);
        let refreshed = catalog_playlist_tracks(&db, imported.collection_id).unwrap();
        assert_eq!(
            (refreshed[1].id, &refreshed[1].local_path),
            (after[1].id, &after[1].local_path)
        );
    }
}
