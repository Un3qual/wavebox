use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet, hash_map::Entry},
    fs::{self, File},
    io,
    ops::Range,
    path::{Path, PathBuf},
};

use diesel::{Connection, SqliteConnection, prelude::*};
use rbox::{
    DeviceLibrary, OneLibrary, Track,
    core::enums::{HistoryType, PlaylistType},
    db::{ConnectionOptions, OpenMode},
    onelib::{
        models::{Cue, HistoryContent, PlaylistContent},
        schema::{cue, playlist_content},
    },
};

use crate::{
    catalog::{
        GridAnchor, ImportedTrack,
        metadata::ensure_source_metadata,
        sqlite::{refresh_track, write_catalog},
    },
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
    PlayerEdits, PositionMark, Result, apply_reviewed_marks, catalog_outside_usb, check_catalog,
    find_usb_library_file, import_playlist_id, import_source, invalid, open_read_only,
    read_device_marks, read_fingerprint, replace_playlist_entries, review_marks, rooted_file,
    track_title,
};

mod reconciliation;
pub use reconciliation::{preview_reconciled_usb_adoption, preview_usb_reconciliation};

/// How an existing USB playlist compares with the other device library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbPlaylistComparison {
    SingleFormat,
    Same,
    OnlyHere,
    Different,
    DuplicatePath,
    Unverifiable,
}

/// A playlist in one of the databases on the selected USB.
#[derive(Clone, Debug)]
pub struct UsbPlaylistChoice {
    pub format: UsbLibraryFormat,
    pub path: Vec<String>,
    pub id: i64,
    pub comparison: UsbPlaylistComparison,
    source: usize,
}

#[derive(Clone, Debug)]
pub(super) struct DatabaseSnapshot {
    pub(super) layout: &'static str,
    pub(super) path: PathBuf,
    fingerprint: [u8; 32],
    pub(super) generation: Option<String>,
}

/// Read-only playlist choices from an inspected USB root.
#[derive(Debug)]
pub struct UsbPlaylists {
    pub root: PathBuf,
    databases: Vec<DatabaseSnapshot>,
    choices: Vec<UsbPlaylistChoice>,
    contents: Vec<PlaylistContents>,
    titles: HashMap<PathBuf, String>,
}

impl UsbPlaylists {
    pub fn playlists(&self) -> &[UsbPlaylistChoice] {
        &self.choices
    }

    pub fn has_both_formats(&self) -> bool {
        self.databases.len() == 2
    }

    pub(crate) fn audio_paths(&self, choice: &UsbPlaylistChoice) -> &[Option<PathBuf>] {
        self.contents[choice.source]
            .get(&choice.id)
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn audio_title(&self, path: &Path) -> Option<&str> {
        self.titles.get(path).map(String::as_str)
    }

    pub(crate) fn fingerprints(&self) -> impl Iterator<Item = (&Path, &[u8; 32])> {
        self.databases
            .iter()
            .map(|database| (database.path.as_path(), &database.fingerprint))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbPlaylistLink {
    Matched,
    NoCatalogMatch,
    AmbiguousCatalogMatch,
    MissingAudio,
    MissingDeviceTrack,
    ConflictingUsbAudio,
    UnsupportedAudio,
}

#[derive(Clone, Debug)]
pub struct UsbPlaylistEntry {
    pub title: String,
    pub path: Option<PathBuf>,
    pub link: UsbPlaylistLink,
    catalog_id: Option<i64>,
    copy: Option<[u8; 32]>,
}

#[derive(Debug)]
struct UsbAudioCopy {
    device_path: PathBuf,
    metadata: Track,
    marks: Vec<PositionMark>,
    grid: Vec<GridAnchor>,
    bytes: u64,
}

#[derive(Debug)]
struct ReviewedPlaylist {
    source: PathBuf,
    path: Vec<String>,
    rows: Range<usize>,
}

#[derive(Debug)]
pub struct UsbPlaylistReview {
    pub format: UsbLibraryFormat,
    pub path: Vec<String>,
    pub is_folder: bool,
    entries: Vec<UsbPlaylistEntry>,
    pub cues: Vec<DeviceCueReview>,
    pub analysis_issues: usize,
    pub duplicate_playlists: usize,
    root: PathBuf,
    catalog: PathBuf,
    playlists: Vec<ReviewedPlaylist>,
    layout: &'static str,
    copies: BTreeMap<[u8; 32], UsbAudioCopy>,
    matched: HashMap<i64, (CatalogMedia, [u8; 32])>,
    reconciliation_sources: Vec<DatabaseSnapshot>,
}

impl UsbPlaylistReview {
    pub fn entries(&self) -> &[UsbPlaylistEntry] {
        &self.entries
    }

    pub fn playlist_count(&self) -> usize {
        self.playlists.len()
    }

    pub fn is_reconciliation(&self) -> bool {
        !self.reconciliation_sources.is_empty()
    }

    fn verify_reconciliation_sources(&self) -> Result<()> {
        for source in &self.reconciliation_sources {
            if source.path.ends_with("exportLibrary.db") {
                ModernDatabase::check_sidecars(&source.path)?;
            }
            source.verify(&self.root)?;
        }
        Ok(())
    }

    pub fn playlists(&self) -> impl Iterator<Item = (&[String], &[UsbPlaylistEntry])> {
        self.playlists.iter().map(|playlist| {
            (
                playlist.path.as_slice(),
                &self.entries[playlist.rows.clone()],
            )
        })
    }

    /// Every occurrence must have a single verified catalog track.
    pub fn can_import(&self) -> bool {
        self.entries.iter().all(|entry| entry.catalog_id.is_some())
    }

    /// All remaining occurrences have readable audio available to copy from the USB.
    pub fn can_import_with_audio(&self) -> bool {
        self.entries
            .iter()
            .all(|entry| entry.catalog_id.is_some() || entry.copy.is_some())
    }

    /// Number of unique audio files and bytes needed for this playlist.
    pub fn audio_to_copy(&self) -> (usize, u64) {
        (
            self.copies.len(),
            self.copies
                .values()
                .map(|copy| copy.bytes)
                .fold(0, u64::saturating_add),
        )
    }

    /// Cues and loops that will be added to newly copied tracks.
    pub fn new_audio_marks(&self) -> impl Iterator<Item = (&str, &[PositionMark])> {
        self.copies
            .values()
            .filter(|copy| !copy.marks.is_empty())
            .map(|copy| {
                (
                    copy.metadata.title.as_deref().unwrap_or("USB track"),
                    copy.marks.as_slice(),
                )
            })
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
    pub(super) fn read(root: &Path, layout: &'static str, path: PathBuf) -> Result<Self> {
        Ok(Self {
            layout,
            fingerprint: read_fingerprint(&path)?,
            generation: history_generation(root, layout)?,
            path,
        })
    }

    pub(super) fn verify(&self, root: &Path) -> Result<()> {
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
    let mut sources = Vec::new();
    for format in [
        UsbLibraryFormat::DeviceLibrary,
        UsbLibraryFormat::OneLibrary,
    ] {
        let filename = super::database_path(format);
        if let Some((layout, path)) = find_usb_library_file(&root, filename)? {
            sources.push((format, DatabaseSnapshot::read(&root, layout, path)?));
        }
    }
    if sources.is_empty() {
        return Err(invalid("No Device Library or OneLibrary found at this USB root").into());
    }

    let dual_format = sources.len() == 2;
    let mut databases = Vec::new();
    let mut choices = Vec::new();
    let mut contents = Vec::new();
    let mut titles = HashMap::new();
    for (format, snapshot) in sources {
        let (nodes, tracks, entries) = match format {
            UsbLibraryFormat::DeviceLibrary => {
                let mut database = DeviceLibrary::from_paths(&snapshot.path, None)?;
                let nodes = database
                    .get_playlists()?
                    .into_iter()
                    .map(|node| {
                        (
                            node.id,
                            Playlist {
                                parent: node.parent_id,
                                name: node.name,
                                folder: node.attribute == PlaylistType::Folder,
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                let (tracks, entries) = if dual_format {
                    let tracks = database.get_tracks()?;
                    let mut entries = database.get_playlist_associations()?;
                    entries.sort_by_key(|entry| (entry.playlist_id, entry.seq));
                    let entries = entries
                        .into_iter()
                        .map(|entry| (entry.playlist_id, entry.content_id))
                        .collect();
                    (tracks, entries)
                } else {
                    (Vec::new(), Vec::new())
                };
                (nodes, tracks, entries)
            }
            UsbLibraryFormat::OneLibrary => {
                let mut database = ModernDatabase::open(&snapshot)?;
                let nodes = database
                    .library
                    .get_playlists()?
                    .into_iter()
                    .map(|node| {
                        (
                            node.id,
                            Playlist {
                                parent: node.parent_id,
                                name: node.name,
                                folder: node.attribute == PlaylistType::Folder,
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                let (tracks, entries) = if dual_format {
                    let tracks = database.library.get_tracks()?;
                    let entries = playlist_content::table
                        .select((playlist_content::playlist_id, playlist_content::content_id))
                        .order((
                            playlist_content::playlist_id,
                            playlist_content::seq,
                            playlist_content::content_id,
                        ))
                        .load::<(i64, i64)>(&mut database.connection)?;
                    (tracks, entries)
                } else {
                    (Vec::new(), Vec::new())
                };
                ModernDatabase::check_sidecars(&snapshot.path)?;
                (nodes, tracks, entries)
            }
        };
        let paths = playlist_paths(nodes)?;
        if dual_format {
            contents.push(playlist_contents(
                &root,
                snapshot.layout,
                tracks,
                entries,
                &mut titles,
            ));
        }
        snapshot.verify(&root)?;
        let source = databases.len();
        databases.push(snapshot);
        choices.extend(paths.into_iter().map(|(id, path)| UsbPlaylistChoice {
            format,
            path,
            id,
            comparison: UsbPlaylistComparison::SingleFormat,
            source,
        }));
    }
    if dual_format {
        compare_playlists(&mut choices, &contents);
    }
    Ok(UsbPlaylists {
        root,
        databases,
        choices,
        contents,
        titles,
    })
}

type PlaylistContents = HashMap<i64, Vec<Option<PathBuf>>>;

fn playlist_contents(
    root: &Path,
    layout: &str,
    tracks: Vec<Track>,
    entries: Vec<(i64, i64)>,
    titles: &mut HashMap<PathBuf, String>,
) -> PlaylistContents {
    let tracks: HashMap<_, _> = tracks
        .into_iter()
        .filter_map(|track| {
            let id = track.id.as_deref()?.parse::<i64>().ok()?;
            let audio = rooted_file(root, &track.path, layout, true).ok();
            if let (Some(path), Some(title)) = (&audio, track.title) {
                titles.entry(path.clone()).or_insert(title);
            }
            Some((id, audio))
        })
        .collect();
    let mut contents = PlaylistContents::new();
    for (playlist, track) in entries {
        contents
            .entry(playlist)
            .or_default()
            .push(tracks.get(&track).cloned().flatten());
    }
    contents
}

fn compare_playlists(choices: &mut [UsbPlaylistChoice], contents: &[PlaylistContents]) {
    let mut paths: BTreeMap<_, [Vec<usize>; 2]> = BTreeMap::new();
    for (index, playlist) in choices.iter().enumerate() {
        paths.entry(playlist.path.clone()).or_default()[playlist.source].push(index);
    }
    for [legacy, modern] in paths.into_values() {
        let status = match (legacy.as_slice(), modern.as_slice()) {
            ([left], [right]) => {
                let left = contents[0]
                    .get(&choices[*left].id)
                    .map_or(&[][..], Vec::as_slice);
                let right = contents[1]
                    .get(&choices[*right].id)
                    .map_or(&[][..], Vec::as_slice);
                if left.iter().chain(right).any(Option::is_none) {
                    UsbPlaylistComparison::Unverifiable
                } else if left == right {
                    UsbPlaylistComparison::Same
                } else {
                    UsbPlaylistComparison::Different
                }
            }
            ([_], []) | ([], [_]) => UsbPlaylistComparison::OnlyHere,
            _ => UsbPlaylistComparison::DuplicatePath,
        };
        for index in legacy.into_iter().chain(modern) {
            choices[index].comparison = status;
        }
    }
}

/// Compare the selected playlist's exact audio and cue/loop edits without changing the USB or catalog.
pub fn preview_usb_playlist(
    browse: &UsbPlaylists,
    choice: usize,
    catalog: &Path,
) -> Result<UsbPlaylistReview> {
    let choice = browse.choices.get(choice).ok_or("Choose a USB playlist")?;
    preview_usb_playlists(browse, std::slice::from_ref(&choice), &choice.path, catalog)
}

/// Review all playlists under one USB folder together in the selected format.
pub fn preview_usb_folder(
    browse: &UsbPlaylists,
    format: UsbLibraryFormat,
    folder: &[String],
    catalog: &Path,
) -> Result<UsbPlaylistReview> {
    if folder.is_empty() {
        return Err(invalid("Choose a USB playlist folder").into());
    }
    let choices: Vec<_> = browse
        .choices
        .iter()
        .filter(|choice| {
            choice.format == format
                && choice.path.len() > folder.len()
                && choice.path.starts_with(folder)
        })
        .collect();
    preview_usb_playlists(browse, &choices, folder, catalog)
}

fn preview_usb_playlists(
    browse: &UsbPlaylists,
    choices: &[&UsbPlaylistChoice],
    path: &[String],
    catalog: &Path,
) -> Result<UsbPlaylistReview> {
    let first = choices.first().ok_or("No playlists in this USB folder")?;
    let snapshot = &browse.databases[first.source];
    snapshot.verify(&browse.root)?;
    let catalog = catalog_outside_usb(&browse.root, catalog)?;
    let (playlists, tracks, modern_cues) = match first.format {
        UsbLibraryFormat::DeviceLibrary => {
            let mut database = DeviceLibrary::from_paths(&snapshot.path, None)?;
            let mut playlists = Vec::with_capacity(choices.len());
            for choice in choices {
                let entries = database
                    .get_playlist_entries(choice.id)?
                    .into_iter()
                    .map(|entry| entry.content_id)
                    .collect();
                playlists.push(entries);
            }
            let tracks = database.get_tracks_by_ids(&unique_ids(&playlists))?;
            (playlists, tracks, Vec::new())
        }
        UsbLibraryFormat::OneLibrary => {
            let mut database = ModernDatabase::open(snapshot)?;
            let mut playlists = Vec::with_capacity(choices.len());
            for choice in choices {
                let entries = PlaylistContent::by_playlist_id(&mut database.connection, choice.id)?
                    .into_iter()
                    .map(|entry| entry.content_id)
                    .collect();
                playlists.push(entries);
            }
            let ids = unique_ids(&playlists);
            let tracks = database.library.get_tracks_by_ids(&ids)?;
            let mut cues = Vec::new();
            for ids in ids.chunks(500) {
                cues.extend(
                    Cue::query()
                        .filter(cue::content_id.eq_any(ids))
                        .load::<Cue>(&mut database.connection)?,
                );
            }
            ModernDatabase::check_sidecars(&snapshot.path)?;
            (playlists, tracks, cues)
        }
    };
    snapshot.verify(&browse.root)?;
    let mut seen_paths = HashMap::<&[String], &[i64]>::new();
    let mut distinct = Vec::with_capacity(playlists.len());
    for (choice, entries) in choices.iter().zip(&playlists) {
        match seen_paths.entry(&choice.path) {
            Entry::Vacant(slot) => {
                slot.insert(entries);
                distinct.push((choice, entries));
            }
            Entry::Occupied(slot) if *slot.get() == entries => {}
            Entry::Occupied(_) => {
                return Err(invalid(format!(
                    "The USB has different playlists at {}. Open them individually and choose a version to import.",
                    choice.path.join(" / "),
                ))
                .into());
            }
        }
    }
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
        format: first.format,
        path: path.to_vec(),
        is_folder: path != first.path,
        entries: Vec::with_capacity(distinct.iter().map(|(_, entries)| entries.len()).sum()),
        cues: Vec::new(),
        analysis_issues: 0,
        duplicate_playlists: choices.len() - distinct.len(),
        root: browse.root.clone(),
        catalog,
        playlists: Vec::with_capacity(distinct.len()),
        layout: snapshot.layout,
        copies: BTreeMap::new(),
        matched: HashMap::new(),
        reconciliation_sources: Vec::new(),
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
        let mut copy = None;
        let (catalog_id, link) = match audio.as_ref().map(|audio| matcher.find(audio.clone())) {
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
            Ok(MediaMatch::Unlinked)
                if !crate::catalog::native::can_decode_audio(&display_path) =>
            {
                (None, UsbPlaylistLink::UnsupportedAudio)
            }
            Ok(MediaMatch::Unlinked) => {
                let (marks, analysis_issue) = track_marks(
                    &browse.root,
                    snapshot.layout,
                    &track,
                    modern_cues.remove(&device_id).unwrap_or_default(),
                );
                review.analysis_issues += usize::from(analysis_issue);
                if let (Ok(digest), Ok(metadata)) =
                    (read_fingerprint(&display_path), display_path.metadata())
                {
                    let grid =
                        fixed_usb_grid(&browse.root, snapshot.layout, &track).unwrap_or_default();
                    use std::collections::btree_map::Entry;
                    match review.copies.entry(digest) {
                        Entry::Vacant(entry) => {
                            entry.insert(UsbAudioCopy {
                                device_path: track.path.clone(),
                                metadata: track,
                                marks,
                                grid,
                                bytes: metadata.len(),
                            });
                            copy = Some(digest);
                        }
                        Entry::Occupied(entry) if entry.get().matches(&track, &marks, &grid) => {
                            copy = Some(digest);
                        }
                        Entry::Occupied(_) => {
                            review.analysis_issues += 1;
                        }
                    }
                    let link = if copy.is_some() {
                        UsbPlaylistLink::NoCatalogMatch
                    } else {
                        UsbPlaylistLink::ConflictingUsbAudio
                    };
                    (None, link)
                } else {
                    (None, UsbPlaylistLink::MissingAudio)
                }
            }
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
                copy,
            },
        );
    }
    for (choice, entries) in distinct {
        let start = review.entries.len();
        review.entries.extend(entries.iter().map(|id| {
            track_entries
                .get(id)
                .cloned()
                .unwrap_or_else(|| UsbPlaylistEntry {
                    title: format!("Missing device track {id}"),
                    path: None,
                    link: UsbPlaylistLink::MissingDeviceTrack,
                    catalog_id: None,
                    copy: None,
                })
        }));
        review.playlists.push(ReviewedPlaylist {
            source: PathBuf::from(format!(
                "wavebox-usb-playlist:{source}:{}:{}",
                choice.format.label(),
                choice.id,
            )),
            path: choice.path.clone(),
            rows: start..review.entries.len(),
        });
    }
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

fn unique_ids(playlists: &[Vec<i64>]) -> Vec<i64> {
    let mut ids: Vec<_> = playlists.iter().flatten().copied().collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub(super) fn read_one_library_player_edits(snapshot: &DatabaseSnapshot) -> Result<PlayerEdits> {
    let mut database = ModernDatabase::open(snapshot)?;
    let mut histories = Vec::new();
    for history in database.library.get_histories()? {
        if history.attribute == HistoryType::Folder {
            continue;
        }
        histories.push((
            history.id,
            history.name,
            HistoryContent::by_history_id(&mut database.connection, history.id)?
                .into_iter()
                .map(|entry| entry.content_id)
                .collect(),
        ));
    }
    let marks = Cue::query().load::<Cue>(&mut database.connection)?;
    let tracks = database.library.get_tracks()?;
    ModernDatabase::check_sidecars(&snapshot.path)?;
    Ok(PlayerEdits {
        tracks,
        marks: group_modern_cues(marks),
        histories,
    })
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
                color: if slot.is_none() {
                    cue.color_table_index
                        .and_then(|index| u8::try_from(index).ok())
                        .and_then(crate::CueColor::from_memory_index)
                } else {
                    None
                },
            });
    }
    for marks in grouped.values_mut() {
        marks.sort_by_key(|mark| (mark.slot, mark.start_us, mark.end_us));
    }
    grouped
}

pub(super) fn track_marks(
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
            for mark in &mut modern {
                if let Some(other) = legacy.iter().find(|other| super::same_mark(mark, other)) {
                    mark.color = mark.color.or(other.color);
                }
            }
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

fn fixed_usb_grid(root: &Path, layout: &str, track: &Track) -> Option<Vec<GridAnchor>> {
    let path = rooted_file(root, track.analysis_data_path.as_deref()?, layout, false).ok()?;
    let anchor = crate::catalog::preparation::read_fixed_anlz_grid(&path).ok()??;
    Some(vec![anchor])
}

impl UsbAudioCopy {
    fn matches(&self, track: &Track, marks: &[PositionMark], grid: &[GridAnchor]) -> bool {
        let existing = &self.metadata;
        self.marks == marks
            && self.grid == grid
            && existing.title == track.title
            && existing.artist == track.artist
            && existing.album == track.album
            && existing.genre == track.genre
            && existing.commnt == track.commnt
            && existing.rating == track.rating
            && existing.bpm == track.bpm
            && existing.color.and_then(crate::TrackColor::from_device_id)
                == track.color.and_then(crate::TrackColor::from_device_id)
    }

    fn catalog_track(&self, path: &Path) -> Result<ImportedTrack> {
        let location =
            url::Url::from_file_path(path).map_err(|()| invalid("Invalid audio destination"))?;
        let track = &self.metadata;
        Ok(ImportedTrack {
            title: Some(track_title(track)),
            artist: track.artist.clone(),
            album: track.album.clone(),
            genre: track.genre.clone(),
            comment: track.commnt.clone(),
            rating: track.rating.filter(|rating| (1..=5).contains(rating)),
            color: track.color.and_then(crate::TrackColor::from_device_id),
            key: track.key.as_deref().and_then(crate::MusicalKey::parse_name),
            average_bpm: track.bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0),
            location: location.into(),
            local_path: Some(path.to_owned()),
            position_marks: self.marks.clone(),
            grid_anchors: self.grid.clone(),
        })
    }
}

struct StagedAudio {
    destination: PathBuf,
    pending: RefCell<Option<tempfile::NamedTempFile>>,
}

impl StagedAudio {
    fn copy_from(source: &Path, folder: &Path, key: &str, digest: &[u8; 32]) -> Result<Self> {
        let extension = source
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| {
                !ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .ok_or_else(|| invalid("USB audio is missing a usable file extension"))?
            .to_ascii_lowercase();
        let destination = folder.join(format!("{key}.{extension}"));
        let pending = if existing_verified_copy(&destination, digest)? {
            if read_fingerprint(source)? != *digest {
                return Err(invalid("USB audio changed. Review the playlist again.").into());
            }
            None
        } else {
            let mut pending = tempfile::Builder::new()
                .prefix(".wavebox-usb-")
                .suffix(&format!(".{extension}"))
                .tempfile_in(folder)?;
            io::copy(&mut File::open(source)?, pending.as_file_mut())?;
            pending.as_file().sync_all()?;
            if read_fingerprint(pending.path())? != *digest {
                return Err(invalid("USB audio changed. Review the playlist again.").into());
            }
            Some(pending)
        };
        Ok(Self {
            destination,
            pending: RefCell::new(pending),
        })
    }

    fn publish(&self, digest: &[u8; 32]) -> Result<()> {
        if let Some(pending) = self.pending.borrow_mut().take() {
            match pending.persist_noclobber(&self.destination) {
                Ok(_) => {
                    #[cfg(unix)]
                    File::open(
                        self.destination
                            .parent()
                            .ok_or("Missing audio destination folder")?,
                    )?
                    .sync_all()?;
                }
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.error.into()),
            }
        }
        if !existing_verified_copy(&self.destination, digest)? {
            return Err(invalid("The verified audio copy disappeared").into());
        }
        Ok(())
    }
}

fn existing_verified_copy(path: &Path, digest: &[u8; 32]) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && &read_fingerprint(path)? == digest => Ok(true),
        Ok(_) => Err(invalid(format!(
            "Choose another folder. {} already exists with different contents",
            path.display()
        ))
        .into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Apply a complete playlist and the reviewed preparation edits in one catalog transaction.
pub fn import_usb_playlist(
    review: &UsbPlaylistReview,
    replace_conflicting_hot_cues: bool,
) -> Result<DeviceImportReport> {
    import_reviewed_playlist(review, replace_conflicting_hot_cues, None)
}

/// Import a reviewed playlist, copying unmatched media into the selected folder.
pub fn import_usb_playlist_with_audio(
    review: &UsbPlaylistReview,
    replace_conflicting_hot_cues: bool,
    folder: &Path,
) -> Result<DeviceImportReport> {
    import_reviewed_playlist(review, replace_conflicting_hot_cues, Some(folder))
}

fn import_reviewed_playlist(
    review: &UsbPlaylistReview,
    replace_conflicting_hot_cues: bool,
    folder: Option<&Path>,
) -> Result<DeviceImportReport> {
    review.verify_reconciliation_sources()?;
    if !review.can_import() && (folder.is_none() || !review.can_import_with_audio()) {
        return Err(invalid("Resolve every USB track before importing the playlist").into());
    }
    if catalog_outside_usb(&review.root, &review.catalog)? != review.catalog {
        return Err(invalid("The catalog path changed. Review the USB playlist again.").into());
    }

    let mut staged = Vec::new();
    if let Some(folder) = folder
        && !review.copies.is_empty()
    {
        let folder = folder.canonicalize()?;
        if !folder.is_dir() || folder.starts_with(&review.root) {
            return Err(invalid("Choose an audio folder outside the source USB").into());
        }
        for (digest, copy) in &review.copies {
            let audio = rooted_file(&review.root, &copy.device_path, review.layout, true)?;
            let key = digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let audio = StagedAudio::copy_from(&audio, &folder, &key, digest)?;
            staged.push((digest, key, copy, audio));
        }
    }

    write_catalog(&review.catalog, |connection| {
        review.verify_reconciliation_sources()?;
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
        let mut report = DeviceImportReport {
            playlist_ids: Vec::with_capacity(review.playlists.len()),
            plays: review.entries.len(),
            ..DeviceImportReport::default()
        };
        let mut copied = HashMap::new();
        if !staged.is_empty() {
            ensure_source_metadata(connection)?;
            let source = import_source(connection, Path::new("wavebox-usb-audio"))?;
            let mut matcher = MediaMatcher::new(Some(connection))?;
            for (digest, key, copy, audio) in &staged {
                let id = match matcher.match_fingerprint(copy.bytes, **digest) {
                    MediaMatch::Exact(media, _)
                        if media.local_path.as_deref().map(Path::new)
                            == Some(audio.destination.as_path()) =>
                    {
                        media.id
                    }
                    MediaMatch::Unlinked => {
                        let track = copy.catalog_track(&audio.destination)?;
                        report.added_marks += track.position_marks.len();
                        refresh_track(connection, source, key, &track)?
                    }
                    _ => {
                        return Err(invalid(
                            "Catalog audio matches changed. Review the USB playlist again.",
                        )
                        .into());
                    }
                };
                copied.insert(**digest, id);
            }
            for (digest, _, _, audio) in &staged {
                audio.publish(digest)?;
            }
        }
        let tracks = review
            .entries
            .iter()
            .map(|entry| {
                entry
                    .catalog_id
                    .or_else(|| entry.copy.and_then(|hash| copied.get(&hash).copied()))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or("Missing reviewed audio")?;
        for reviewed in &review.playlists {
            let source = import_source(connection, &reviewed.source)?;
            let mut path = if review.is_reconciliation() {
                Vec::new()
            } else {
                vec!["USB Playlists".to_owned()]
            };
            path.extend(reviewed.path.iter().cloned());
            let id = import_playlist_id(connection, source, &path)?;
            replace_playlist_entries(
                connection,
                id,
                tracks[reviewed.rows.clone()].iter().copied(),
            )?;
            report.playlist_ids.push(id);
        }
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
