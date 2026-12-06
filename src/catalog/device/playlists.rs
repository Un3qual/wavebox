use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, btree_map, hash_map::Entry},
    fs::File,
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use diesel::{SqliteConnection, prelude::*};
use rbox::Track;

use super::reader::{
    LibraryReader, ONE_LIBRARY_DATABASE, PlaylistNode, check_one_library_sidecars, database_path,
    playlist_paths, with_library,
};
use crate::{
    catalog::{
        GridAnchor, ImportedTrack,
        sqlite::{refresh_track, write_catalog},
    },
    export::{UsbLibraryFormat, managed::history_generation},
};

use super::{
    CatalogMedia, CueReview, DeviceCueReview, DeviceImportReport, MediaMatch, MediaMatcher,
    PositionMark, Result, apply_reviewed_marks, catalog_outside_usb, find_usb_library_file,
    import_playlist_id, import_source, invalid, open_review_catalog, read_fingerprint,
    replace_playlist_entries, rooted_file, track_title,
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
    node: PlaylistNode,
    track_ids: Option<Arc<[i64]>>,
    audio_paths: Option<Arc<[Option<PathBuf>]>>,
}

impl UsbPlaylistChoice {
    pub(crate) fn audio_paths(&self) -> &[Option<PathBuf>] {
        self.audio_paths.as_deref().unwrap_or_default()
    }

    pub(crate) fn same_database_playlist(&self, other: &Self) -> bool {
        self.node.same_metadata(&other.node)
            && self.track_ids.is_some()
            && self.track_ids == other.track_ids
    }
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
    titles: HashMap<PathBuf, String>,
}

impl UsbPlaylists {
    pub fn playlists(&self) -> &[UsbPlaylistChoice] {
        &self.choices
    }

    pub fn has_both_formats(&self) -> bool {
        self.databases.len() == 2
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
            if source.path.ends_with(ONE_LIBRARY_DATABASE) {
                check_one_library_sidecars(&source.path)?;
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

    pub(super) fn read_library<T>(
        &self,
        format: UsbLibraryFormat,
        read: impl FnOnce(LibraryReader<'_>) -> Result<T>,
    ) -> Result<T> {
        with_library(&self.path, format, &self.fingerprint, read)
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
        let filename = database_path(format);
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
    let mut titles = HashMap::new();
    for (format, snapshot) in sources {
        let (paths, tracks, mut memberships) = snapshot.read_library(format, |mut database| {
            let nodes = database.playlists()?;
            let (tracks, memberships) = if dual_format {
                (database.tracks(None)?, database.playlist_memberships(None)?)
            } else {
                Default::default()
            };
            Ok((playlist_paths(nodes)?, tracks, memberships))
        })?;
        let audio_by_id = playlist_audio(&root, tracks, &mut titles);
        snapshot.verify(&root)?;
        let source = databases.len();
        databases.push(snapshot);
        for (node, path) in paths {
            let id = node.id;
            let track_ids = memberships.remove(&id).unwrap_or_default();
            let audio_paths = dual_format.then(|| {
                track_ids
                    .iter()
                    .map(|id| audio_by_id.get(id).cloned().flatten())
                    .collect()
            });
            choices.push(UsbPlaylistChoice {
                format,
                path,
                id,
                comparison: UsbPlaylistComparison::SingleFormat,
                source,
                node,
                track_ids: dual_format.then(|| track_ids.into()),
                audio_paths,
            });
        }
    }
    if dual_format {
        compare_playlists(&mut choices);
    }
    Ok(UsbPlaylists {
        root,
        databases,
        choices,
        titles,
    })
}

fn playlist_audio(
    root: &Path,
    tracks: Vec<Track>,
    titles: &mut HashMap<PathBuf, String>,
) -> HashMap<i64, Option<PathBuf>> {
    tracks
        .into_iter()
        .filter_map(|track| {
            let id = track.id.as_deref()?.parse::<i64>().ok()?;
            let audio = rooted_file(root, &track.path, None).ok();
            if let (Some(path), Some(title)) = (&audio, track.title) {
                titles.entry(path.clone()).or_insert(title);
            }
            Some((id, audio))
        })
        .collect()
}

fn compare_playlists(choices: &mut [UsbPlaylistChoice]) {
    let mut paths: BTreeMap<_, [Vec<usize>; 2]> = BTreeMap::new();
    for (index, playlist) in choices.iter().enumerate() {
        paths.entry(playlist.path.clone()).or_default()[playlist.source].push(index);
    }
    for [legacy, modern] in paths.into_values() {
        let status = match (legacy.as_slice(), modern.as_slice()) {
            ([left], [right]) => {
                let left = choices[*left].audio_paths();
                let right = choices[*right].audio_paths();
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
    preview_usb_playlists(
        browse,
        std::slice::from_ref(&choice),
        &choice.path,
        catalog,
        None,
    )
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
    preview_usb_playlists(browse, &choices, folder, catalog, None)
}

fn preview_usb_playlists(
    browse: &UsbPlaylists,
    choices: &[&UsbPlaylistChoice],
    path: &[String],
    catalog: &Path,
    preferred: Option<UsbLibraryFormat>,
) -> Result<UsbPlaylistReview> {
    let first = choices.first().ok_or("No playlists in this USB folder")?;
    let catalog = catalog_outside_usb(&browse.root, catalog)?;
    let mut connection = open_review_catalog(&catalog)?;
    let mut review = UsbPlaylistReview {
        format: preferred.unwrap_or(first.format),
        path: path.to_vec(),
        is_folder: preferred.is_some() || path != first.path,
        entries: Vec::new(),
        cues: Vec::new(),
        analysis_issues: 0,
        duplicate_playlists: 0,
        root: browse.root.clone(),
        catalog,
        playlists: Vec::with_capacity(choices.len()),
        copies: BTreeMap::new(),
        matched: HashMap::new(),
        reconciliation_sources: preferred.map_or_else(Vec::new, |_| browse.databases.clone()),
    };
    let mut read = |mut connection: Option<&mut SqliteConnection>| -> Result<()> {
        let mut matcher = MediaMatcher::new(connection.as_deref_mut())?;
        for (index, choices) in choices.chunk_by(|a, b| a.source == b.source).enumerate() {
            append_library_review(
                &mut review,
                &browse.databases[choices[0].source],
                choices,
                index > 0,
                &mut matcher,
                connection.as_deref_mut(),
            )?;
        }
        Ok(())
    };
    if let Some(connection) = connection.as_deref_mut() {
        connection.transaction(|connection| read(Some(connection)))?;
    } else {
        read(None)?;
    }
    review.verify_reconciliation_sources()?;
    Ok(review)
}

fn append_library_review(
    review: &mut UsbPlaylistReview,
    snapshot: &DatabaseSnapshot,
    choices: &[&UsbPlaylistChoice],
    alternate: bool,
    matcher: &mut MediaMatcher,
    connection: Option<&mut SqliteConnection>,
) -> Result<()> {
    let format = choices[0].format;
    let root = &review.root;
    snapshot.verify(root)?;
    let (playlists, tracks, modern_cues) = snapshot.read_library(format, |mut database| {
        let mut playlists = Vec::with_capacity(choices.len());
        for choice in choices {
            let entries = if let Some(ids) = choice.track_ids.as_deref() {
                ids.to_vec()
            } else {
                database
                    .playlist_memberships(Some(choice.id))?
                    .remove(&choice.id)
                    .unwrap_or_default()
            };
            playlists.push(entries);
        }
        let ids = unique_ids(&playlists);
        Ok((
            playlists,
            database.tracks(Some(&ids))?,
            database.marks(Some(&ids))?,
        ))
    })?;
    snapshot.verify(root)?;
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
    review.duplicate_playlists += choices.len() - distinct.len();
    // Conflicting copies in one library block the entry. Across formats the earlier
    // library's reviewed copy takes precedence, so check alternates among themselves first.
    let mut copies = BTreeMap::new();
    let mut track_entries = HashMap::new();
    let mut cues = CueReview::new(root, snapshot.layout, modern_cues);
    for track in tracks {
        let device_id = track
            .id
            .as_deref()
            .ok_or("Missing USB track ID")?
            .parse::<i64>()?;
        let title = track_title(&track);
        let audio = rooted_file(root, &track.path, None);
        let display_path = audio
            .as_ref()
            .cloned()
            .unwrap_or_else(|_| track.path.clone());
        let mut copy = None;
        let (catalog_id, link) = match audio.as_ref().map(|audio| matcher.find(audio)) {
            Ok(MediaMatch::Exact(media, fingerprint)) => {
                let id = media.id;
                if let Some((_, previous)) = review.matched.insert(id, (media, fingerprint))
                    && alternate
                    && previous != fingerprint
                {
                    return Err(invalid("Catalog audio changed during USB review").into());
                }
                let marks = cues.read(device_id, &track);
                cues.add(id, &title, marks);
                (Some(id), UsbPlaylistLink::Matched)
            }
            Ok(MediaMatch::Unlinked)
                if !crate::catalog::native::can_decode_audio(&display_path) =>
            {
                (None, UsbPlaylistLink::UnsupportedAudio)
            }
            Ok(MediaMatch::Unlinked) => {
                let marks = cues.read(device_id, &track);
                if let (Ok(digest), Ok(metadata)) =
                    (read_fingerprint(&display_path), display_path.metadata())
                {
                    let grid = fixed_usb_grid(root, snapshot.layout, &track).unwrap_or_default();
                    let item = UsbAudioCopy {
                        metadata: track,
                        marks,
                        grid,
                        bytes: metadata.len(),
                    };
                    let link = if include_copy(&mut copies, digest, item) {
                        copy = Some(digest);
                        UsbPlaylistLink::NoCatalogMatch
                    } else {
                        review.analysis_issues += 1;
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
    for (digest, copy) in copies {
        review.analysis_issues += usize::from(!include_copy(&mut review.copies, digest, copy));
    }
    let source = snapshot.generation.as_ref().map_or_else(
        || format!("path:{}", root.display()),
        |generation| format!("generation:{generation}"),
    );
    let reconciliation_source = review
        .is_reconciliation()
        .then(|| PathBuf::from(format!("wavebox-usb-reconciliation:{}", root.display())));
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
            source: reconciliation_source.clone().unwrap_or_else(|| {
                PathBuf::from(format!(
                    "wavebox-usb-playlist:{source}:{}:{}",
                    format.label(),
                    choice.id
                ))
            }),
            path: choice.path.clone(),
            rows: start..review.entries.len(),
        });
    }
    let (edits, issues) = cues.finish(connection)?;
    review.analysis_issues += issues;
    // Each source has at most one review per catalog track.
    let prior = review.cues.len();
    for incoming in edits {
        let Some(existing) = review.cues[..prior]
            .iter_mut()
            .find(|item| item.catalog_id == incoming.catalog_id)
        else {
            review.cues.push(incoming);
            continue;
        };
        for (marks, additions) in [
            (&mut existing.additions, incoming.additions),
            (&mut existing.conflicts, incoming.conflicts),
        ] {
            for mark in additions {
                if marks.contains(&mark) {
                    continue;
                }
                if mark.slot.is_some() && marks.iter().any(|previous| previous.slot == mark.slot) {
                    review.analysis_issues += 1;
                } else {
                    marks.push(mark);
                }
            }
        }
    }
    snapshot.verify(root)
}

fn unique_ids(playlists: &[Vec<i64>]) -> Vec<i64> {
    let mut ids: Vec<_> = playlists.iter().flatten().copied().collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn fixed_usb_grid(root: &Path, layout: &str, track: &Track) -> Option<Vec<GridAnchor>> {
    let path = rooted_file(root, track.analysis_data_path.as_deref()?, Some(layout)).ok()?;
    let anchor = crate::catalog::preparation::read_fixed_anlz_grid(&path).ok()??;
    Some(vec![anchor])
}

fn include_copy(
    copies: &mut BTreeMap<[u8; 32], UsbAudioCopy>,
    digest: [u8; 32],
    copy: UsbAudioCopy,
) -> bool {
    match copies.entry(digest) {
        btree_map::Entry::Vacant(entry) => {
            entry.insert(copy);
            true
        }
        btree_map::Entry::Occupied(entry) => entry.get().matches(&copy),
    }
}

impl UsbAudioCopy {
    fn matches(&self, copy: &Self) -> bool {
        let existing = &self.metadata;
        let track = &copy.metadata;
        self.marks == copy.marks
            && self.grid == copy.grid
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
            let audio = rooted_file(&review.root, &copy.metadata.path, None)?;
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
            if !media.still_points_to_same_track(connection)?
                || read_fingerprint(Path::new(&media.local_path)).ok().as_ref() != Some(digest)
            {
                return Err(
                    invalid("Catalog audio changed. Review the USB playlist again.").into(),
                );
            }
        }
        let mut report = DeviceImportReport {
            playlist_ids: Vec::with_capacity(review.playlists.len()),
            plays: review.entries.len(),
            ..DeviceImportReport::default()
        };
        let mut copied = HashMap::new();
        if !staged.is_empty() {
            let source = import_source(connection, Path::new("wavebox-usb-audio"))?;
            let mut matcher = MediaMatcher::new(Some(connection))?;
            for (digest, key, copy, audio) in &staged {
                let id = match matcher.match_fingerprint(copy.bytes, **digest) {
                    MediaMatch::Exact(media, _)
                        if Path::new(&media.local_path) == audio.destination =>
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
            apply_reviewed_marks(connection, edits, replace_conflicting_hot_cues, &mut report)?;
        }
        Ok(report)
    })
}
