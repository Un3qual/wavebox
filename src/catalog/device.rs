use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
};

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, sql_query,
    sql_types::{BigInt, Nullable, Text},
};
use rbox::{
    DeviceLibrary,
    anlz::{Anlz, CueType},
};
use sha2::{Digest, Sha256};

use super::{
    HOT_CUE_COUNT, MarkKind, PositionMark, PreparationEdit, Result, TrackPreparation, invalid,
    preparation::{read_preparation, save_preparation_in},
    sqlite::{
        Id, check_catalog, import_playlist_id, import_source, open_read_only,
        replace_playlist_entries, update_catalog,
    },
};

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

/// A read-only preview from a legacy Device Library and its ANLZ files.
#[derive(Debug)]
pub struct DeviceReview {
    pub root: PathBuf,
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
            .bind::<Text, _>(serde_json::to_string(&history_path(history))?)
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

fn history_path(history: &DeviceHistoryReview) -> [String; 2] {
    let name = if history.name.trim().is_empty() {
        "History"
    } else {
        &history.name
    };
    ["USB History".to_owned(), format!("{name} #{}", history.id)]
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

fn read_fingerprint(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    let mut digest = Sha256::new();
    let count = io::copy(&mut file, &mut digest)?;
    let after = fs::metadata(path)?;
    if count != before.len()
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || same_file::Handle::from_file(file)? != same_file::Handle::from_path(path)?
    {
        return Err(invalid("Audio changed during USB inspection"));
    }
    Ok(digest.finalize().into())
}

/// Read USB history and cues without writing to the device. Compare audio by content.
pub fn inspect_usb_device(root: &Path, catalog: &Path) -> Result<DeviceReview> {
    let root = root.canonicalize()?;
    let catalog = if catalog.try_exists()? {
        catalog.canonicalize()?
    } else {
        std::path::absolute(catalog)?
    };
    if catalog.starts_with(&root) {
        return Err(invalid("Choose a catalog outside the USB root before importing").into());
    }
    let mut library = None;
    for name in ["PIONEER", ".PIONEER"] {
        let path = PathBuf::from(name).join("rekordbox/export.pdb");
        match rooted_file(&root, &path, name, false) {
            Ok(path) if library.is_none() => library = Some((name, path)),
            Ok(_) => {
                return Err(
                    invalid("Choose a device with one visible or hidden Device Library").into(),
                );
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let (library, database) =
        library.ok_or_else(|| invalid("No Device Library export.pdb at this USB root"))?;
    let generation = crate::export::managed::history_generation(&root, library)?;
    let history_source = match &generation {
        Some(generation) => PathBuf::from(format!("wavebox-usb-generation:{generation}")),
        None => PathBuf::from(format!("wavebox-usb:{}", root.display())),
    };
    let mut database = DeviceLibrary::from_paths(database, None)?;
    let mut review = DeviceReview {
        root,
        histories: Vec::new(),
        cues: Vec::new(),
        unmatched_cues: Vec::new(),
        missing_analysis: 0,
        unmatched_tracks: 0,
        catalog,
        history_source,
        matched: HashMap::new(),
    };
    let mut by_size: HashMap<u64, Vec<CatalogMedia>> = HashMap::new();
    let mut connection = if review.catalog.try_exists()? {
        Some(open_read_only(&review.catalog)?)
    } else {
        None
    };
    let local_media = if let Some(conn) = connection.as_mut() {
        sql_query("SELECT id, local_path FROM tracks WHERE local_path IS NOT NULL")
            .load::<CatalogMedia>(conn)?
    } else {
        Vec::new()
    };
    for file in local_media {
        if let Some(path) = &file.local_path
            && let Ok(metadata) = fs::metadata(path)
            && metadata.is_file()
        {
            by_size.entry(metadata.len()).or_default().push(file);
        }
    }
    let mut known_local = HashMap::<String, Option<[u8; 32]>>::new();
    let mut known_device = HashMap::new();
    let mut track_data = HashMap::new();
    let mut cue_tracks: BTreeMap<i64, (String, Vec<PositionMark>)> = BTreeMap::new();
    let mut conflicted_cue_tracks = std::collections::HashSet::new();
    for track in database.get_tracks()? {
        let Some(device_id) = track.id.as_deref().and_then(|id| id.parse::<i64>().ok()) else {
            continue;
        };
        let title = track
            .title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| {
                track
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
        let local = (|| {
            let audio = rooted_file(&review.root, &track.path, library, true).ok()?;
            let size = audio.metadata().ok()?.len();
            let candidates = by_size.get(&size)?;
            let fingerprint = *known_device
                .entry(audio.clone())
                .or_insert_with(|| read_fingerprint(&audio).ok());
            let digest = fingerprint?;
            let mut matching = candidates.iter().filter(|candidate| {
                let path = candidate.local_path.as_deref().unwrap_or_default();
                *known_local
                    .entry(path.to_owned())
                    .or_insert_with(|| read_fingerprint(Path::new(path)).ok())
                    == Some(digest)
            });
            let matched = matching.next()?;
            matching.next().is_none().then_some(matched)
        })();
        track_data.insert(device_id, (title.clone(), local.map(|local| local.id)));
        if let Some(local) = local {
            review.matched.insert(local.id, local.clone());
        } else {
            review.unmatched_tracks += 1;
        }
        if let Some(path) = track.analysis_data_path {
            match read_device_marks(&review.root, &path, library, track.length) {
                Ok(marks) if !marks.is_empty() => {
                    if let Some(local) = local {
                        let entry = cue_tracks
                            .entry(local.id)
                            .or_insert_with(|| (title, marks.clone()));
                        if entry.1 != marks {
                            conflicted_cue_tracks.insert(local.id);
                        }
                    } else {
                        review.unmatched_cues.push((title, marks));
                    }
                }
                Ok(_) => {}
                Err(_) => review.missing_analysis += 1,
            }
        }
    }
    for history in database.get_histories()? {
        let plays = database
            .get_history_entries(history.id)?
            .into_iter()
            .map(|play| {
                let (title, catalog_id) = track_data
                    .get(&play.content_id)
                    .cloned()
                    .unwrap_or_else(|| (format!("Missing device track {}", play.content_id), None));
                DevicePlay {
                    title,
                    matched: catalog_id.is_some(),
                    catalog_id,
                }
            })
            .collect();
        review.histories.push(DeviceHistoryReview {
            id: history.id,
            name: history.name,
            plays,
        });
    }
    if let Some(conn) = connection.as_mut() {
        conn.transaction::<_, Box<dyn std::error::Error + Send + Sync>, _>(|conn| {
            let version = check_catalog(conn)?;
            for (id, (title, marks)) in cue_tracks {
                if conflicted_cue_tracks.contains(&id) {
                    review.missing_analysis += 1;
                    continue;
                }
                let before = read_preparation(conn, id, version)?.marks;
                let (additions, conflicts) = compare_marks(&before, marks);
                if !additions.is_empty() || !conflicts.is_empty() {
                    review.cues.push(DeviceCueReview {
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
    if crate::export::managed::history_generation(&review.root, library)? != generation {
        return Err(invalid("The USB library changed during inspection. Inspect it again.").into());
    }
    Ok(review)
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
            decode_mark(
                hot,
                cue.hot_cue,
                &cue.cue_type,
                cue.time,
                cue.loop_time,
                cue.comment.as_str().to_owned(),
            )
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
        let mut still_matches = std::collections::HashSet::new();
        for (id, media) in &review.matched {
            let row = sql_query("SELECT id, local_path FROM tracks WHERE id = ?")
                .bind::<BigInt, _>(id)
                .get_result::<CatalogMedia>(connection)
                .optional()?;
            if row.is_some_and(|row| row.local_path == media.local_path) {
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
            let playlist = import_playlist_id(connection, source, &history_path(history))?;
            report.plays += entries.len();
            replace_playlist_entries(connection, playlist, entries)?;
            report.playlist_ids.push(playlist);
        }
        for edits in &review.cues {
            let count = edits.additions.len() + edits.conflicts.len();
            if !still_matches.contains(&edits.catalog_id) {
                report.skipped_conflicts += count;
                continue;
            }
            let version = check_catalog(connection)?;
            let current = read_preparation(connection, edits.catalog_id, version)?;
            if current.marks != edits.before {
                report.skipped_conflicts += count;
                continue;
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
        }
        Ok(report)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        add_local_audio, catalog_playlist_tracks, catalog_playlists, create_native_playlist,
        export_fixture_for_hfs_plus, save_track_preparation,
    };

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
