use std::{
    collections::HashMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Binary, Integer, Nullable, Text},
};

use super::{
    CatalogTrack, MarkKind, PositionMark, PreparationEdit, Result, TrackMetadataEdit,
    TrackPreparation,
    device::read_fingerprint,
    invalid,
    metadata::{load_metadata_edit, save_metadata_edit_in},
    my_tags::carry_my_tags,
    preparation::{
        PreparationOverrideFlags, censor::ordered_regions, read_preparation_with_overrides,
        save_preparation_in, save_preparation_in_with_override,
    },
    sqlite::{Id, catalog_rows_in, check_catalog, open_read_only, update_catalog},
};

type Fingerprint = [u8; 32];

/// Byte-identical groups found in the catalog and the number of tracks whose media was unavailable.
#[derive(Debug)]
pub struct CatalogDuplicateReview {
    pub groups: Vec<DuplicateGroup>,
    pub unavailable: usize,
}

/// A group of tracks that share the same audio bytes at review time.
#[derive(Clone, Debug)]
pub struct DuplicateGroup {
    catalog: PathBuf,
    fingerprint: Fingerprint,
    tracks: Vec<DuplicateTrack>,
    conflict: Option<String>,
}

impl DuplicateGroup {
    pub fn tracks(&self) -> &[DuplicateTrack] {
        &self.tracks
    }

    pub fn conflict(&self) -> Option<&str> {
        self.conflict.as_deref()
    }
}

/// A catalog track and its preparation and playlist counts at review time.
#[derive(Clone, Debug, PartialEq)]
pub struct DuplicateTrack {
    pub id: i64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub path: PathBuf,
    pub source: String,
    pub external_key: String,
    pub playlist_entries: usize,
    pub cues: usize,
    pub loops: usize,
    pub grid_anchors: usize,
    pub key_code: Option<i32>,
    preparation: TrackPreparation,
    overrides: PreparationOverrideFlags,
    edits: TrackMetadataEdit,
}

/// Catalog rows consolidated and playlist references updated in a completed merge.
#[derive(Debug)]
pub struct DuplicateMergeReport {
    pub canonical_id: i64,
    pub merged: usize,
    pub playlist_entries: usize,
}

/// Review exact local-file duplicates. Files of a unique size need no digest.
pub fn catalog_duplicate_tracks(path: &Path) -> Result<CatalogDuplicateReview> {
    let mut review = CatalogDuplicateReview {
        groups: Vec::new(),
        unavailable: 0,
    };
    if !path.try_exists()? {
        return Ok(review);
    }
    let catalog = path.canonicalize()?;
    let mut by_size: HashMap<u64, Vec<CatalogTrack>> = HashMap::new();
    for track in super::catalog_tracks(&catalog)? {
        if let Some(local) = track.local_path.as_deref()
            && let Ok(metadata) = fs::metadata(local)
            && metadata.is_file()
        {
            by_size.entry(metadata.len()).or_default().push(track);
        } else {
            review.unavailable += 1;
        }
    }
    let mut by_fingerprint = HashMap::<Fingerprint, Vec<(i64, PathBuf)>>::new();
    let mut cached = HashMap::new();
    for tracks in by_size.into_values().filter(|tracks| tracks.len() > 1) {
        for track in tracks {
            let Some(local) = track.local_path.map(PathBuf::from) else {
                continue;
            };
            if let Some(fingerprint) = *cached
                .entry(local.clone())
                .or_insert_with(|| read_fingerprint(&local).ok())
            {
                by_fingerprint
                    .entry(fingerprint)
                    .or_default()
                    .push((track.id, local));
            } else {
                review.unavailable += 1;
            }
        }
    }
    let groups: Vec<_> = by_fingerprint
        .into_iter()
        .filter(|(_, members)| members.len() > 1)
        .collect();
    if groups.is_empty() {
        return Ok(review);
    }
    let ids: Vec<_> = groups
        .iter()
        .flat_map(|(_, members)| members.iter().map(|(id, _)| *id))
        .collect();
    let mut connection = open_read_only(&catalog)?;
    connection.transaction(|connection| {
        let mut reviewed: HashMap<_, _> = load_members(connection, &ids)?
            .into_iter()
            .map(|member| (member.id, member))
            .collect();
        for (fingerprint, mut members) in groups {
            members.sort_unstable_by_key(|(id, _)| *id);
            let tracks = members
                .into_iter()
                .map(|(id, path)| {
                    reviewed
                        .remove(&id)
                        .filter(|item| item.path == path)
                        .ok_or_else(stale_review)
                })
                .collect::<std::io::Result<Vec<_>>>()?;
            let conflict = merge_preparation(&tracks, 0).err().map(|e| e.to_string());
            review.groups.push(DuplicateGroup {
                catalog: catalog.clone(),
                fingerprint,
                tracks,
                conflict,
            });
        }
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    })?;
    review
        .groups
        .sort_unstable_by_key(|group| group.tracks[0].id);
    Ok(review)
}

/// Keep the chosen row, carry over compatible preparation, and consolidate references atomically.
/// The original files and source identities remain available.
pub fn merge_catalog_duplicates(
    path: &Path,
    group: &DuplicateGroup,
    canonical_id: i64,
) -> Result<DuplicateMergeReport> {
    if path.canonicalize()? != group.catalog {
        return Err(invalid("Choose the catalog used to review these duplicates").into());
    }
    let index = group
        .tracks
        .iter()
        .position(|track| track.id == canonical_id)
        .ok_or_else(|| invalid("Choose a track from this duplicate group"))?;
    let ids: Vec<_> = group.tracks.iter().map(|track| track.id).collect();
    update_catalog(&group.catalog, |connection| {
        let tracks = load_members(connection, &ids)?;
        if tracks != group.tracks {
            return Err(stale_review().into());
        }
        let (preparation, edits, key) = merge_preparation(&tracks, index)?;
        for track in &tracks {
            if read_fingerprint(&track.path).ok() != Some(group.fingerprint) {
                return Err(stale_review().into());
            }
        }

        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS duplicate_track_aliases (
               alias_id INTEGER PRIMARY KEY REFERENCES tracks(id),
               canonical_id INTEGER NOT NULL REFERENCES tracks(id),
               fingerprint BLOB NOT NULL CHECK (length(fingerprint) = 32),
               CHECK (alias_id != canonical_id)
             );
             CREATE INDEX IF NOT EXISTS duplicate_tracks_by_canonical ON duplicate_track_aliases(canonical_id);",
        )?;
        for track in &tracks {
            let mismatch = sql_query(
                "SELECT EXISTS(SELECT 1 FROM duplicate_track_aliases
                   WHERE canonical_id = ? AND fingerprint != ?) AS id",
            )
            .bind::<BigInt, _>(track.id)
            .bind::<Binary, _>(group.fingerprint.as_slice())
            .get_result::<Id>(connection)?;
            if mismatch.id != 0 {
                return Err(
                    invalid("Audio linked by an earlier duplicate merge has changed").into(),
                );
            }
        }
        let canonical = &tracks[index];
        save_preparation_in_with_override(
            connection,
            canonical_id,
            PreparationEdit::Marks {
                before: &canonical.preparation.marks,
                after: &preparation.marks,
            },
            !canonical.overrides.marks && tracks.iter().any(|track| track.overrides.marks),
        )?;
        save_preparation_in_with_override(
            connection,
            canonical_id,
            PreparationEdit::Grid {
                before: &canonical.preparation.grid,
                after: &preparation.grid,
            },
            !canonical.overrides.grid && tracks.iter().any(|track| track.overrides.grid),
        )?;
        save_preparation_in(
            connection,
            canonical_id,
            PreparationEdit::Censor {
                before: &canonical.preparation.censor_regions,
                after: &preparation.censor_regions,
            },
        )?;
        if edits != canonical.edits {
            save_metadata_edit_in(connection, canonical_id, &edits)?;
        }
        carry_my_tags(connection, canonical_id, &ids)?;
        if let Some(key) = key.filter(|key| Some(*key) != canonical.key_code) {
            sql_query("INSERT INTO track_keys (track_id, code) VALUES (?, ?)")
                .bind::<BigInt, _>(canonical_id)
                .bind::<Integer, _>(key)
                .execute(connection)?;
        }

        let mut playlist_entries = 0;
        for track in tracks.iter().filter(|track| track.id != canonical_id) {
            playlist_entries +=
                sql_query("UPDATE playlist_entries SET track_id = ? WHERE track_id = ?")
                    .bind::<BigInt, _>(canonical_id)
                    .bind::<BigInt, _>(track.id)
                    .execute(connection)?;
            // Flatten previously merged groups while keeping every source identity addressable.
            sql_query("UPDATE duplicate_track_aliases SET canonical_id = ? WHERE canonical_id = ?")
                .bind::<BigInt, _>(canonical_id)
                .bind::<BigInt, _>(track.id)
                .execute(connection)?;
            sql_query("INSERT INTO duplicate_track_aliases (alias_id, canonical_id, fingerprint) VALUES (?, ?, ?)")
                .bind::<BigInt, _>(track.id)
                .bind::<BigInt, _>(canonical_id)
                .bind::<Binary, _>(group.fingerprint.as_slice())
                .execute(connection)?;
        }
        Ok(DuplicateMergeReport {
            canonical_id,
            merged: tracks.len() - 1,
            playlist_entries,
        })
    })
}

fn stale_review() -> std::io::Error {
    invalid("These duplicate tracks changed. Scan again before merging.")
}

fn load_members(connection: &mut SqliteConnection, ids: &[i64]) -> Result<Vec<DuplicateTrack>> {
    #[derive(QueryableByName)]
    struct TrackSourceInfo {
        #[diesel(sql_type = BigInt)]
        id: i64,
        #[diesel(sql_type = Text)]
        external_key: String,
        #[diesel(sql_type = Text)]
        source: String,
        #[diesel(sql_type = BigInt)]
        entries: i64,
    }
    let version = check_catalog(connection)?;
    let mut sources = sql_query(
        "WITH candidates AS (SELECT value FROM json_each(?)),
          entry_counts AS (SELECT track_id, count(*) AS entries FROM playlist_entries
                           WHERE track_id IN candidates GROUP BY track_id)
         SELECT t.id, t.external_key, s.xml_path AS source, coalesce(e.entries, 0) AS entries
         FROM tracks t JOIN sources s ON t.source_id = s.id
         LEFT JOIN entry_counts e ON t.id = e.track_id WHERE t.id IN candidates",
    )
    .bind::<Text, _>(serde_json::to_string(ids)?)
    .load::<TrackSourceInfo>(connection)?
    .into_iter()
    .map(|row| (row.id, row))
    .collect::<HashMap<_, _>>();
    catalog_rows_in(connection, ids, version)?
        .into_iter()
        .map(|row| {
            let source = sources.remove(&row.id).ok_or_else(stale_review)?;
            let (preparation, overrides) =
                read_preparation_with_overrides(connection, row.id, version)?;
            let cues = preparation
                .marks
                .iter()
                .filter(|mark| mark.kind == MarkKind::Cue)
                .count();
            Ok(DuplicateTrack {
                id: row.id,
                title: row.title,
                artist: row.artist,
                path: PathBuf::from(row.local_path.ok_or_else(stale_review)?),
                source: source.source,
                external_key: source.external_key,
                playlist_entries: usize::try_from(source.entries)?,
                cues,
                loops: preparation.marks.len() - cues,
                grid_anchors: preparation.grid.len(),
                key_code: row.key_code,
                preparation,
                overrides,
                edits: load_metadata_edit(connection, row.id)?,
            })
        })
        .collect()
}

fn merge_preparation(
    tracks: &[DuplicateTrack],
    index: usize,
) -> Result<(TrackPreparation, TrackMetadataEdit, Option<i32>)> {
    let canonical = &tracks[index];
    let mut preparation = canonical.preparation.clone();
    let mut metadata = canonical.edits.clone();
    let mut key = canonical.key_code;
    let mut slots = HashMap::<i64, &PositionMark>::new();
    for mark in tracks.iter().flat_map(|track| &track.preparation.marks) {
        if let Some(slot) = mark.slot
            && let Some(existing) = slots.insert(slot, mark)
            && existing != mark
        {
            return Err(invalid(format!(
                "Hot cue {} has conflicting marks",
                slot.saturating_add(1)
            ))
            .into());
        }
    }
    for (index_other, track) in tracks.iter().enumerate() {
        if index_other == index {
            continue;
        }
        // Keep repeated marks within each source while sharing identical marks across copies.
        for (index, mark) in track.preparation.marks.iter().enumerate() {
            let count = |marks: &[PositionMark]| marks.iter().filter(|item| *item == mark).count();
            if count(&preparation.marks) <= count(&track.preparation.marks[..index]) {
                preparation.marks.push(mark.clone());
            }
        }
        if !track.preparation.grid.is_empty() {
            if preparation.grid.is_empty() {
                preparation.grid.clone_from(&track.preparation.grid);
            } else if preparation.grid != track.preparation.grid {
                return Err(invalid("Tracks have different beatgrids").into());
            }
        }
        for region in &track.preparation.censor_regions {
            if !preparation.censor_regions.contains(region) {
                preparation.censor_regions.push(*region);
            }
        }
        merge_value(&mut key, &track.key_code, "Detected key")?;
        merge_value(&mut metadata.rating, &track.edits.rating, "Rating")?;
        merge_value(&mut metadata.color, &track.edits.color, "Track color")?;
        for (current, other, field) in [
            (&mut metadata.title, &track.edits.title, "Title"),
            (&mut metadata.artist, &track.edits.artist, "Artist"),
            (&mut metadata.album, &track.edits.album, "Album"),
            (&mut metadata.genre, &track.edits.genre, "Genre"),
            (&mut metadata.comment, &track.edits.comment, "Comments"),
        ] {
            merge_value(current, other, field)?;
        }
    }
    preparation.censor_regions = ordered_regions(preparation.censor_regions)?;
    Ok((preparation, metadata, key))
}

fn merge_value<T: Clone + PartialEq>(
    current: &mut Option<T>,
    other: &Option<T>,
    name: &str,
) -> Result<()> {
    if let Some(other) = other {
        if let Some(value) = current {
            if value != other {
                return Err(invalid(format!("{name} has conflicting values")).into());
            }
        } else {
            *current = Some(other.clone());
        }
    }
    Ok(())
}

pub(super) fn alias_table_exists(connection: &mut SqliteConnection) -> Result<bool> {
    Ok(sql_query(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'duplicate_track_aliases') AS id",
    )
    .get_result::<Id>(connection)?
    .id != 0)
}

pub(super) fn active_tracks_filter(connection: &mut SqliteConnection) -> Result<&'static str> {
    Ok(if alias_table_exists(connection)? {
        " AND NOT EXISTS (SELECT 1 FROM duplicate_track_aliases WHERE alias_id = t.id)"
    } else {
        ""
    })
}

pub(super) fn ensure_active_track(connection: &mut SqliteConnection, id: i64) -> Result<()> {
    if resolve_duplicate_id(connection, id)? != id {
        return Err(
            invalid("This track was merged. Select the track again in the library.").into(),
        );
    }
    Ok(())
}

pub(super) fn resolve_duplicate_id(connection: &mut SqliteConnection, id: i64) -> Result<i64> {
    if alias_table_exists(connection)? {
        let canonical =
            sql_query("SELECT canonical_id AS id FROM duplicate_track_aliases WHERE alias_id = ?")
                .bind::<BigInt, _>(id)
                .get_result::<Id>(connection)
                .optional()?;
        return Ok(canonical.map_or(id, |row| row.id));
    }
    Ok(id)
}

/// A collection refresh can update the original source record, then route membership to the kept row.
/// Refuse changes that would redirect an earlier playlist entry to different audio.
pub(super) fn check_duplicate_source(
    connection: &mut SqliteConnection,
    source: i64,
    key: &str,
    location: &str,
    local_path: Option<&str>,
) -> Result<Option<i64>> {
    #[derive(QueryableByName)]
    struct MergedSource {
        #[diesel(sql_type = BigInt)]
        id: i64,
        #[diesel(sql_type = Text)]
        location: String,
        #[diesel(sql_type = Nullable<Text>)]
        local_path: Option<String>,
        #[diesel(sql_type = Binary)]
        fingerprint: Vec<u8>,
    }
    if !alias_table_exists(connection)? {
        return Ok(None);
    }
    let merged = sql_query(
        "SELECT a.canonical_id AS id, t.location, t.local_path, a.fingerprint
         FROM tracks t JOIN duplicate_track_aliases a ON a.alias_id = t.id OR a.canonical_id = t.id
         WHERE t.source_id = ? AND t.external_key = ? LIMIT 1",
    )
    .bind::<BigInt, _>(source)
    .bind::<Text, _>(key)
    .get_result::<MergedSource>(connection)
    .optional()?;
    let Some(merged) = merged else {
        return Ok(None);
    };
    let same_location = merged.location == location;
    let refreshed_path = if same_location {
        merged.local_path.as_deref().or(local_path)
    } else {
        local_path
    };
    let matches = match refreshed_path.map(Path::new).map(read_fingerprint) {
        Some(Ok(fingerprint)) => fingerprint.as_slice() == merged.fingerprint,
        Some(Err(error)) => same_location && error.kind() == ErrorKind::NotFound,
        None => same_location,
    };
    if !matches {
        return Err(invalid(format!("The media changed for merged track {key}. Restore the reviewed audio before refreshing this source.")).into());
    }
    Ok(Some(merged.id))
}
pub(super) fn verify_relinked_audio(
    connection: &mut SqliteConnection,
    track: i64,
    path: &Path,
) -> Result<()> {
    #[derive(QueryableByName)]
    struct MergeFingerprint {
        #[diesel(sql_type = Binary)]
        fingerprint: Vec<u8>,
    }
    if alias_table_exists(connection)?
        && let Some(link) = sql_query(
            "SELECT fingerprint FROM duplicate_track_aliases WHERE canonical_id = ? LIMIT 1",
        )
        .bind::<BigInt, _>(track)
        .get_result::<MergeFingerprint>(connection)
        .optional()?
        && read_fingerprint(path)?.as_slice() != link.fingerprint
    {
        return Err(invalid(format!(
            "{} is different audio from the merged track",
            path.display()
        ))
        .into());
    }
    Ok(())
}

pub(super) fn lookup_merged_local_path(
    connection: &mut SqliteConnection,
    path: &str,
) -> Result<Option<i64>> {
    #[derive(QueryableByName)]
    struct MergedPath {
        #[diesel(sql_type = BigInt)]
        id: i64,
        #[diesel(sql_type = Binary)]
        fingerprint: Vec<u8>,
    }
    if !alias_table_exists(connection)? {
        return Ok(None);
    }
    let found = sql_query(
        "SELECT a.canonical_id AS id, a.fingerprint
         FROM tracks t JOIN duplicate_track_aliases a ON a.alias_id = t.id
         WHERE t.local_path = ? ORDER BY t.id LIMIT 1",
    )
    .bind::<Text, _>(path)
    .get_result::<MergedPath>(connection)
    .optional()?;
    let Some(found) = found else { return Ok(None) };
    if read_fingerprint(Path::new(path))?.as_slice() != found.fingerprint {
        return Err(invalid(format!("The media changed for merged track {path}")).into());
    }
    Ok(Some(found.id))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::{
        GridAnchor, MarkKind, MusicalKey, PositionMark, PreparationEdit, TrackMetadataEdit,
        add_local_audio, catalog_playlist_tracks, catalog_track_preparation, catalog_tracks,
        create_native_playlist, edit_catalog_metadata, import_rekordbox_collection,
        save_detected_key, save_track_preparation,
    };

    fn audio(path: &Path, sample: i16) -> Result<()> {
        let mut wav = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        wav.write_sample(sample)?;
        wav.finalize()?;
        Ok(())
    }

    struct Library {
        dir: tempfile::TempDir,
        catalog: PathBuf,
        first: PathBuf,
        second: PathBuf,
        distinct: PathBuf,
        playlist: i64,
        ids: [i64; 3],
    }

    fn library() -> Result<Library> {
        let dir = tempfile::tempdir()?;
        let catalog = dir.path().join("catalog.sqlite");
        let first = dir.path().join("First.wav");
        let second = dir.path().join("Second.wav");
        let distinct = dir.path().join("Different content.wav");
        audio(&first, 1)?;
        fs::copy(&first, &second)?;
        audio(&distinct, 2)?;
        let playlist = create_native_playlist(&catalog, "Set")?;
        add_local_audio(
            &catalog,
            playlist,
            &[
                first.clone(),
                distinct.clone(),
                second.clone(),
                first.clone(),
            ],
        )?;
        let tracks = catalog_playlist_tracks(&catalog, playlist)?;
        let ids = [tracks[0].id, tracks[2].id, tracks[1].id];
        Ok(Library {
            dir,
            catalog,
            first,
            second,
            distinct,
            playlist,
            ids,
        })
    }

    #[test]
    fn duplicate_review_uses_file_content_and_counts_unavailable_media() -> Result<()> {
        let library = library()?;
        let missing = library.dir.path().join("Missing.wav");
        fs::copy(&library.first, &missing)?;
        add_local_audio(
            &library.catalog,
            library.playlist,
            std::slice::from_ref(&missing),
        )?;
        fs::remove_file(missing)?;
        let review = catalog_duplicate_tracks(&library.catalog)?;
        assert_eq!(review.unavailable, 1);
        assert_eq!(review.groups.len(), 1);
        assert_eq!(
            review.groups[0]
                .tracks()
                .iter()
                .map(|track| track.id)
                .collect::<Vec<_>>(),
            library.ids[..2]
        );
        Ok(())
    }

    #[test]
    fn duplicate_merge_preserves_playlist_positions_and_transfers_preparation() -> Result<()> {
        let library = library()?;
        let [first, canonical, distinct] = library.ids;
        let marks = [
            PositionMark::hot_cue(0, 10),
            PositionMark {
                name: "Loop".into(),
                kind: MarkKind::Loop,
                slot: None,
                start_us: 20,
                end_us: Some(30),
                color: None,
            },
        ];
        let grid = [GridAnchor {
            start_us: 0,
            bpm: 120.0,
            meter: "4/4".into(),
            beat: 1,
        }];
        save_track_preparation(
            &library.catalog,
            first,
            PreparationEdit::Marks {
                before: &[],
                after: &marks,
            },
        )?;
        save_track_preparation(
            &library.catalog,
            first,
            PreparationEdit::Grid {
                before: &[],
                after: &grid,
            },
        )?;
        let cue = PositionMark::hot_cue(1, 40);
        save_track_preparation(
            &library.catalog,
            canonical,
            PreparationEdit::Marks {
                before: &[],
                after: std::slice::from_ref(&cue),
            },
        )?;
        let key = MusicalKey::from_code(5).ok_or("invalid test key")?;
        save_detected_key(&library.catalog, first, &library.first.canonicalize()?, key)?;
        edit_catalog_metadata(
            &library.catalog,
            &[first],
            &TrackMetadataEdit {
                artist: Some("Local edit".into()),
                rating: Some(4),
                ..Default::default()
            },
        )?;
        let review = catalog_duplicate_tracks(&library.catalog)?;
        let report = merge_catalog_duplicates(&library.catalog, &review.groups[0], canonical)?;
        assert_eq!(
            (report.canonical_id, report.merged, report.playlist_entries),
            (canonical, 1, 2)
        );
        let playlist = catalog_playlist_tracks(&library.catalog, library.playlist)?;
        assert_eq!(
            playlist.iter().map(|track| track.id).collect::<Vec<_>>(),
            [canonical, distinct, canonical, canonical]
        );
        assert_eq!(catalog_tracks(&library.catalog)?.len(), 2);
        assert_eq!(playlist[0].artist.as_deref(), Some("Local edit"));
        assert_eq!(playlist[0].rating, Some(4));
        assert_eq!(playlist[0].key_code, Some(key.code()));
        let prep = catalog_track_preparation(&library.catalog, canonical)?;
        assert_eq!(prep.marks, [vec![cue], marks.to_vec()].concat());
        assert_eq!(prep.grid, grid);
        assert_eq!(fs::read(&library.first)?, fs::read(&library.second)?);
        add_local_audio(&library.catalog, library.playlist, &[library.first])?;
        assert_eq!(
            catalog_playlist_tracks(&library.catalog, library.playlist)?
                .last()
                .map(|track| track.id),
            Some(canonical)
        );
        Ok(())
    }

    #[test]
    fn duplicate_merge_refuses_conflicting_hot_cues_without_writes() -> Result<()> {
        let library = library()?;
        let [first, second, _] = library.ids;
        for (id, position) in [(first, 1), (second, 2)] {
            save_track_preparation(
                &library.catalog,
                id,
                PreparationEdit::AddHotCue {
                    slot: 0,
                    position_us: position,
                },
            )?;
        }
        let review = catalog_duplicate_tracks(&library.catalog)?;
        assert!(
            review.groups[0]
                .conflict
                .as_deref()
                .is_some_and(|conflict| conflict.contains("Hot cue 1"))
        );
        assert!(merge_catalog_duplicates(&library.catalog, &review.groups[0], first).is_err());
        assert_eq!(catalog_tracks(&library.catalog)?.len(), 3);
        Ok(())
    }

    #[test]
    fn duplicate_merge_refuses_media_and_preparation_changes_since_review() -> Result<()> {
        let library = library()?;
        let [first, second, _] = library.ids;
        let review = catalog_duplicate_tracks(&library.catalog)?;
        fs::copy(&library.distinct, &library.second)?;
        assert!(
            merge_catalog_duplicates(&library.catalog, &review.groups[0], first)
                .unwrap_err()
                .to_string()
                .contains("changed")
        );
        fs::copy(&library.first, &library.second)?;
        save_track_preparation(
            &library.catalog,
            second,
            PreparationEdit::AddHotCue {
                slot: 0,
                position_us: 20,
            },
        )?;
        assert!(
            merge_catalog_duplicates(&library.catalog, &review.groups[0], first)
                .unwrap_err()
                .to_string()
                .contains("changed")
        );
        assert_eq!(catalog_tracks(&library.catalog)?.len(), 3);
        Ok(())
    }

    #[test]
    fn duplicate_merge_survives_refresh_of_the_retired_source_identity() -> Result<()> {
        let library = library()?;
        let xml = library.dir.path().join("collection.xml");
        let location = url::Url::from_file_path(&library.first)
            .map_err(|_| "fixture audio path is invalid")?;
        let write_xml = |genre| {
            fs::write(
                &xml,
                format!(
                    r#"<DJ_PLAYLISTS><COLLECTION Entries="1"><TRACK TrackID="7" Name="XML title" Genre="{genre}" Location="{location}"/></COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT"><NODE Type="1" Name="Set" KeyType="0" Entries="2"><TRACK Key="7"/><TRACK Key="7"/></NODE></NODE></PLAYLISTS></DJ_PLAYLISTS>"#
                ),
            )
        };
        write_xml("Original")?;
        let collection = import_rekordbox_collection(&xml, &library.catalog)?.collection_id;
        let review = catalog_duplicate_tracks(&library.catalog)?;
        merge_catalog_duplicates(&library.catalog, &review.groups[0], library.ids[1])?;
        write_xml("Updated")?;
        import_rekordbox_collection(&xml, &library.catalog)?;
        let tracks = catalog_playlist_tracks(&library.catalog, collection)?;
        assert_eq!(tracks[0].id, library.ids[1]);
        assert_eq!(tracks[0].genre.as_deref(), Some("Updated"));
        assert!(
            catalog_duplicate_tracks(&library.catalog)?
                .groups
                .is_empty()
        );
        fs::copy(&library.distinct, &library.first)?;
        assert!(
            import_rekordbox_collection(&xml, &library.catalog)
                .unwrap_err()
                .to_string()
                .contains("merged track")
        );
        assert_eq!(
            catalog_playlist_tracks(&library.catalog, collection)?[0].id,
            library.ids[1]
        );
        Ok(())
    }

    #[test]
    fn relink_kept_track_only_accepts_the_reviewed_audio() -> Result<()> {
        let library = library()?;
        let xml = library.dir.path().join("collection.xml");
        let location =
            url::Url::from_file_path(&library.first).map_err(|_| "invalid audio path")?;
        fs::write(
            &xml,
            format!(
                r#"<DJ_PLAYLISTS><COLLECTION Entries="1"><TRACK TrackID="7" Name="XML title" Location="{location}"/></COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT"/></PLAYLISTS></DJ_PLAYLISTS>"#
            ),
        )?;
        let imported = import_rekordbox_collection(&xml, &library.catalog)?.collection_id;
        let keep = catalog_playlist_tracks(&library.catalog, imported)?[0].id;
        let review = catalog_duplicate_tracks(&library.catalog)?;
        merge_catalog_duplicates(&library.catalog, &review.groups[0], keep)?;
        fs::remove_file(&library.first)?;
        let relink_folder = library.dir.path().join("relink");
        fs::create_dir(&relink_folder)?;
        let relink_file = relink_folder.join("First.wav");
        fs::copy(&library.distinct, &relink_file)?;
        assert!(crate::relink_missing_media(&library.catalog, imported, &relink_folder).is_err());
        assert_eq!(
            crate::catalog_missing_media(&library.catalog, imported)?.len(),
            1
        );
        fs::copy(&library.second, relink_file)?;
        assert_eq!(
            crate::relink_missing_media(&library.catalog, imported, &relink_folder)?.relinked,
            1
        );
        Ok(())
    }

    #[test]
    fn repeated_merges_resolve_older_track_ids_to_the_kept_track() -> Result<()> {
        let library = library()?;
        let [original, first_keep, _] = library.ids;
        let review = catalog_duplicate_tracks(&library.catalog)?;
        merge_catalog_duplicates(&library.catalog, &review.groups[0], first_keep)?;
        let newer = library.dir.path().join("Newest.wav");
        fs::copy(&library.first, &newer)?;
        add_local_audio(&library.catalog, library.playlist, &[newer])?;
        let review = catalog_duplicate_tracks(&library.catalog)?;
        let keep = review.groups[0]
            .tracks()
            .last()
            .ok_or("missing duplicate")?
            .id;
        merge_catalog_duplicates(&library.catalog, &review.groups[0], keep)?;
        crate::append_catalog_tracks(&library.catalog, library.playlist, &[original, first_keep])?;
        let tracks = catalog_playlist_tracks(&library.catalog, library.playlist)?;
        assert_eq!(
            tracks
                .iter()
                .rev()
                .take(2)
                .map(|track| track.id)
                .collect::<Vec<_>>(),
            [keep, keep]
        );
        Ok(())
    }

    #[test]
    fn merge_keeps_explicit_preparation_equal_to_the_canonical_source_value() -> Result<()> {
        let library = library()?;
        let xml = library.dir.path().join("collection.xml");
        let location =
            url::Url::from_file_path(&library.first).map_err(|_| "invalid audio path")?;
        let write_xml = |marks| {
            fs::write(
                &xml,
                format!(
                    r#"<DJ_PLAYLISTS><COLLECTION Entries="1"><TRACK TrackID="7" Name="XML title" Location="{location}">{marks}</TRACK></COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT"/></PLAYLISTS></DJ_PLAYLISTS>"#
                ),
            )
        };
        write_xml(r#"<POSITION_MARK Name="" Type="0" Start="1.0" Num="0"/>"#)?;
        let collection = import_rekordbox_collection(&xml, &library.catalog)?.collection_id;
        let keep = catalog_playlist_tracks(&library.catalog, collection)?[0].id;
        save_track_preparation(
            &library.catalog,
            library.ids[1],
            PreparationEdit::AddHotCue {
                slot: 0,
                position_us: 1_000_000,
            },
        )?;
        let review = catalog_duplicate_tracks(&library.catalog)?;
        merge_catalog_duplicates(&library.catalog, &review.groups[0], keep)?;
        write_xml("")?;
        import_rekordbox_collection(&xml, &library.catalog)?;
        assert_eq!(
            catalog_track_preparation(&library.catalog, keep)?.marks,
            [PositionMark::hot_cue(0, 1_000_000)]
        );
        Ok(())
    }
}
