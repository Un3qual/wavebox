use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

use diesel::{Connection, SqliteConnection, prelude::*};
use rbox::{
    DeviceLibrary, OneLibrary, Track,
    core::enums::PlaylistType,
    db::{ConnectionOptions, OpenMode},
    onelib::{
        models::{Cue, PlaylistContent},
        schema::cue,
    },
};

use crate::{
    catalog::sqlite::write_catalog,
    export::{
        UsbLibraryFormat,
        managed::{
            adoption::{Playlist, playlist_paths},
            history_generation,
        },
    },
};

use super::{
    CatalogMedia, DeviceCueReview, DeviceImportReport, MarkKind, MediaMatch, MediaMatcher,
    PositionMark, Result, apply_reviewed_marks, catalog_outside_usb, check_catalog,
    find_usb_library_file, import_playlist_id, import_source, invalid, open_read_only,
    read_device_marks, read_fingerprint, replace_playlist_entries, review_marks, rooted_file,
    track_title,
};

/// A playlist in one of the databases on the selected USB.
#[derive(Debug)]
pub struct UsbPlaylistChoice {
    pub format: UsbLibraryFormat,
    pub path: Vec<String>,
    pub id: i64,
    source: usize,
}

#[derive(Debug)]
struct DatabaseSnapshot {
    layout: &'static str,
    path: PathBuf,
    fingerprint: [u8; 32],
    generation: Option<String>,
}

/// Read-only playlist choices from an inspected USB root.
#[derive(Debug)]
pub struct UsbPlaylists {
    pub root: PathBuf,
    databases: Vec<DatabaseSnapshot>,
    choices: Vec<UsbPlaylistChoice>,
}

impl UsbPlaylists {
    pub fn playlists(&self) -> &[UsbPlaylistChoice] {
        &self.choices
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbPlaylistLink {
    Matched,
    NoCatalogMatch,
    AmbiguousCatalogMatch,
    MissingAudio,
    MissingDeviceTrack,
}

#[derive(Clone, Debug)]
pub struct UsbPlaylistEntry {
    pub title: String,
    pub path: Option<PathBuf>,
    pub link: UsbPlaylistLink,
    catalog_id: Option<i64>,
}

#[derive(Debug)]
pub struct UsbPlaylistReview {
    pub format: UsbLibraryFormat,
    pub path: Vec<String>,
    entries: Vec<UsbPlaylistEntry>,
    pub cues: Vec<DeviceCueReview>,
    pub analysis_issues: usize,
    root: PathBuf,
    catalog: PathBuf,
    source: PathBuf,
    matched: HashMap<i64, (CatalogMedia, [u8; 32])>,
}

impl UsbPlaylistReview {
    pub fn entries(&self) -> &[UsbPlaylistEntry] {
        &self.entries
    }

    /// Every occurrence must have a single verified catalog track.
    pub fn can_import(&self) -> bool {
        self.entries.iter().all(|entry| entry.catalog_id.is_some())
    }
}

struct ModernDatabase {
    library: OneLibrary,
    connection: SqliteConnection,
    _scratch: tempfile::TempDir,
}

impl ModernDatabase {
    fn open(source: &DatabaseSnapshot) -> Result<Self> {
        Self::check_sidecars(&source.path)?;
        // Opening a local copy prevents SQLCipher from writing metadata to the USB.
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("exportLibrary.db");
        fs::copy(&source.path, &path)?;
        Self::check_sidecars(&source.path)?;
        if read_fingerprint(&path)? != source.fingerprint {
            return Err(invalid("OneLibrary changed while copying. Browse the USB again.").into());
        }
        let options = ConnectionOptions {
            open_mode: OpenMode::ReadOnly,
            ..ConnectionOptions::default()
        };
        let connection = rbox::onelib::establish_connection(&path, &options)?;
        let library = OneLibrary::from_path_with_open_options(&path, &options)?;
        Ok(Self {
            connection,
            library,
            _scratch: scratch,
        })
    }

    fn check_sidecars(path: &Path) -> Result<()> {
        for suffix in ["-journal", "-wal", "-shm"] {
            let sibling = path.with_file_name(format!("exportLibrary.db{suffix}"));
            match sibling.symlink_metadata() {
                Ok(_) => {
                    return Err(invalid(
                        "Safely eject the USB from Rekordbox before reading OneLibrary",
                    )
                    .into());
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

impl DatabaseSnapshot {
    fn verify(&self, root: &Path) -> Result<()> {
        if read_fingerprint(&self.path)? != self.fingerprint
            || history_generation(root, self.layout)? != self.generation
        {
            return Err(invalid("The USB library changed. Browse the USB again.").into());
        }
        Ok(())
    }
}

/// List playlists on a Device Library, a OneLibrary, or a USB containing both.
pub fn browse_usb_playlists(root: &Path) -> Result<UsbPlaylists> {
    let root = root.canonicalize()?;
    let mut databases = Vec::new();
    let mut choices = Vec::new();
    for (format, filename) in [
        (UsbLibraryFormat::DeviceLibrary, "rekordbox/export.pdb"),
        (UsbLibraryFormat::OneLibrary, "rekordbox/exportLibrary.db"),
    ] {
        let Some((layout, path)) = find_usb_library_file(&root, filename)? else {
            continue;
        };
        let snapshot = DatabaseSnapshot {
            layout,
            fingerprint: read_fingerprint(&path)?,
            generation: history_generation(&root, layout)?,
            path,
        };
        let paths = match format {
            UsbLibraryFormat::DeviceLibrary => {
                let mut library = DeviceLibrary::from_paths(&snapshot.path, None)?;
                playlist_paths(library.get_playlists()?.into_iter().map(|node| {
                    (
                        node.id,
                        Playlist {
                            parent: node.parent_id,
                            name: node.name,
                            folder: node.attribute == PlaylistType::Folder,
                        },
                    )
                }))?
            }
            UsbLibraryFormat::OneLibrary => {
                let database = ModernDatabase::open(&snapshot)?;
                playlist_paths(database.library.get_playlists()?.into_iter().map(|node| {
                    (
                        node.id,
                        Playlist {
                            parent: node.parent_id,
                            name: node.name,
                            folder: node.attribute == PlaylistType::Folder,
                        },
                    )
                }))?
            }
        };
        snapshot.verify(&root)?;
        let source = databases.len();
        databases.push(snapshot);
        choices.extend(paths.into_iter().map(|(id, path)| UsbPlaylistChoice {
            format,
            path,
            id,
            source,
        }));
    }
    if databases.is_empty() {
        return Err(invalid("No Device Library or OneLibrary found at this USB root").into());
    }
    Ok(UsbPlaylists {
        root,
        databases,
        choices,
    })
}

/// Compare the selected playlist's exact audio and cue/loop edits without changing the USB or catalog.
pub fn preview_usb_playlist(
    browse: &UsbPlaylists,
    choice: usize,
    catalog: &Path,
) -> Result<UsbPlaylistReview> {
    let choice = browse.choices.get(choice).ok_or("Choose a USB playlist")?;
    let snapshot = &browse.databases[choice.source];
    snapshot.verify(&browse.root)?;
    let catalog = catalog_outside_usb(&browse.root, catalog)?;
    let (entries, tracks, modern_cues) = match choice.format {
        UsbLibraryFormat::DeviceLibrary => {
            let mut database = DeviceLibrary::from_paths(&snapshot.path, None)?;
            let entries: Vec<_> = database
                .get_playlist_entries(choice.id)?
                .into_iter()
                .map(|entry| entry.content_id)
                .collect();
            let tracks = database.get_tracks_by_ids(&entries)?;
            (entries, tracks, Vec::new())
        }
        UsbLibraryFormat::OneLibrary => {
            let mut database = ModernDatabase::open(snapshot)?;
            let entries: Vec<_> =
                PlaylistContent::by_playlist_id(&mut database.connection, choice.id)?
                    .into_iter()
                    .map(|entry| entry.content_id)
                    .collect();
            let tracks = database.library.get_tracks_by_ids(&entries)?;
            let mut distinct_ids = entries.clone();
            distinct_ids.sort_unstable();
            distinct_ids.dedup();
            let mut cues = Vec::new();
            for ids in distinct_ids.chunks(500) {
                cues.extend(
                    Cue::query()
                        .filter(cue::content_id.eq_any(ids))
                        .load::<Cue>(&mut database.connection)?,
                );
            }
            ModernDatabase::check_sidecars(&snapshot.path)?;
            (entries, tracks, cues)
        }
    };
    snapshot.verify(&browse.root)?;
    let mut conn = if catalog.try_exists()? {
        Some(open_read_only(&catalog)?)
    } else {
        None
    };
    let source = snapshot.generation.as_ref().map_or_else(
        || format!("path:{}", browse.root.display()),
        |generation| format!("generation:{generation}"),
    );
    let mut review = UsbPlaylistReview {
        format: choice.format,
        path: choice.path.clone(),
        entries: Vec::with_capacity(entries.len()),
        cues: Vec::new(),
        analysis_issues: 0,
        root: browse.root.clone(),
        catalog,
        source: PathBuf::from(format!(
            "wavebox-usb-playlist:{source}:{}:{}",
            choice.format.label(),
            choice.id,
        )),
        matched: HashMap::new(),
    };
    let mut matcher = MediaMatcher::new(conn.as_mut())?;
    let mut track_entries = HashMap::new();
    let mut cues_by_track = BTreeMap::new();
    let mut inconsistent_cues = HashSet::new();
    let mut modern_cues = group_modern_cues(modern_cues);
    for track in tracks {
        let device_id = track
            .id
            .as_deref()
            .ok_or("Missing USB track ID")?
            .parse::<i64>()?;
        let title = track_title(&track);
        let audio = rooted_file(&browse.root, &track.path, snapshot.layout, true);
        let display_path = audio
            .as_ref()
            .cloned()
            .unwrap_or_else(|_| track.path.clone());
        let (catalog_id, link) = match audio.map(|audio| matcher.find(audio)) {
            Ok(MediaMatch::Exact(media, fingerprint)) => {
                let id = media.id;
                review.matched.insert(id, (media, fingerprint));
                let (marks, analysis_issue) = track_marks(
                    &browse.root,
                    snapshot.layout,
                    &track,
                    modern_cues.remove(&device_id).unwrap_or_default(),
                );
                review.analysis_issues += usize::from(analysis_issue);
                if !marks.is_empty() {
                    let previous = cues_by_track
                        .entry(id)
                        .or_insert_with(|| (title.clone(), marks.clone()));
                    if previous.1 != marks {
                        inconsistent_cues.insert(id);
                    }
                }
                (Some(id), UsbPlaylistLink::Matched)
            }
            Ok(MediaMatch::Unlinked) => (None, UsbPlaylistLink::NoCatalogMatch),
            Ok(MediaMatch::Ambiguous) => (None, UsbPlaylistLink::AmbiguousCatalogMatch),
            Ok(MediaMatch::Unreadable) | Err(_) => (None, UsbPlaylistLink::MissingAudio),
        };
        track_entries.insert(
            device_id,
            UsbPlaylistEntry {
                title,
                path: Some(display_path),
                link,
                catalog_id,
            },
        );
    }
    review.entries.extend(entries.into_iter().map(|id| {
        track_entries
            .get(&id)
            .cloned()
            .unwrap_or_else(|| UsbPlaylistEntry {
                title: format!("Missing device track {id}"),
                path: None,
                link: UsbPlaylistLink::MissingDeviceTrack,
                catalog_id: None,
            })
    }));
    if let Some(connection) = conn.as_mut() {
        connection.transaction::<_, Box<dyn std::error::Error + Send + Sync>, _>(|connection| {
            let version = check_catalog(connection)?;
            for (id, (title, marks)) in cues_by_track {
                if inconsistent_cues.contains(&id) {
                    review.analysis_issues += 1;
                    continue;
                }
                if let Some(cues) = review_marks(connection, version, id, title, marks)? {
                    review.cues.push(cues);
                }
            }
            Ok(())
        })?;
    }
    snapshot.verify(&browse.root)?;
    Ok(review)
}

fn group_modern_cues(cues: Vec<Cue>) -> HashMap<i64, Vec<PositionMark>> {
    let mut grouped = HashMap::<_, Vec<_>>::new();
    for cue in cues {
        let Some(start_us) = cue.in_usec.filter(|&start| start >= 0) else {
            continue;
        };
        let Some(slot) = cue.kind.and_then(|kind| match kind {
            0 => Some(None),
            1..=8 => Some(Some(i64::from(kind - 1))),
            _ => None,
        }) else {
            continue;
        };
        let end_us = cue.out_usec.filter(|&end| end > start_us);
        grouped
            .entry(cue.content_id)
            .or_default()
            .push(PositionMark {
                name: cue.cue_comment.unwrap_or_default(),
                kind: if end_us.is_some() {
                    MarkKind::Loop
                } else {
                    MarkKind::Cue
                },
                slot,
                start_us,
                end_us,
            });
    }
    for marks in grouped.values_mut() {
        marks.sort_by_key(|mark| (mark.slot, mark.start_us, mark.end_us));
    }
    grouped
}

fn track_marks(
    root: &Path,
    layout: &str,
    track: &Track,
    mut modern: Vec<PositionMark>,
) -> (Vec<PositionMark>, bool) {
    modern.retain(|mark| {
        track.length.is_none_or(|seconds| {
            mark.end_us.unwrap_or(mark.start_us) as f64 <= (seconds + 1.0) * 1_000_000.0
        })
    });
    let Some(path) = &track.analysis_data_path else {
        return (modern, false);
    };
    match read_device_marks(root, path, layout, track.length) {
        Ok(legacy) => {
            let modern_slots: HashSet<_> = modern.iter().map(|mark| mark.slot).collect();
            modern.extend(
                legacy
                    .into_iter()
                    .filter(|mark| !modern_slots.contains(&mark.slot)),
            );
            (modern, false)
        }
        Err(_) => (modern, true),
    }
}

/// Apply a complete playlist and the reviewed preparation edits in one catalog transaction.
pub fn import_usb_playlist(
    review: &UsbPlaylistReview,
    replace_conflicting_hot_cues: bool,
) -> Result<DeviceImportReport> {
    let tracks = review
        .entries
        .iter()
        .map(|entry| entry.catalog_id)
        .collect::<Option<Vec<_>>>()
        .ok_or("Link every USB track to one local catalog track before importing")?;
    if catalog_outside_usb(&review.root, &review.catalog)? != review.catalog {
        return Err(invalid("The catalog path changed. Review the USB playlist again.").into());
    }
    write_catalog(&review.catalog, |connection| {
        for (media, digest) in review.matched.values() {
            let path = media
                .local_path
                .as_deref()
                .map(Path::new)
                .ok_or("Missing local file")?;
            if !media.still_points_to_same_track(connection)?
                || read_fingerprint(path).ok().as_ref() != Some(digest)
            {
                return Err(
                    invalid("Catalog audio changed. Review the USB playlist again.").into(),
                );
            }
        }
        let version = check_catalog(connection)?;
        let source = import_source(connection, &review.source)?;
        let mut path = vec!["USB Playlists".to_owned()];
        path.extend(review.path.iter().cloned());
        let playlist = import_playlist_id(connection, source, &path)?;
        replace_playlist_entries(connection, playlist, tracks.iter().copied())?;
        let mut report = DeviceImportReport {
            playlist_ids: vec![playlist],
            plays: tracks.len(),
            ..DeviceImportReport::default()
        };
        for edits in &review.cues {
            apply_reviewed_marks(
                connection,
                version,
                edits,
                replace_conflicting_hot_cues,
                &mut report,
            )?;
        }
        Ok(report)
    })
}
