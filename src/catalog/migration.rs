use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    path::{Path, PathBuf},
};

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Nullable, Text},
};
use serde::Serialize;

use super::{
    ImportWarning, ImportedTrack, Result,
    duplicates::verify_relinked_audio,
    invalid,
    rekordbox_xml::{local_file_path, read_collection},
    sqlite::{
        CatalogPlaylist, Id, checked_catalog_destination, import_playlist_id, import_source,
        open_read_only, refresh_track, replace_playlist_entries, update_catalog, write_catalog,
    },
};

pub(super) const MAX_MIGRATION_WARNINGS: usize = 100;

#[derive(Debug)]
pub(super) struct CollectionImport {
    pub source: PathBuf,
    pub tracks: Vec<(String, ImportedTrack)>,
    pub playlists: Vec<CollectionPlaylist>,
    pub warnings: Vec<ImportWarning>,
    pub omitted_warnings: usize,
}

#[derive(Debug)]
pub(super) struct CollectionPlaylist {
    pub path: Vec<String>,
    pub entry_keys: Vec<String>,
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
}

impl CatalogPlaylist {
    /// The all-tracks view generated when importing a Rekordbox collection.
    pub fn is_collection(&self) -> bool {
        self.path.is_empty()
    }
}

/// Import the collection and nested playlists in one transaction. Reimport
/// refreshes playlists present in the source and keeps local preparation edits.
pub fn import_rekordbox_collection(
    xml_path: &Path,
    catalog_path: &Path,
) -> Result<CollectionImportReport> {
    write_collection(read_collection(xml_path)?, catalog_path)
}

/// Import a Rekordbox 6 or 7 master database from a file, backup folder, or Backup Library ZIP.
/// ZIP input uses the root `master.db` and matching DAT analysis. Audio remains in place.
/// Flat history lists are included under a Rekordbox History folder.
/// Source files are read-only. Native smart rules, cloud state, empty folders,
/// and variable grids are outside Wavebox's native migration support.
pub fn import_rekordbox_database(
    source: &Path,
    catalog_path: &Path,
) -> Result<CollectionImportReport> {
    write_collection(
        super::rekordbox_database::read_database(source)?,
        catalog_path,
    )
}

fn write_collection(
    imported: CollectionImport,
    catalog_path: &Path,
) -> Result<CollectionImportReport> {
    let path = checked_catalog_destination(
        catalog_path,
        &imported.source,
        imported.tracks.iter().map(|(_, track)| track),
    )?;
    let (collection_id, missing) = write_catalog(&path, |connection| {
        super::metadata::ensure_source_metadata(connection)?;
        let source_id = import_source(connection, &imported.source)?;
        let collection_id = import_playlist_id(connection, source_id, &[])?;
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS rekordbox_playlist_order (
              playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
              position INTEGER NOT NULL CHECK (position >= 0)
            )",
        )?;
        sql_query(
            "DELETE FROM rekordbox_playlist_order WHERE playlist_id IN (SELECT id FROM playlists WHERE source_id = ?)",
        ).bind::<BigInt, _>(source_id).execute(connection)?;
        set_order(connection, collection_id, 0)?;
        let mut keys = HashMap::with_capacity(imported.tracks.len());
        let mut entries = Vec::with_capacity(imported.tracks.len());
        for (key, track) in &imported.tracks {
            let id = refresh_track(connection, source_id, key, track)?;
            entries.push(id);
            keys.insert(key, id);
        }
        replace_playlist_entries(connection, collection_id, entries)?;
        for (index, playlist) in imported.playlists.iter().enumerate() {
            let id = import_playlist_id(connection, source_id, &playlist.path)?;
            replace_playlist_entries(
                connection,
                id,
                playlist.entry_keys.iter().map(|key| keys[key]),
            )?;
            set_order(connection, id, index + 1)?;
        }
        let missing = missing_media_in(connection, collection_id)?;
        Ok((collection_id, missing.len()))
    })?;
    Ok(CollectionImportReport {
        collection_id,
        playlists: imported.playlists.len(),
        tracks: imported.tracks.len(),
        missing,
        warnings: imported.warnings,
        omitted_warnings: imported.omitted_warnings,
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
    .ok_or_else(|| invalid("Choose a Rekordbox playlist or collection"))?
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

/// Relink unavailable local Rekordbox files within a user-selected folder.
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
        import_rekordbox_playlist, save_track_preparation,
    };

    const XML: &str = include_str!("../../tests/fixtures/rekordbox-playlist.xml");

    fn write_wav(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut wav = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        wav.write_sample(1_i16).unwrap();
        wav.finalize().unwrap();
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
