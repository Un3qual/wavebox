use std::{
    collections::{BTreeMap, HashMap, HashSet, btree_map::Entry},
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
};

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection, sql_query,
    sql_types::{BigInt, Nullable, Text},
};
use rbox::{
    Track,
    anlz::{Anlz, CueType},
};
use sha2::{Digest, Sha256};

use super::{
    CueColor, HOT_CUE_COUNT, MarkKind, PositionMark, PreparationEdit, Result, TrackPreparation,
    invalid,
    preparation::{read_preparation, save_preparation_in},
    sqlite::{
        Id, check_catalog, import_playlist_id, import_source, open_read_only,
        replace_playlist_entries, update_catalog,
    },
};

use crate::UsbLibraryFormat;

mod playlists;
pub(crate) mod reader;
use playlists::{DatabaseSnapshot, read_one_library_player_edits};
pub use playlists::{
    UsbPlaylistChoice, UsbPlaylistComparison, UsbPlaylistEntry, UsbPlaylistLink, UsbPlaylistReview,
    UsbPlaylists, browse_usb_playlists, import_usb_playlist, import_usb_playlist_with_audio,
    preview_reconciled_usb_adoption, preview_usb_folder, preview_usb_playlist,
    preview_usb_reconciliation,
};
use reader::{LibraryReader, database_path};

#[derive(Debug)]
pub struct DeviceHistoryReview {
    pub name: String,
    pub plays: Vec<DevicePlay>,
    id: i64,
}

#[derive(Debug)]
pub struct DevicePlay {
    pub title: String,
    pub matched: bool,
    catalog_id: Option<i64>,
}

#[derive(Debug)]
pub struct DeviceCueReview {
    pub title: String,
    pub additions: Vec<PositionMark>,
    pub conflicts: Vec<PositionMark>,
    catalog_id: i64,
    before: Vec<PositionMark>,
}

impl DeviceCueReview {
    /// The catalog mark that already occupies an affected hot-cue slot.
    pub fn existing_mark(&self, slot: i64) -> Option<&PositionMark> {
        self.before.iter().find(|mark| mark.slot == Some(slot))
    }
}

/// A read-only preview of player history and edits from one USB library format.
#[derive(Debug)]
pub struct DeviceReview {
    pub root: PathBuf,
    pub format: UsbLibraryFormat,
    pub alternate_format: Option<UsbLibraryFormat>,
    pub histories: Vec<DeviceHistoryReview>,
    pub cues: Vec<DeviceCueReview>,
    pub unmatched_cues: Vec<(String, Vec<PositionMark>)>,
    pub missing_analysis: usize,
    pub unmatched_tracks: usize,
    catalog: PathBuf,
    history_source: PathBuf,
    matched: HashMap<i64, CatalogMedia>,
}

impl DeviceReview {
    pub(crate) fn require_imported(&self) -> Result<()> {
        let additions: usize = self.cues.iter().map(|track| track.additions.len()).sum();
        let conflicts: usize = self.cues.iter().map(|track| track.conflicts.len()).sum();
        let unmatched_marks: usize = self
            .unmatched_cues
            .iter()
            .map(|(_, marks)| marks.len())
            .sum();
        let mut connection = open_read_only(&self.catalog)?;
        let mut unimported_plays = 0;
        for history in &self.histories {
            let saved = sql_query(
                "SELECT e.track_id AS id
                 FROM playlist_entries e JOIN playlists p ON p.id = e.playlist_id
                 JOIN sources s ON s.id = p.source_id
                 WHERE s.xml_path = ? AND p.path_json = ? ORDER BY e.position",
            )
            .bind::<Text, _>(
                self.history_source
                    .to_str()
                    .ok_or("USB path is not UTF-8")?,
            )
            .bind::<Text, _>(serde_json::to_string(&history_path(self.format, history))?)
            .load::<Id>(&mut connection)?;
            if !history
                .plays
                .iter()
                .map(|play| play.catalog_id)
                .eq(saved.iter().map(|row| Some(row.id)))
            {
                unimported_plays += history.plays.len();
            }
        }
        if unimported_plays + additions + conflicts + unmatched_marks + self.missing_analysis != 0 {
            return Err(invalid(format!(
                "Use Inspect USB to import and resolve player edits before syncing. \
                 {unimported_plays} unimported plays, {additions} new marks, \
                 {conflicts} slot conflicts, {unmatched_marks} unmatched marks, \
                 {} analysis issues.",
                self.missing_analysis
            ))
            .into());
        }
        Ok(())
    }
}

fn history_path(format: UsbLibraryFormat, history: &DeviceHistoryReview) -> [String; 2] {
    let name = if history.name.trim().is_empty() {
        "History"
    } else {
        &history.name
    };
    let folder = match format {
        UsbLibraryFormat::DeviceLibrary => "USB History",
        UsbLibraryFormat::OneLibrary => "OneLibrary History",
    };
    [folder.into(), format!("{name} #{}", history.id)]
}

#[derive(Debug, Default)]
pub struct DeviceImportReport {
    pub playlist_ids: Vec<i64>,
    pub plays: usize,
    pub unmatched_plays: usize,
    pub added_marks: usize,
    pub replaced_marks: usize,
    pub skipped_conflicts: usize,
    pub updated_tracks: Vec<(i64, TrackPreparation)>,
}

#[derive(Clone, Debug, QueryableByName)]
struct CatalogMedia {
    #[diesel(sql_type = BigInt)]
    id: i64,
    #[diesel(sql_type = Nullable<Text>)]
    local_path: Option<String>,
}

#[derive(Default)]
struct MediaMatcher {
    by_size: HashMap<u64, Vec<CatalogMedia>>,
    local_hashes: HashMap<String, Option<[u8; 32]>>,
    device_hashes: HashMap<PathBuf, Option<[u8; 32]>>,
}

enum MediaMatch {
    Exact(CatalogMedia, [u8; 32]),
    Unlinked,
    Ambiguous,
    Unreadable,
}

impl MediaMatcher {
    fn new(connection: Option<&mut SqliteConnection>) -> Result<Self> {
        let mut matcher = Self::default();
        if let Some(connection) = connection {
            let active = super::duplicates::active_tracks_filter(connection)?;
            for media in sql_query(format!(
                "SELECT t.id, t.local_path FROM tracks t WHERE t.local_path IS NOT NULL{active}"
            ))
            .load::<CatalogMedia>(connection)?
            {
                if let Some(path) = &media.local_path
                    && let Ok(metadata) = fs::metadata(path)
                    && metadata.is_file()
                {
                    matcher
                        .by_size
                        .entry(metadata.len())
                        .or_default()
                        .push(media);
                }
            }
        }
        Ok(matcher)
    }

    fn find(&mut self, audio: PathBuf) -> MediaMatch {
        let Ok(metadata) = audio.metadata() else {
            return MediaMatch::Unreadable;
        };
        if !self.by_size.contains_key(&metadata.len()) {
            return MediaMatch::Unlinked;
        }
        let Some(digest) = *self
            .device_hashes
            .entry(audio.clone())
            .or_insert_with(|| read_fingerprint(&audio).ok())
        else {
            return MediaMatch::Unreadable;
        };
        self.match_fingerprint(metadata.len(), digest)
    }

    fn match_fingerprint(&mut self, bytes: u64, digest: [u8; 32]) -> MediaMatch {
        let Some(candidates) = self.by_size.get(&bytes) else {
            return MediaMatch::Unlinked;
        };
        let mut matching = candidates.iter().filter(|candidate| {
            let path = candidate.local_path.as_deref().unwrap_or_default();
            *self
                .local_hashes
                .entry(path.to_owned())
                .or_insert_with(|| read_fingerprint(Path::new(path)).ok())
                == Some(digest)
        });
        match (matching.next(), matching.next()) {
            (None, _) => MediaMatch::Unlinked,
            (Some(media), None) => MediaMatch::Exact(media.clone(), digest),
            (Some(_), Some(_)) => MediaMatch::Ambiguous,
        }
    }
}

fn track_title(track: &rbox::Track) -> String {
    track
        .title
        .as_deref()
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            track
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
}

fn rooted_file(root: &Path, path: &Path, library: &str, audio: bool) -> io::Result<PathBuf> {
    let mut components = path.components().peekable();
    if components.peek() == Some(&Component::RootDir) {
        components.next();
    }
    let first = match components.next() {
        Some(Component::Normal(name)) if audio && name == "Contents" => "Contents",
        Some(Component::Normal(name)) if !audio && (name == "PIONEER" || name == ".PIONEER") => {
            library
        }
        _ => {
            return Err(invalid(
                "USB path is outside the expected library directory",
            ));
        }
    };
    let mut file = root.join(first);
    for component in components {
        match component {
            Component::Normal(name) => file.push(name),
            _ => return Err(invalid("Invalid path in USB library")),
        }
    }
    let file = file.canonicalize()?;
    if !file.starts_with(root.join(first)) || !file.is_file() {
        return Err(invalid(
            "USB path does not resolve to a file in its library",
        ));
    }
    Ok(file)
}

pub(super) fn read_fingerprint(path: &Path) -> io::Result<[u8; 32]> {
    if !fs::metadata(path)?.is_file() {
        return Err(invalid("Expected a regular file"));
    }
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(invalid("Expected a regular file"));
    }
    let mut digest = Sha256::new();
    let count = io::copy(&mut file, &mut digest)?;
    let after = fs::metadata(path)?;
    if !after.is_file()
        || count != before.len()
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || same_file::Handle::from_file(file)? != same_file::Handle::from_path(path)?
    {
        return Err(invalid("File changed while checking its contents"));
    }
    Ok(digest.finalize().into())
}

struct PlayerEdits {
    tracks: Vec<Track>,
    marks: HashMap<i64, Vec<PositionMark>>,
    histories: Vec<(i64, String, Vec<i64>)>,
}

/// Read USB history and cues. A dual-format USB opens Device Library first.
pub fn inspect_usb_device(root: &Path, catalog: &Path) -> Result<DeviceReview> {
    let root = root.canonicalize()?;
    let legacy = UsbLibraryFormat::DeviceLibrary;
    let format = if find_usb_library_file(&root, database_path(legacy))?.is_some() {
        legacy
    } else {
        UsbLibraryFormat::OneLibrary
    };
    inspect_usb_device_format(&root, catalog, format)
}

/// Review player changes from a specific USB format, without writing to the device.
pub fn inspect_usb_device_format(
    root: &Path,
    catalog: &Path,
    format: UsbLibraryFormat,
) -> Result<DeviceReview> {
    let root = root.canonicalize()?;
    let catalog = catalog_outside_usb(&root, catalog)?;
    let filename = database_path(format);
    let (library, path) = find_usb_library_file(&root, filename)?
        .ok_or_else(|| invalid(format!("No {} at this USB root", format.label())))?;
    let snapshot = DatabaseSnapshot::read(&root, library, path)?;
    let generation = &snapshot.generation;
    let history_source = match (format, generation) {
        (UsbLibraryFormat::DeviceLibrary, Some(generation)) => {
            format!("wavebox-usb-generation:{generation}")
        }
        (UsbLibraryFormat::DeviceLibrary, None) => format!("wavebox-usb:{}", root.display()),
        (UsbLibraryFormat::OneLibrary, Some(generation)) => {
            format!("wavebox-onelibrary-generation:{generation}")
        }
        (UsbLibraryFormat::OneLibrary, None) => format!("wavebox-onelibrary:{}", root.display()),
    };
    let alternate = match format {
        UsbLibraryFormat::DeviceLibrary => UsbLibraryFormat::OneLibrary,
        UsbLibraryFormat::OneLibrary => UsbLibraryFormat::DeviceLibrary,
    };
    let alternate_format = find_usb_library_file(&root, database_path(alternate))
        .ok()
        .flatten()
        .map(|_| alternate);
    let PlayerEdits {
        tracks,
        marks,
        histories,
    } = snapshot.read_library(format, |database| match database {
        LibraryReader::Device(database) => {
            let mut histories = Vec::new();
            for history in database.get_histories()? {
                histories.push((
                    history.id,
                    history.name,
                    database
                        .get_history_entries(history.id)?
                        .into_iter()
                        .map(|entry| entry.content_id)
                        .collect(),
                ));
            }
            Ok(PlayerEdits {
                tracks: database.get_tracks()?,
                marks: HashMap::new(),
                histories,
            })
        }
        LibraryReader::OneLibrary(database) => read_one_library_player_edits(database),
    })?;
    let mut review = DeviceReview {
        root,
        format,
        alternate_format,
        histories: Vec::new(),
        cues: Vec::new(),
        unmatched_cues: Vec::new(),
        missing_analysis: 0,
        unmatched_tracks: 0,
        catalog,
        history_source: PathBuf::from(history_source),
        matched: HashMap::new(),
    };
    let mut connection = open_review_catalog(&review.catalog)?;
    let mut matcher = MediaMatcher::new(connection.as_mut())?;
    let mut track_data = HashMap::new();
    let mut cues = CueReview::new(&review.root, library, marks);
    for track in tracks {
        let Some(device_id) = track.id.as_deref().and_then(|id| id.parse::<i64>().ok()) else {
            continue;
        };
        let title = track_title(&track);
        let local = match rooted_file(&review.root, &track.path, library, true)
            .map(|audio| matcher.find(audio))
        {
            Ok(MediaMatch::Exact(media, _)) => Some(media),
            _ => None,
        };
        track_data.insert(
            device_id,
            (title.clone(), local.as_ref().map(|local| local.id)),
        );
        let marks = cues.read(device_id, &track);
        if let Some(local) = local {
            cues.add(local.id, &title, marks);
            review.matched.insert(local.id, local);
        } else {
            review.unmatched_tracks += 1;
            if !marks.is_empty() {
                review.unmatched_cues.push((title, marks));
            }
        }
    }
    for (id, name, entries) in histories {
        let plays = entries
            .into_iter()
            .map(|content_id| {
                let (title, catalog_id) = track_data
                    .get(&content_id)
                    .cloned()
                    .unwrap_or_else(|| (format!("Missing device track {content_id}"), None));
                DevicePlay {
                    title,
                    matched: catalog_id.is_some(),
                    catalog_id,
                }
            })
            .collect();
        review
            .histories
            .push(DeviceHistoryReview { id, name, plays });
    }
    (review.cues, review.missing_analysis) = cues.finish(connection.as_mut())?;
    snapshot.verify(&review.root)?;
    Ok(review)
}

fn catalog_outside_usb(root: &Path, catalog: &Path) -> Result<PathBuf> {
    let catalog = if catalog.try_exists()? {
        catalog.canonicalize()?
    } else {
        let absolute = std::path::absolute(catalog)?;
        let parent = absolute.parent().ok_or("Choose a catalog file")?;
        let name = absolute.file_name().ok_or("Choose a catalog file")?;
        parent.canonicalize()?.join(name)
    };
    if catalog.starts_with(root) {
        return Err(invalid("Choose a catalog outside the USB root before importing").into());
    }
    Ok(catalog)
}

fn find_usb_library_file(root: &Path, relative: &str) -> Result<Option<(&'static str, PathBuf)>> {
    let mut library = None;
    for name in ["PIONEER", ".PIONEER"] {
        let path = PathBuf::from(name).join(relative);
        match rooted_file(root, &path, name, false) {
            Ok(path) if library.is_none() => library = Some((name, path)),
            Ok(_) => {
                return Err(
                    invalid("Choose a device with one visible or hidden library folder").into(),
                );
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(library)
}

fn open_review_catalog(path: &Path) -> Result<Option<SqliteConnection>> {
    path.try_exists()?.then(|| open_read_only(path)).transpose()
}

struct CueReview<'a> {
    root: &'a Path,
    layout: &'a str,
    modern: HashMap<i64, Vec<PositionMark>>,
    // A conflicting pair leaves a tombstone so a third copy cannot replace it.
    tracks: BTreeMap<i64, Option<(String, Vec<PositionMark>)>>,
    issues: usize,
}

impl<'a> CueReview<'a> {
    fn new(root: &'a Path, layout: &'a str, modern: HashMap<i64, Vec<PositionMark>>) -> Self {
        Self {
            root,
            layout,
            modern,
            tracks: BTreeMap::new(),
            issues: 0,
        }
    }

    fn read(&mut self, id: i64, track: &Track) -> Vec<PositionMark> {
        let mut modern = self.modern.remove(&id).unwrap_or_default();
        modern.retain(|mark| {
            track.length.is_none_or(|seconds| {
                mark.end_us.unwrap_or(mark.start_us) as f64 <= (seconds + 1.0) * 1_000_000.0
            })
        });
        let Some(path) = &track.analysis_data_path else {
            return modern;
        };
        match read_device_marks(self.root, path, self.layout, track.length) {
            Ok(legacy) => {
                for mark in &mut modern {
                    if let Some(other) = legacy.iter().find(|other| same_mark(mark, other)) {
                        mark.color = mark.color.or(other.color);
                    }
                }
                let modern_slots: HashSet<_> = modern.iter().map(|mark| mark.slot).collect();
                modern.extend(
                    legacy
                        .into_iter()
                        .filter(|mark| !modern_slots.contains(&mark.slot)),
                );
            }
            Err(_) => self.issues += 1,
        }
        modern
    }

    fn add(&mut self, id: i64, title: &str, marks: Vec<PositionMark>) {
        if marks.is_empty() {
            return;
        }
        match self.tracks.entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(Some((title.to_owned(), marks)));
            }
            Entry::Occupied(mut entry) => {
                if let Some((_, existing)) = entry.get()
                    && existing != &marks
                {
                    entry.insert(None);
                    self.issues += 1;
                }
            }
        }
    }

    fn finish(
        self,
        connection: Option<&mut SqliteConnection>,
    ) -> Result<(Vec<DeviceCueReview>, usize)> {
        let mut cues = Vec::new();
        if let Some(conn) = connection {
            conn.transaction::<_, _, _>(|conn| -> Result<()> {
                let version = check_catalog(conn)?;
                for (id, track) in self.tracks {
                    let Some((title, marks)) = track else {
                        continue;
                    };
                    let before = read_preparation(conn, id, version)?.marks;
                    let (additions, conflicts) = compare_marks(&before, marks);
                    if !additions.is_empty() || !conflicts.is_empty() {
                        cues.push(DeviceCueReview {
                            title,
                            additions,
                            conflicts,
                            catalog_id: id,
                            before,
                        });
                    }
                }
                Ok(())
            })?;
        }
        Ok((cues, self.issues))
    }
}

fn read_device_marks(
    root: &Path,
    path: &Path,
    library: &str,
    length: Option<f64>,
) -> Result<Vec<PositionMark>> {
    let main = rooted_file(root, path, library, false)?;
    let mut main = Anlz::load(main)?;
    let extended = rooted_file(root, &path.with_extension("EXT"), library, false)
        .ok()
        .and_then(|filename| Anlz::load(filename).ok());
    let mut ext = extended;
    let mut output = Vec::new();
    for hot in [false, true] {
        // Device Library players write the standard cues. Use extended metadata
        // when it describes the same region, or when only extended cues exist.
        let extras = if let Some(ext) = ext.as_mut() {
            extended_marks(ext, hot).unwrap_or_default()
        } else {
            Vec::new()
        };
        let extras = if extras.is_empty() {
            extended_marks(&mut main, hot)?
        } else {
            extras
        };
        let legacy = if hot {
            main.get_hot_cues()?
        } else {
            main.get_memory_cues()?
        };
        if let Some(legacy) = legacy.filter(|legacy| !legacy.cues.is_empty()) {
            for cue in &legacy.cues {
                if let Some(mut mark) = decode_mark(
                    hot,
                    cue.hot_cue,
                    &cue.cue_type,
                    cue.time,
                    cue.loop_time,
                    String::new(),
                ) {
                    if let Some(extra) = extras.iter().find(|extra| same_mark(&mark, extra)) {
                        mark.name = extra.name.clone();
                        mark.color = extra.color;
                    }
                    output.push(mark);
                }
            }
        } else {
            output.extend(extras);
        }
    }
    output.retain(|mark| {
        length.is_none_or(|seconds| {
            mark.end_us.unwrap_or(mark.start_us) as f64 <= (seconds + 1.0) * 1_000_000.0
        })
    });
    Ok(output)
}

fn extended_marks(file: &mut Anlz, hot: bool) -> Result<Vec<PositionMark>> {
    let cues = if hot {
        file.get_extended_hot_cues()?
    } else {
        file.get_extended_memory_cues()?
    };
    Ok(cues
        .into_iter()
        .flat_map(|cues| &cues.cues)
        .filter_map(|cue| {
            let mut mark = decode_mark(
                hot,
                cue.hot_cue,
                &cue.cue_type,
                cue.time,
                cue.loop_time,
                cue.comment.as_str().to_owned(),
            )?;
            mark.color = if hot {
                CueColor::from_hot_rgb(cue.hot_cue_color_rgb)
            } else {
                CueColor::from_memory_index(cue.color.into())
            };
            Some(mark)
        })
        .collect())
}

fn decode_mark(
    hot: bool,
    index: u32,
    kind: &CueType,
    start: u32,
    end: u32,
    name: String,
) -> Option<PositionMark> {
    let slot = if hot {
        Some(i64::from(
            index
                .checked_sub(1)
                .filter(|&value| value < HOT_CUE_COUNT as u32)?,
        ))
    } else {
        None
    };
    let (kind, end_us) = match kind {
        CueType::Point => (MarkKind::Cue, None),
        CueType::Loop if end > start && end != u32::MAX => {
            (MarkKind::Loop, Some(i64::from(end) * 1000))
        }
        CueType::Loop => return None,
    };
    Some(PositionMark {
        name,
        kind,
        slot,
        start_us: i64::from(start) * 1000,
        end_us,
        color: None,
    })
}

fn same_mark(a: &PositionMark, b: &PositionMark) -> bool {
    a.slot == b.slot
        && a.kind == b.kind
        && a.start_us.abs_diff(b.start_us) <= 500
        && match (a.end_us, b.end_us) {
            (Some(a), Some(b)) => a.abs_diff(b) <= 500,
            (None, None) => true,
            _ => false,
        }
}

fn compare_marks(
    current: &[PositionMark],
    incoming: Vec<PositionMark>,
) -> (Vec<PositionMark>, Vec<PositionMark>) {
    let mut additions = Vec::new();
    let mut conflicts = Vec::new();
    for mark in incoming {
        if current
            .iter()
            .chain(&additions)
            .chain(&conflicts)
            .any(|other| same_mark(other, &mark))
        {
            continue;
        }
        if mark.slot.is_some()
            && current
                .iter()
                .chain(&additions)
                .chain(&conflicts)
                .any(|other| other.slot == mark.slot)
        {
            conflicts.push(mark);
        } else {
            additions.push(mark);
        }
    }
    (additions, conflicts)
}

/// Import a reviewed snapshot into the catalog. The device is never reopened for writing.
pub fn import_usb_device(
    review: &DeviceReview,
    replace_conflicting_hot_cues: bool,
) -> Result<DeviceImportReport> {
    update_catalog(&review.catalog, |connection| {
        let mut report = DeviceImportReport::default();
        let mut still_matches = HashSet::new();
        for (id, media) in &review.matched {
            if media.still_points_to_same_track(connection)? {
                still_matches.insert(*id);
            }
        }
        for history in &review.histories {
            let entries: Vec<_> = history
                .plays
                .iter()
                .filter_map(|play| play.catalog_id)
                .filter(|id| still_matches.contains(id))
                .collect();
            report.unmatched_plays += history.plays.len() - entries.len();
            if entries.is_empty() {
                continue;
            }
            let source = import_source(connection, &review.history_source)?;
            let playlist =
                import_playlist_id(connection, source, &history_path(review.format, history))?;
            report.plays += entries.len();
            replace_playlist_entries(connection, playlist, entries)?;
            report.playlist_ids.push(playlist);
        }
        let version = check_catalog(connection)?;
        for edits in &review.cues {
            if still_matches.contains(&edits.catalog_id) {
                apply_reviewed_marks(
                    connection,
                    version,
                    edits,
                    replace_conflicting_hot_cues,
                    &mut report,
                )?;
            } else {
                report.skipped_conflicts += edits.additions.len() + edits.conflicts.len();
            }
        }
        Ok(report)
    })
}

impl CatalogMedia {
    fn still_points_to_same_track(&self, connection: &mut SqliteConnection) -> Result<bool> {
        let active = super::duplicates::active_tracks_filter(connection)?;
        let row = sql_query(format!(
            "SELECT t.id, t.local_path FROM tracks t WHERE t.id = ?{active}"
        ))
        .bind::<BigInt, _>(self.id)
        .get_result::<CatalogMedia>(connection)
        .optional()?;
        Ok(row.is_some_and(|row| row.local_path == self.local_path))
    }
}

fn apply_reviewed_marks(
    connection: &mut SqliteConnection,
    version: i64,
    edits: &DeviceCueReview,
    replace_conflicting_hot_cues: bool,
    report: &mut DeviceImportReport,
) -> Result<()> {
    let current = read_preparation(connection, edits.catalog_id, version)?;
    if current.marks != edits.before {
        report.skipped_conflicts += edits.additions.len() + edits.conflicts.len();
        return Ok(());
    }
    let mut after = current.marks.clone();
    for mark in &edits.additions {
        after.push(mark.clone());
    }
    report.added_marks += edits.additions.len();
    for mark in &edits.conflicts {
        let slots = after.iter().filter(|other| other.slot == mark.slot).count();
        let incoming_slots = edits
            .additions
            .iter()
            .chain(&edits.conflicts)
            .filter(|other| other.slot == mark.slot)
            .count();
        if replace_conflicting_hot_cues
            && slots == 1
            && incoming_slots == 1
            && let Some(slot) = after.iter_mut().find(|other| other.slot == mark.slot)
        {
            let name = if mark.name.is_empty() {
                slot.name.clone()
            } else {
                mark.name.clone()
            };
            *slot = PositionMark {
                name,
                color: mark.color.or(slot.color),
                ..mark.clone()
            };
            report.replaced_marks += 1;
        } else {
            report.skipped_conflicts += 1;
        }
    }
    if after != current.marks {
        let saved = save_preparation_in(
            connection,
            edits.catalog_id,
            PreparationEdit::Marks {
                before: &current.marks,
                after: &after,
            },
        )?;
        report.updated_tracks.push((edits.catalog_id, saved));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        add_local_audio, append_catalog_tracks, catalog_playlist_tracks, catalog_playlists,
        create_native_playlist, export_catalog_playlist, export_fixture_for_hfs_plus,
        save_track_preparation,
    };
    use rbox::DeviceLibrary;

    #[test]
    fn usb_playlist_reuses_exact_audio_and_keeps_repeated_entries() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let fixture = export_fixture_for_hfs_plus(temporary.path())
            .map_err(|error| invalid(error.to_string()))?;
        let source = temporary.path().join("source.sqlite");
        let playlist = create_native_playlist(&source, "Ordered")?;
        let files = fs::read_dir(fixture.join("Contents"))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        add_local_audio(&source, playlist, &files[..2])?;
        let source_tracks = catalog_playlist_tracks(&source, playlist)?;
        save_track_preparation(
            &source,
            source_tracks[0].id,
            PreparationEdit::Marks {
                before: &[],
                after: &[PositionMark::hot_cue(0, 1_000_000)],
            },
        )?;
        append_catalog_tracks(
            &source,
            playlist,
            &[source_tracks[0].id, source_tracks[0].id],
        )?;
        crate::edit_catalog_metadata(
            &source,
            &[source_tracks[1].id],
            &crate::TrackMetadataEdit {
                genre: Some("House".into()),
                comment: Some("Opening set".into()),
                rating: Some(4),
                ..Default::default()
            },
        )?;
        let usb = export_catalog_playlist(&source, playlist, temporary.path(), true)?;
        let legacy = usb.join(".PIONEER/rekordbox/export.pdb");
        let modern = usb.join(".PIONEER/rekordbox/exportLibrary.db");
        let original_databases = (fs::read(&legacy)?, fs::read(&modern)?);
        let browse = browse_usb_playlists(&usb)?;
        assert_eq!(browse.playlists().len(), 2);
        assert_eq!(browse.playlists()[0].path, ["Ordered"]);
        assert_ne!(browse.playlists()[0].format, browse.playlists()[1].format);

        let catalog = temporary.path().join("destination.sqlite");
        let local = create_native_playlist(&catalog, "Local audio")?;
        add_local_audio(&catalog, local, &files[..1])?;
        let incomplete = preview_usb_playlist(&browse, 0, &catalog)?;
        assert!(!incomplete.can_import());
        assert!(incomplete.entries().iter().any(|entry| {
            entry.link == UsbPlaylistLink::NoCatalogMatch
                && entry
                    .path
                    .as_ref()
                    .is_some_and(|path| path.starts_with(&usb))
        }));
        assert!(import_usb_playlist(&incomplete, true).is_err());
        assert_eq!(catalog_playlists(&catalog)?.len(), 1);

        let mixed = temporary.path().join("mixed.sqlite");
        let mixed_local = create_native_playlist(&mixed, "Mixed local audio")?;
        add_local_audio(&mixed, mixed_local, &files[..1])?;
        let mixed_review = preview_usb_playlist(&browse, 0, &mixed)?;
        let folder = temporary.path().join("Imported mixed audio");
        fs::create_dir(&folder)?;
        assert_eq!(mixed_review.audio_to_copy().0, 1);
        assert!(mixed_review.can_import_with_audio());
        assert!(import_usb_playlist_with_audio(&mixed_review, false, &usb).is_err());
        let audio = mixed_review
            .entries()
            .iter()
            .find(|entry| entry.link == UsbPlaylistLink::NoCatalogMatch)
            .and_then(|entry| entry.path.as_ref())
            .ok_or("Expected a USB audio copy")?;
        let bytes = fs::read(audio)?;
        fs::write(audio, b"changed since review")?;
        assert!(import_usb_playlist_with_audio(&mixed_review, false, &folder).is_err());
        assert_eq!(catalog_playlists(&mixed)?.len(), 1);
        assert!(fs::read_dir(&folder)?.next().is_none());
        fs::write(audio, bytes)?;
        let imported = import_usb_playlist_with_audio(&mixed_review, false, &folder)?;
        let tracks = catalog_playlist_tracks(&mixed, imported.playlist_ids[0])?;
        assert_eq!(tracks.len(), 4);
        assert_eq!(
            [tracks[0].id, tracks[2].id, tracks[3].id],
            [tracks[0].id; 3]
        );
        assert_ne!(tracks[0].id, tracks[1].id);
        assert_eq!(tracks[1].genre.as_deref(), Some("House"));
        assert_eq!(tracks[1].comment.as_deref(), Some("Opening set"));
        assert_eq!(tracks[1].rating, Some(4));
        assert_eq!(
            import_usb_playlist_with_audio(&mixed_review, false, &folder)?.playlist_ids,
            imported.playlist_ids
        );

        add_local_audio(&catalog, local, &files[1..2])?;
        let local_tracks = catalog_playlist_tracks(&catalog, local)?;
        let conflicting_cue = PositionMark::hot_cue(0, 2_000_000);
        save_track_preparation(
            &catalog,
            local_tracks[0].id,
            PreparationEdit::Marks {
                before: &[],
                after: std::slice::from_ref(&conflicting_cue),
            },
        )?;
        for index in 0..browse.playlists().len() {
            let reviewed = preview_usb_playlist(&browse, index, &catalog)?;
            assert!(reviewed.can_import());
            assert_eq!(reviewed.cues[0].conflicts[0].start_us, 1_000_000);
            if index == 0 {
                let original = fs::read(&files[0])?;
                fs::write(&files[0], b"changed since review")?;
                assert!(import_usb_playlist(&reviewed, true).is_err());
                assert_eq!(catalog_playlists(&catalog)?.len(), 1);
                fs::write(&files[0], original)?;
            }
            let imported = import_usb_playlist(&reviewed, false)?;
            assert_eq!(imported.skipped_conflicts, 1);
            let saved = catalog_playlist_tracks(&catalog, imported.playlist_ids[0])?;
            assert_eq!(
                saved.iter().map(|track| track.id).collect::<Vec<_>>(),
                [
                    local_tracks[0].id,
                    local_tracks[1].id,
                    local_tracks[0].id,
                    local_tracks[0].id,
                ]
            );
            assert_eq!(
                import_usb_playlist(&reviewed, false)?.playlist_ids,
                imported.playlist_ids
            );
        }
        assert_eq!(crate::catalog_tracks(&catalog)?.len(), 2);
        assert_eq!((fs::read(&legacy)?, fs::read(&modern)?), original_databases);
        fs::remove_file(&modern)?;
        let legacy_only = browse_usb_playlists(&usb)?;
        assert_eq!(legacy_only.playlists().len(), 1);
        let reviewed = preview_usb_playlist(&legacy_only, 0, &catalog)?;
        assert_eq!(import_usb_playlist(&reviewed, true)?.replaced_marks, 1);
        assert_eq!(
            crate::catalog_track_preparation(&catalog, local_tracks[0].id)?.marks[0].start_us,
            1_000_000
        );
        Ok(())
    }

    #[test]
    fn reconciles_both_libraries_without_losing_distinct_orders() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let usb = export_fixture_for_hfs_plus(temporary.path())
            .map_err(|error| invalid(error.to_string()))?;
        let modern = usb.join(".PIONEER/rekordbox/exportLibrary.db");
        let legacy = usb.join(".PIONEER/rekordbox/export.pdb");
        let mut database =
            rbox::onelib::establish_connection(&modern, &rbox::db::ConnectionOptions::default())?;
        sql_query("UPDATE playlist_content SET sequenceNo = 100 - sequenceNo")
            .execute(&mut database)?;
        drop(database);
        let mut database = DeviceLibrary::from_paths(&legacy, None)?;
        database.create_playlist("Legacy only", None, None)?;
        database.save()?;
        drop(database);

        let before = (fs::read(&legacy)?, fs::read(&modern)?);
        let catalog = temporary.path().join("Reconciled.sqlite");
        let audio = temporary.path().join("Audio");
        fs::create_dir(&audio)?;
        let browse = browse_usb_playlists(&usb)?;
        let review = preview_usb_reconciliation(&browse, UsbLibraryFormat::OneLibrary, &catalog)?;
        assert_eq!(review.playlist_count(), 3);
        assert_eq!(review.audio_to_copy().0, 3);
        let report = import_usb_playlist_with_audio(&review, false, &audio)?;
        let playlists = catalog_playlists(&catalog)?;
        assert_eq!(playlists.len(), 3);
        assert!(playlists.iter().any(|row| row.path == ["Legacy only"]));
        let preferred = playlists
            .iter()
            .find(|row| row.path == ["Wavebox USB Test"])
            .unwrap();
        let alternate = playlists
            .iter()
            .find(|row| row.path == ["Wavebox USB Test [Device Library]"])
            .unwrap();
        let contents = |id| -> Result<Vec<String>> {
            Ok(catalog_playlist_tracks(&catalog, id)?
                .into_iter()
                .map(|track| track.display_title().to_owned())
                .collect())
        };
        assert_eq!(contents(preferred.id)?, ["Élan", "Intro", "Finale"]);
        assert_eq!(contents(alternate.id)?, ["Finale", "Intro", "Élan"]);
        assert_eq!((fs::read(&legacy)?, fs::read(&modern)?), before);
        assert_eq!(report.playlist_ids.len(), 3);

        let mut database =
            rbox::onelib::establish_connection(&modern, &rbox::db::ConnectionOptions::default())?;
        sql_query("UPDATE playlist_content SET sequenceNo = 100 - sequenceNo")
            .execute(&mut database)?;
        drop(database);
        assert!(preview_reconciled_usb_adoption(&review, &report).is_err());
        fs::write(&modern, before.1)?;

        let preview = preview_reconciled_usb_adoption(&review, &report)?;
        assert_eq!(preview.replacement().len(), 3);
        let backup = preview.back_up(temporary.path())?;
        assert_eq!(
            fs::read(backup.backup_path().join(".PIONEER/rekordbox/export.pdb"))?,
            before.0
        );
        backup.apply()?;
        let reconciled = browse_usb_playlists(&usb)?;
        assert_eq!(reconciled.playlists().len(), 6);
        assert!(
            reconciled
                .playlists()
                .iter()
                .all(|playlist| playlist.comparison == UsbPlaylistComparison::Same)
        );
        Ok(())
    }

    #[test]
    fn dual_library_comparison_detects_reordered_and_duplicate_playlists() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let usb = export_fixture_for_hfs_plus(temporary.path())
            .map_err(|error| invalid(error.to_string()))?;
        let legacy = usb.join(".PIONEER/rekordbox/export.pdb");
        let modern = usb.join(".PIONEER/rekordbox/exportLibrary.db");
        let initial = browse_usb_playlists(&usb)?;
        assert!(
            initial
                .playlists()
                .iter()
                .all(|playlist| { playlist.comparison == UsbPlaylistComparison::Same })
        );
        let name = initial.playlists()[0]
            .path
            .last()
            .cloned()
            .ok_or("Missing name")?;

        let mut database =
            rbox::onelib::establish_connection(&modern, &rbox::db::ConnectionOptions::default())?;
        sql_query("UPDATE playlist_content SET sequenceNo = 100 - sequenceNo")
            .execute(&mut database)?;
        drop(database);
        let changed = browse_usb_playlists(&usb)?;
        assert!(
            changed
                .playlists()
                .iter()
                .all(|playlist| { playlist.comparison == UsbPlaylistComparison::Different })
        );

        let mut database = DeviceLibrary::from_paths(&legacy, None)?;
        database.create_playlist(&name, None, None)?;
        database.create_playlist("Legacy only", None, None)?;
        database.save()?;
        drop(database);
        let before = (fs::read(&legacy)?, fs::read(&modern)?);
        let duplicates = browse_usb_playlists(&usb)?;
        assert_eq!(duplicates.playlists().len(), 4);
        assert_eq!(
            duplicates
                .playlists()
                .iter()
                .filter(|playlist| { playlist.comparison == UsbPlaylistComparison::DuplicatePath })
                .count(),
            3
        );
        assert_eq!(
            duplicates
                .playlists()
                .iter()
                .filter(|playlist| { playlist.comparison == UsbPlaylistComparison::OnlyHere })
                .count(),
            1
        );
        assert_eq!((fs::read(&legacy)?, fs::read(&modern)?), before);
        Ok(())
    }

    #[test]
    fn usb_playlist_copies_missing_audio_with_metadata_and_marks() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let usb = export_fixture_for_hfs_plus(temporary.path())
            .map_err(|error| invalid(error.to_string()))?;
        let folder = temporary.path().join("Imported audio");
        fs::create_dir(&folder)?;
        let browse = browse_usb_playlists(&usb)?;
        for index in 0..browse.playlists().len() {
            let catalog = temporary.path().join(format!("local-{index}.sqlite"));
            let preview = preview_usb_playlist(&browse, index, &catalog)?;
            assert!(!preview.can_import());
            assert!(preview.can_import_with_audio());
            let imported = import_usb_playlist_with_audio(&preview, false, &folder)?;
            let tracks = catalog_playlist_tracks(&catalog, imported.playlist_ids[0])?;
            assert_eq!(tracks.len(), 3);
            assert_eq!(tracks[0].title.as_deref(), Some("Finale"));
            let imported_audio = Path::new(tracks[0].local_path.as_deref().ok_or("Missing copy")?);
            assert!(imported_audio.starts_with(folder.canonicalize()?));
            let original = fs::read_dir(usb.join("Contents"))?
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<io::Result<Vec<_>>>()?
                .into_iter()
                .find(|path| {
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .contains("Finale")
                })
                .ok_or("Missing fixture audio")?;
            assert_eq!(fs::read(imported_audio)?, fs::read(original)?);
            let preparation = crate::catalog_track_preparation(&catalog, tracks[0].id)?;
            assert!(
                preparation
                    .marks
                    .iter()
                    .any(|mark| mark.kind == MarkKind::Loop)
            );
            assert_eq!(preparation.grid.first().map(|point| point.bpm), Some(120.0));
            let again = preview_usb_playlist(&browse, index, &catalog)?;
            assert!(again.can_import());
            assert_eq!(
                import_usb_playlist(&again, false)?.playlist_ids,
                imported.playlist_ids
            );
            assert_eq!(crate::catalog_tracks(&catalog)?.len(), 3);
        }
        Ok(())
    }

    #[test]
    fn usb_folder_import_keeps_one_identical_playlist_and_blocks_conflicting_versions() -> Result<()>
    {
        let temporary = tempfile::tempdir()?;
        let usb = export_fixture_for_hfs_plus(temporary.path())
            .map_err(|error| invalid(error.to_string()))?;
        let modern = usb.join(".PIONEER/rekordbox/exportLibrary.db");
        let mut database =
            rbox::onelib::establish_connection(&modern, &rbox::db::ConnectionOptions::default())?;
        sql_query(
            "INSERT INTO playlist
                (playlist_id, sequenceNo, name, attribute, playlist_id_parent)
             VALUES (100001, 1, 'Set', 1, 0)",
        )
        .execute(&mut database)?;
        sql_query("UPDATE playlist SET playlist_id_parent = 100001 WHERE playlist_id <> 100001")
            .execute(&mut database)?;
        sql_query(
            "INSERT INTO playlist
                (playlist_id, sequenceNo, name, attribute, playlist_id_parent)
             SELECT 100002, sequenceNo + 1, name, attribute, playlist_id_parent
             FROM playlist WHERE playlist_id_parent = 100001",
        )
        .execute(&mut database)?;
        sql_query(
            "INSERT INTO playlist_content (playlist_id, content_id, sequenceNo)
             SELECT 100002, content_id, sequenceNo FROM playlist_content",
        )
        .execute(&mut database)?;
        drop(database);

        let format = crate::UsbLibraryFormat::OneLibrary;
        let folder = ["Set".to_owned()];
        let catalog = temporary.path().join("Destination.sqlite");
        let media = temporary.path().join("Imported audio");
        fs::create_dir(&media)?;
        let before = fs::read(&modern)?;
        let browse = browse_usb_playlists(&usb)?;
        let review = preview_usb_folder(&browse, format, &folder, &catalog)?;
        assert_eq!(review.playlist_count(), 1);
        assert_eq!(review.duplicate_playlists, 1);
        assert_eq!(review.entries().len(), 3);
        assert_eq!(
            import_usb_playlist_with_audio(&review, false, &media)?
                .playlist_ids
                .len(),
            1
        );
        assert_eq!(fs::read(&modern)?, before);

        let mut database =
            rbox::onelib::establish_connection(&modern, &rbox::db::ConnectionOptions::default())?;
        sql_query(
            "UPDATE playlist_content SET sequenceNo = 100 - sequenceNo WHERE playlist_id = 100002",
        )
        .execute(&mut database)?;
        drop(database);
        let browse = browse_usb_playlists(&usb)?;
        let error = preview_usb_folder(&browse, format, &folder, &catalog).unwrap_err();
        assert!(error.to_string().contains("choose a version to import"));
        for (index, playlist) in browse.playlists().iter().enumerate() {
            if playlist.format == format {
                assert_eq!(
                    preview_usb_playlist(&browse, index, &catalog)?
                        .entries()
                        .len(),
                    3
                );
            }
        }
        Ok(())
    }

    #[test]
    fn usb_folder_import_preserves_nested_playlists_and_reuses_one_audio_copy() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let fixture = export_fixture_for_hfs_plus(parent.path())
            .map_err(|error| invalid(error.to_string()))?;
        let source = parent.path().join("Source.sqlite");
        let folder = crate::create_native_folder(&source, "Saturday", &[])?;
        let nested = crate::create_native_folder(&source, "Late", &folder)?;
        let open = crate::create_native_playlist_in(&source, "Open", &folder)?;
        let close = crate::create_native_playlist_in(&source, "Close", &nested)?;
        let media = fixture.join("Contents/01 Intro.wav");
        add_local_audio(&source, open, &[media.clone(), media.clone()])?;
        add_local_audio(&source, close, &[media])?;
        let source_row = catalog_playlists(&source)?
            .into_iter()
            .find(|row| row.id == open)
            .ok_or("Missing fixture playlist")?;
        let device = crate::export_catalog_tree(
            &source,
            &[crate::CatalogExportSelection::Folder {
                source: source_row.source,
                path: folder.clone(),
            }],
            parent.path(),
            false,
        )?;
        let local = parent.path().join("Imported audio");
        fs::create_dir(&local)?;
        let browse = browse_usb_playlists(&device)?;
        for format in [
            crate::UsbLibraryFormat::DeviceLibrary,
            crate::UsbLibraryFormat::OneLibrary,
        ] {
            let destination = parent
                .path()
                .join(format!("Destination {}.sqlite", format.label()));
            let review = preview_usb_folder(&browse, format, &folder, &destination)?;
            assert_eq!(review.playlist_count(), 2);
            assert_eq!(review.entries().len(), 3);
            assert_eq!(review.audio_to_copy().0, 1);
            let imported = import_usb_playlist_with_audio(&review, false, &local)?;
            assert_eq!(imported.playlist_ids.len(), 2);
            let found = catalog_playlists(&destination)?;
            let root = "USB Playlists";
            assert!(
                found
                    .iter()
                    .any(|entry| entry.path == [root, "Saturday", "Open"])
            );
            assert!(
                found
                    .iter()
                    .any(|entry| entry.path == [root, "Saturday", "Late", "Close"])
            );
            let open = found
                .iter()
                .find(|entry| entry.path.last().is_some_and(|name| name == "Open"))
                .unwrap();
            let entries = catalog_playlist_tracks(&destination, open.id)?;
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].id, entries[1].id);
            assert_eq!(crate::catalog_tracks(&destination)?.len(), 1);
        }
        assert_eq!(fs::read_dir(local)?.count(), 1);
        Ok(())
    }

    #[test]
    fn one_library_only_playlist_reviews_database_hot_loop() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let usb = export_fixture_for_hfs_plus(temporary.path())
            .map_err(|error| invalid(error.to_string()))?;
        fs::remove_file(usb.join(".PIONEER/rekordbox/export.pdb"))?;
        let mut database = rbox::onelib::establish_connection(
            usb.join(".PIONEER/rekordbox/exportLibrary.db"),
            &rbox::db::ConnectionOptions::default(),
        )?;
        sql_query(
            "INSERT INTO cue (content_id, kind, inUsec, outUsec)
             SELECT content_id, 1, 1750000, 2250000 FROM content WHERE title = 'Intro'",
        )
        .execute(&mut database)?;
        drop(database);
        let catalog = temporary.path().join("local.sqlite");
        let local = create_native_playlist(&catalog, "Local")?;
        let files = fs::read_dir(usb.join("Contents"))?
            .map(|entry| {
                let source = entry?.path();
                let copy = temporary
                    .path()
                    .join(source.file_name().ok_or("Missing filename")?);
                fs::copy(source, &copy)?;
                Ok(copy)
            })
            .collect::<Result<Vec<_>>>()?;
        add_local_audio(&catalog, local, &files)?;
        let browse = browse_usb_playlists(&usb)?;
        assert_eq!(browse.playlists().len(), 1);
        let review = preview_usb_playlist(&browse, 0, &catalog)?;
        let intro = review
            .cues
            .iter()
            .find(|track| track.title == "Intro")
            .ok_or("Missing Intro cues")?;
        assert!(intro.additions.iter().any(|mark| {
            mark.kind == MarkKind::Loop
                && mark.slot == Some(0)
                && mark.start_us == 1_750_000
                && mark.end_us == Some(2_250_000)
        }));
        assert!(
            !intro
                .additions
                .iter()
                .any(|mark| mark.slot == Some(0) && mark.start_us == 1_000_000)
        );
        Ok(())
    }

    #[test]
    fn one_library_history_keeps_player_order_and_reads_database_cues() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let usb = export_fixture_for_hfs_plus(temporary.path())
            .map_err(|error| invalid(error.to_string()))?;
        let path = usb.join(".PIONEER/rekordbox/exportLibrary.db");
        let library = rbox::OneLibrary::from_path(&path)?;
        let tracks = library.get_tracks()?;
        let intro = tracks
            .iter()
            .find(|track| track.title.as_deref() == Some("Intro"))
            .ok_or("Missing Intro")?;
        let other = tracks
            .iter()
            .find(|track| track.id != intro.id)
            .ok_or("Missing second track")?;
        let history = library.create_history("Booth", rbox::core::enums::HistoryType::List)?;
        library.create_history("Sets", rbox::core::enums::HistoryType::Folder)?;
        for track in [other, intro] {
            library.create_history_content(
                history.id,
                track.id.as_deref().ok_or("Missing track ID")?.parse()?,
            )?;
        }
        drop(library);
        let mut database =
            rbox::onelib::establish_connection(&path, &rbox::db::ConnectionOptions::default())?;
        sql_query(
            "INSERT INTO cue (content_id, kind, inUsec, outUsec)
             SELECT content_id, 1, 1750000, 2250000 FROM content WHERE title = 'Intro'",
        )
        .execute(&mut database)?;
        drop(database);
        let original = fs::read(&path)?;

        let catalog = temporary.path().join("history.sqlite");
        let local = create_native_playlist(&catalog, "Local")?;
        let mut files = Vec::new();
        for (name, track) in [("First.wav", other), ("Second.wav", intro)] {
            let file = temporary.path().join(name);
            fs::copy(rooted_file(&usb, &track.path, ".PIONEER", true)?, &file)?;
            files.push(file);
        }
        add_local_audio(&catalog, local, &files)?;

        let review =
            inspect_usb_device_format(&usb, &catalog, crate::UsbLibraryFormat::OneLibrary)?;
        assert_eq!(review.format, crate::UsbLibraryFormat::OneLibrary);
        assert_eq!(
            review.alternate_format,
            Some(crate::UsbLibraryFormat::DeviceLibrary)
        );
        assert_eq!(review.histories.len(), 1);
        assert_eq!(review.histories[0].name, "Booth");
        assert_eq!(
            review.histories[0].plays[0].title,
            other.title.as_deref().unwrap()
        );
        assert_eq!(review.histories[0].plays[1].title, "Intro");
        assert!(review.histories[0].plays.iter().all(|play| play.matched));
        let intro_cues = review
            .cues
            .iter()
            .find(|cue| cue.title == "Intro")
            .ok_or("Missing Intro cues")?;
        assert!(intro_cues.additions.iter().any(|mark| {
            mark.slot == Some(0) && mark.start_us == 1_750_000 && mark.end_us == Some(2_250_000)
        }));

        let imported = import_usb_device(&review, false)?;
        let local_entries = catalog_playlist_tracks(&catalog, local)?;
        let imported_entries = catalog_playlist_tracks(&catalog, imported.playlist_ids[0])?;
        assert_eq!(
            imported_entries
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            local_entries
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>()
        );
        assert_eq!(fs::read(&path)?, original);

        fs::remove_file(usb.join(".PIONEER/rekordbox/export.pdb"))?;
        let fallback = inspect_usb_device(&usb, &catalog)?;
        assert_eq!(fallback.format, crate::UsbLibraryFormat::OneLibrary);
        assert_eq!(fallback.alternate_format, None);
        assert_eq!(fallback.histories[0].plays.len(), 2);
        Ok(())
    }

    #[test]
    fn device_history_preserves_repeats_and_cues_require_review() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let device =
            export_fixture_for_hfs_plus(temp.path()).map_err(|error| invalid(error.to_string()))?;
        let database_path = device.join(".PIONEER/rekordbox/export.pdb");
        let mut database = DeviceLibrary::from_paths(&database_path, None)?;
        let track = database
            .get_tracks()?
            .into_iter()
            .find(|track| track.title.as_deref() == Some("Intro"))
            .ok_or("missing Intro")?;
        let id = track
            .id
            .as_deref()
            .ok_or("missing device ID")?
            .parse::<i64>()?;
        let history = database.create_history("Booth Test")?;
        database.create_history_content(history.id, id, 1)?;
        database.create_history_content(history.id, id, 2)?;
        database.save()?;
        drop(database);
        let original = fs::read(&database_path)?;
        let catalog = temp.path().join("desk.sqlite");
        let without_catalog = inspect_usb_device(&device, &catalog)?;
        assert!(!catalog.exists());
        assert!(!without_catalog.histories[0].plays[0].matched);
        assert!(without_catalog.cues.is_empty());
        assert!(without_catalog.unmatched_cues.iter().any(|(title, marks)| {
            title == "Intro" && marks.iter().any(|mark| mark.kind == MarkKind::Loop)
        }));
        let original_file = temp.path().join("Intro.wav");
        fs::copy(
            rooted_file(&device, &track.path, ".PIONEER", true)?,
            &original_file,
        )?;
        let playlist = create_native_playlist(&catalog, "Home")?;
        add_local_audio(&catalog, playlist, &[original_file])?;
        let local = catalog_playlist_tracks(&catalog, playlist)?[0].id;
        let before = [PositionMark::hot_cue(0, 9_000_000)];
        save_track_preparation(
            &catalog,
            local,
            PreparationEdit::Marks {
                before: &[],
                after: &before,
            },
        )?;
        let read = inspect_usb_device(&device, &catalog)?;
        assert_eq!(read.histories[0].plays.len(), 2);
        assert_eq!(read.cues[0].conflicts[0].slot, Some(0));
        assert!(
            read.cues[0]
                .additions
                .iter()
                .any(|mark| mark.kind == MarkKind::Loop)
        );
        let imported = import_usb_device(&read, false)?;
        assert_eq!(imported.plays, 2);
        assert_eq!(imported.skipped_conflicts, 1);
        assert_eq!(
            catalog_playlist_tracks(&catalog, imported.playlist_ids[0])?
                .iter()
                .map(|track| track.id)
                .collect::<Vec<_>>(),
            [local, local]
        );
        let refreshed = inspect_usb_device(&device, &catalog)?;
        assert!(refreshed.cues[0].additions.is_empty());
        let replaced = import_usb_device(&refreshed, true)?;
        assert_eq!(replaced.replaced_marks, 1);
        assert_eq!(replaced.playlist_ids, imported.playlist_ids);
        assert_eq!(catalog_playlists(&catalog)?.len(), 2);
        assert_eq!(fs::read(&database_path)?, original);
        Ok(())
    }

    #[test]
    fn device_paths_cannot_escape_the_selected_root() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().canonicalize()?;
        fs::create_dir(root.join("Contents"))?;
        fs::write(root.join("outside.wav"), b"test")?;
        assert!(
            rooted_file(
                &root,
                Path::new("/Contents/../outside.wav"),
                "PIONEER",
                true
            )
            .is_err()
        );
        Ok(())
    }
}
