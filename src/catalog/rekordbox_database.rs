use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Component, Path, PathBuf},
};

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection, sql_query,
    sql_types::{BigInt, Integer, Nullable, Text},
};
use rbox::{
    db::{ConnectionOptions, connection::OpenMode},
    masterdb,
};
use url::Url;

use super::{
    CueColor, GridAnchor, HOT_CUE_COUNT, ImportWarning, ImportedTrack, MarkKind, PositionMark,
    Result, SmartPlaylistRules, TrackColor,
    device::read_fingerprint,
    invalid,
    metadata::table_exists,
    migration::{
        CollectionImport, CollectionPlaylist, MAX_MIGRATION_WARNINGS, RekordboxMigrationAction,
        RekordboxMigrationItem, RekordboxTrackMetadata,
    },
    preparation::read_fixed_anlz_grid,
    rekordbox_xml::local_file_path,
};

mod backup;
mod smart_rules;

#[derive(QueryableByName)]
struct TrackRow {
    #[diesel(sql_type = Text)]
    id: String,
    #[diesel(sql_type = Nullable<Text>)]
    title: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    artist: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    album: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    genre: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    comment: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    key_name: Option<String>,
    #[diesel(sql_type = Nullable<Integer>)]
    bpm_hundredths: Option<i32>,
    #[diesel(sql_type = Nullable<Integer>)]
    rating: Option<i32>,
    #[diesel(sql_type = Nullable<Text>)]
    color_id: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    location: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    analysis_path: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    date_added: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    label: Option<String>,
    #[diesel(sql_type = Nullable<Integer>)]
    play_count: Option<i32>,
}

#[derive(QueryableByName)]
struct CueRow {
    #[diesel(sql_type = Text)]
    track_id: String,
    #[diesel(sql_type = Nullable<Integer>)]
    kind: Option<i32>,
    #[diesel(sql_type = Nullable<BigInt>)]
    in_msec: Option<i64>,
    #[diesel(sql_type = Nullable<BigInt>)]
    out_msec: Option<i64>,
    #[diesel(sql_type = Nullable<Integer>)]
    color_index: Option<i32>,
    #[diesel(sql_type = Nullable<Integer>)]
    color: Option<i32>,
    #[diesel(sql_type = Nullable<Integer>)]
    active_loop: Option<i32>,
    #[diesel(sql_type = Nullable<Text>)]
    name: Option<String>,
}

#[derive(QueryableByName)]
struct PlaylistRow {
    #[diesel(sql_type = Text)]
    id: String,
    #[diesel(sql_type = Text)]
    parent: String,
    #[diesel(sql_type = Text)]
    name: String,
    #[diesel(sql_type = Integer)]
    kind: i32,
    #[diesel(sql_type = Nullable<Text>)]
    rules: Option<String>,
}

#[derive(QueryableByName)]
struct PlaylistEntry {
    #[diesel(sql_type = Text)]
    playlist_id: String,
    #[diesel(sql_type = Text)]
    track_id: String,
}

pub(super) fn read_database(path: &Path) -> Result<CollectionImport> {
    let source = find_database(path)?;
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        && path.is_file()
    {
        return backup::read_backup(source);
    }
    check_sidecars(&source)?;
    let fingerprint = read_fingerprint(&source)?;
    let scratch = tempfile::tempdir()?;
    let copy = scratch.path().join("master.db");
    fs::copy(&source, &copy)?;
    check_sidecars(&source)?;
    if read_fingerprint(&copy)? != fingerprint {
        return Err(invalid(
            "The Rekordbox database changed during import. Close Rekordbox and try again.",
        )
        .into());
    }
    let database_dir = source
        .parent()
        .ok_or_else(|| invalid("Missing Rekordbox database directory"))?;
    let analysis_root = database_dir
        .join("share/PIONEER/USBANLZ")
        .canonicalize()
        .ok()
        .filter(|directory| directory.starts_with(database_dir) && directory.is_dir());
    read_database_copy(source, &copy, |path| {
        Ok(analysis_root
            .as_deref()
            .and_then(|root| local_grid(root, path)))
    })
}

fn local_grid(root: &Path, path: &str) -> Option<GridAnchor> {
    let relative = Path::new(path.trim_start_matches('/'))
        .strip_prefix("PIONEER/USBANLZ")
        .ok()?;
    if relative
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return None;
    }
    let resolved = root.join(relative).canonicalize().ok()?;
    if !resolved.starts_with(root) || !resolved.is_file() {
        return None;
    }
    read_fixed_anlz_grid(&resolved).ok().flatten()
}

fn read_database_copy(
    source: PathBuf,
    copy: &Path,
    read_grid: impl FnMut(&str) -> Result<Option<GridAnchor>>,
) -> Result<CollectionImport> {
    // SQLite can create sidecars even on a read-only connection. Only open the private copy.
    let options = ConnectionOptions {
        open_mode: OpenMode::ReadOnly,
        ..Default::default()
    };
    let mut connection = masterdb::establish_connection(copy, &options)?;
    connection.transaction(|connection| read_snapshot(source, connection, read_grid))
}

fn find_database(path: &Path) -> Result<PathBuf> {
    let path = path.canonicalize()?;
    if path.is_file() {
        return Ok(path);
    }
    if !path.is_dir() {
        return Err(
            invalid("Choose a Rekordbox master.db file or an unpacked backup folder").into(),
        );
    }
    let mut found = None;
    for candidate in ["master.db", "rekordbox/master.db"] {
        match path.join(candidate).canonicalize() {
            Ok(candidate) if candidate.starts_with(&path) && candidate.is_file() => {
                if found.replace(candidate).is_some() {
                    return Err(invalid("This backup has multiple master.db files. Choose the database file to import.").into());
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    found.ok_or_else(|| invalid("No master.db was found in this unpacked backup folder").into())
}

fn check_sidecars(path: &Path) -> Result<()> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        match fs::symlink_metadata(sidecar) {
            Ok(_) => return Err(invalid("The Rekordbox database has a SQLite journal or WAL sidecar. Close Rekordbox or select an unpacked backup.").into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn read_snapshot(
    source: PathBuf,
    connection: &mut SqliteConnection,
    mut read_grid: impl FnMut(&str) -> Result<Option<GridAnchor>>,
) -> Result<CollectionImport> {
    let mut imported = CollectionImport {
        source,
        tracks: Vec::new(),
        rekordbox_metadata: Default::default(),
        playlists: Vec::new(),
        warnings: Vec::new(),
        omitted_warnings: 0,
        rekordbox: Default::default(),
    };
    let mut marks = read_cues(connection, &mut imported)?;
    let has_date = has_column(connection, "djmdContent", "StockDate")?;
    let has_plays = has_column(connection, "djmdContent", "DJPlayCount")?;
    let has_label =
        table_exists(connection, "djmdLabel")? && has_column(connection, "djmdContent", "LabelID")?;
    let date_added = if has_date { "c.StockDate" } else { "NULL" };
    let play_count = if has_plays { "c.DJPlayCount" } else { "NULL" };
    let (label, label_join) = if has_label {
        ("l.Name", "LEFT JOIN djmdLabel l ON l.ID = c.LabelID")
    } else {
        ("NULL", "")
    };
    let tracks = sql_query(format!(
        "SELECT CAST(c.ID AS TEXT) AS id, c.Title AS title, a.Name AS artist, b.Name AS album, g.Name AS genre,
           c.Commnt AS comment, k.ScaleName AS key_name, c.BPM AS bpm_hundredths, c.Rating AS rating,
           CAST(c.ColorID AS TEXT) AS color_id,
           c.FolderPath AS location, c.AnalysisDataPath AS analysis_path,
           {date_added} AS date_added, {label} AS label, {play_count} AS play_count
         FROM djmdContent c LEFT JOIN djmdArtist a ON a.ID = c.ArtistID
         LEFT JOIN djmdAlbum b ON b.ID = c.AlbumID LEFT JOIN djmdGenre g ON g.ID = c.GenreID
         LEFT JOIN djmdKey k ON k.ID = c.KeyID {label_join}
         WHERE coalesce(c.rb_local_deleted, 0) = 0 ORDER BY c.rowid"
    )).load::<TrackRow>(connection)?;
    for row in tracks {
        let id = row.id;
        if has_date || has_plays || has_label {
            let date_added = row
                .date_added
                .as_deref()
                .and_then(RekordboxTrackMetadata::date);
            if date_added.is_none() && row.date_added.as_ref().is_some_and(|date| !date.is_empty())
            {
                warn(
                    &mut imported,
                    &id,
                    "invalid_date_added",
                    "The stored track addition date could not be represented",
                );
            }
            imported.rekordbox_metadata.insert(
                id.clone(),
                RekordboxTrackMetadata {
                    source_has_date: has_date,
                    date_added,
                    label: row.label,
                    play_count: row.play_count.filter(|count| *count >= 0),
                },
            );
        }
        let (location, local_path) = media_path(row.location.unwrap_or_default());
        let grid = match row.analysis_path.as_deref().filter(|path| !path.is_empty()) {
            Some(path) => read_grid(path)?,
            None => None,
        };
        if grid.is_none() && row.analysis_path.is_some_and(|path| !path.is_empty()) {
            warn(
                &mut imported,
                &id,
                "beatgrid_unavailable",
                "Nearby analysis is missing or has no supported fixed grid",
            );
        }
        let key = row
            .key_name
            .as_deref()
            .and_then(crate::MusicalKey::parse_name);
        if key.is_none()
            && row
                .key_name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty())
        {
            warn(
                &mut imported,
                &id,
                "unsupported_musical_key",
                "The stored key could not be represented",
            );
        }
        imported.tracks.push((
            id.clone(),
            ImportedTrack {
                title: row.title,
                artist: row.artist,
                album: row.album,
                genre: row.genre,
                comment: row.comment,
                rating: row
                    .rating
                    .and_then(|rating| u8::try_from(rating).ok())
                    .filter(|rating| *rating <= 5),
                color: row
                    .color_id
                    .as_deref()
                    .and_then(|color| color.parse::<u8>().ok())
                    .and_then(TrackColor::from_device_id),
                key,
                average_bpm: row
                    .bpm_hundredths
                    .filter(|bpm| *bpm > 0)
                    .map(|bpm| f64::from(bpm) / 100.0),
                location,
                local_path,
                position_marks: marks.remove(&id).unwrap_or_default(),
                grid_anchors: grid.into_iter().collect::<Vec<GridAnchor>>(),
            },
        ));
    }
    read_playlists(connection, &mut imported, has_date)?;
    read_history(connection, &mut imported)?;
    Ok(imported)
}

fn media_path(location: String) -> (String, Option<PathBuf>) {
    let native = Path::new(&location);
    if native.is_absolute()
        && !location.contains('\0')
        && let Ok(url) = Url::from_file_path(native)
        && url.host_str().is_none()
    {
        return (url.into(), Some(native.to_owned()));
    }
    if let Some(url) = windows_file_url(&location) {
        return (url, None);
    }
    let local = local_file_path(&location);
    (location, local)
}

fn windows_file_url(location: &str) -> Option<String> {
    if !matches!(location.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
        || location.contains('\0')
    {
        return None;
    }
    let mut url = Url::parse("file:///").ok()?;
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend(location.split(['/', '\\']).filter(|part| !part.is_empty()));
    Some(url.into())
}

fn read_cues(
    connection: &mut SqliteConnection,
    imported: &mut CollectionImport,
) -> Result<HashMap<String, Vec<PositionMark>>> {
    let rows = sql_query(
        "SELECT CAST(ContentID AS TEXT) AS track_id, Kind AS kind, InMsec AS in_msec, OutMsec AS out_msec,
            ColorTableIndex AS color_index, Color AS color, ActiveLoop AS active_loop, Comment AS name
         FROM djmdCue WHERE coalesce(rb_local_deleted, 0) = 0 ORDER BY ContentID, InMsec, Kind, ID",
    ).load::<CueRow>(connection)?;
    let mut marks = HashMap::<String, Vec<PositionMark>>::new();
    for cue in rows {
        let id = cue.track_id.as_str();
        let Some(kind) = cue
            .kind
            .filter(|kind| (0..=HOT_CUE_COUNT as i32).contains(kind))
        else {
            warn(
                imported,
                id,
                "unsupported_position_mark",
                "Cue slot is outside the supported range",
            );
            continue;
        };
        let Some(start_us) = cue
            .in_msec
            .filter(|value| *value >= 0)
            .and_then(|value| value.checked_mul(1_000))
        else {
            warn(
                imported,
                id,
                "unsupported_position_mark",
                "Cue has an invalid start time",
            );
            continue;
        };
        let end_us = if let Some(out) = cue.out_msec.filter(|value| *value >= 0) {
            let Some(end) = out.checked_mul(1_000).filter(|end| *end > start_us) else {
                warn(
                    imported,
                    id,
                    "unsupported_position_mark",
                    "Loop has an invalid end time",
                );
                continue;
            };
            Some(end)
        } else {
            None
        };
        let slot = (kind != 0).then_some(i64::from(kind) - 1);
        let entries = marks.entry(cue.track_id.clone()).or_default();
        if slot.is_some() && entries.iter().any(|other| other.slot == slot) {
            warn(
                imported,
                id,
                "unsupported_position_mark",
                "A second cue occupies the same hot-cue slot",
            );
            continue;
        }
        let color_index = cue
            .color_index
            .filter(|index| *index > 0)
            .or(cue.color.filter(|color| *color > 0));
        let color = if slot.is_none() {
            color_index
                .and_then(|index| u8::try_from(index).ok())
                .and_then(CueColor::from_memory_index)
        } else {
            None
        };
        if color.is_none() && color_index.is_some() {
            warn(
                imported,
                id,
                "unsupported_cue_color",
                "Cue timing was imported without its native color",
            );
        }
        if cue.active_loop.is_some_and(|active| active != 0) {
            warn(
                imported,
                id,
                "unsupported_active_loop",
                "Loop was imported without automatic activation",
            );
        }
        entries.push(PositionMark {
            name: cue.name.unwrap_or_default(),
            kind: if end_us.is_some() {
                MarkKind::Loop
            } else {
                MarkKind::Cue
            },
            slot,
            start_us,
            end_us,
            color,
        });
    }
    Ok(marks)
}

fn read_playlists(
    connection: &mut SqliteConnection,
    imported: &mut CollectionImport,
    has_date: bool,
) -> Result<()> {
    let ids: HashSet<_> = imported.tracks.iter().map(|(id, _)| id.clone()).collect();
    let mut memberships = HashMap::<String, Vec<String>>::new();
    for entry in sql_query(
        "SELECT CAST(PlaylistID AS TEXT) AS playlist_id, CAST(ContentID AS TEXT) AS track_id
         FROM djmdSongPlaylist WHERE coalesce(rb_local_deleted, 0) = 0 ORDER BY PlaylistID, TrackNo, ID",
    ).load::<PlaylistEntry>(connection)? {
        if ids.contains(&entry.track_id) {
            memberships.entry(entry.playlist_id).or_default().push(entry.track_id);
        } else {
            warn(imported, &entry.track_id, "unavailable_playlist_entry", format!("Playlist {} references an absent track", entry.playlist_id));
        }
    }
    let mut children = HashMap::<String, Vec<PlaylistRow>>::new();
    let rules = if has_column(connection, "djmdPlaylist", "SmartList")? {
        "SmartList"
    } else {
        "NULL"
    };
    for row in sql_query(format!(
        "SELECT CAST(ID AS TEXT) AS id, CAST(ParentID AS TEXT) AS parent, Name AS name, Attribute AS kind, {rules} AS rules
         FROM djmdPlaylist WHERE coalesce(rb_local_deleted, 0) = 0 ORDER BY ParentID, Seq, ID",
    )).load::<PlaylistRow>(connection)? {
        children.entry(row.parent.clone()).or_default().push(row);
    }
    let mut visited_paths = HashSet::new();
    let mut stack: Vec<_> = children
        .remove("root")
        .unwrap_or_default()
        .into_iter()
        .rev()
        .map(|row| (Vec::<String>::new(), row))
        .collect();
    while let Some((mut path, row)) = stack.pop() {
        if row.name.is_empty() {
            return Err(invalid("A Rekordbox playlist or folder has an empty name").into());
        }
        path.push(row.name.clone());
        if !visited_paths.insert(path.clone()) {
            return Err(invalid(format!("Rekordbox playlist path {path:?} is ambiguous")).into());
        }
        match row.kind {
            1 => match children.remove(&row.id) {
                Some(nested) => {
                    stack.extend(nested.into_iter().rev().map(|child| (path.clone(), child)))
                }
                None => warn(imported, &row.id, "empty_playlist_folder", path.join(" › ")),
            },
            0 | 4 => {
                let entry_keys = memberships.remove(&row.id).unwrap_or_default();
                let smart_rules = (row.kind == 4)
                    .then(|| read_smart_rules(imported, &row, &path, entry_keys.len(), has_date))
                    .flatten();
                imported.playlists.push(CollectionPlaylist {
                    path,
                    entry_keys,
                    smart_rules,
                });
            }
            _ => warn(
                imported,
                &row.id,
                "unsupported_playlist_kind",
                path.join(" › "),
            ),
        }
    }
    for row in children.into_values().flatten() {
        warn(imported, &row.id, "disconnected_playlist", row.name);
    }
    Ok(())
}

fn has_column(connection: &mut SqliteConnection, table: &str, column: &str) -> Result<bool> {
    Ok(
        sql_query("SELECT 1 AS id FROM pragma_table_info(?) WHERE name = ? COLLATE NOCASE")
            .bind::<Text, _>(table)
            .bind::<Text, _>(column)
            .get_result::<super::sqlite::Id>(connection)
            .optional()?
            .is_some(),
    )
}

fn read_smart_rules(
    imported: &mut CollectionImport,
    row: &PlaylistRow,
    path: &[String],
    entries: usize,
    has_date: bool,
) -> Option<SmartPlaylistRules> {
    use RekordboxMigrationAction::{SmartPlaylistSnapshot, SmartPlaylistTranslated};
    let (rule_count, rules) = smart_rules::translate(row.rules.as_deref(), has_date);
    let (action, reason) = match &rules {
        Ok(_) => (SmartPlaylistTranslated, None),
        Err(reason) => {
            warn(
                imported,
                &row.id,
                "unsupported_smart_playlist_rules",
                format!("{} · {reason}", path.join(" › ")),
            );
            (SmartPlaylistSnapshot, Some(reason.clone()))
        }
    };
    imported.rekordbox.record(RekordboxMigrationItem {
        action,
        source_id: row.id.clone(),
        path: path.to_owned(),
        entries,
        rule_count,
        reason,
    });
    rules.ok()
}

fn read_history(connection: &mut SqliteConnection, imported: &mut CollectionImport) -> Result<()> {
    let has_lists = table_exists(connection, "djmdHistory")?;
    let has_entries = table_exists(connection, "djmdSongHistory")?;
    if !(has_lists && has_entries) {
        if has_lists || has_entries {
            warn(
                imported,
                "history",
                "history_unavailable",
                "The database history tables are incomplete",
            );
        }
        return Ok(());
    }
    let histories = sql_query(
        "SELECT CAST(ID AS TEXT) AS id, coalesce(CAST(ParentID AS TEXT), 'root') AS parent,
            coalesce(Name, '') AS name, Attribute AS kind, NULL AS rules
         FROM djmdHistory WHERE coalesce(rb_local_deleted, 0) = 0 ORDER BY Seq, ID",
    )
    .load::<PlaylistRow>(connection)?;
    if histories.is_empty() {
        return Ok(());
    }
    let mut entries = HashMap::<String, Vec<String>>::new();
    for row in sql_query(
        "SELECT CAST(HistoryID AS TEXT) AS playlist_id, CAST(ContentID AS TEXT) AS track_id
         FROM djmdSongHistory WHERE coalesce(rb_local_deleted, 0) = 0 ORDER BY HistoryID, TrackNo, ID",
    ).load::<PlaylistEntry>(connection)? {
        entries.entry(row.playlist_id).or_default().push(row.track_id);
    }
    let used_folders: HashSet<_> = imported
        .playlists
        .iter()
        .filter_map(|playlist| playlist.path.first().cloned())
        .collect();
    let folder = unused_history_name("Rekordbox History", &used_folders);
    let track_ids: HashSet<_> = imported.tracks.iter().map(|(id, _)| id.clone()).collect();
    let history_nodes: HashMap<_, _> = histories.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut children = HashMap::<&str, Vec<&PlaylistRow>>::new();
    for row in &histories {
        children.entry(&row.parent).or_default().push(row);
    }
    let mut visited = HashSet::new();
    let mut stack = history_children(&[folder], children.remove("root").unwrap_or_default());
    while let Some((path, row)) = stack.pop() {
        if !visited.insert(row.id.as_str()) {
            continue;
        }
        let mut plays = entries.remove(&row.id).unwrap_or_default();
        match row.kind {
            0 => {
                plays.retain(|id| {
                    if track_ids.contains(id) {
                        return true;
                    }
                    warn(
                        imported,
                        id,
                        "unavailable_history_entry",
                        format!("History {} references an absent track", path.join(" › ")),
                    );
                    false
                });
                imported.playlists.push(CollectionPlaylist {
                    path,
                    entry_keys: plays,
                    smart_rules: None,
                });
            }
            1 => {
                let nested = children.remove(row.id.as_str()).unwrap_or_default();
                if !plays.is_empty() || nested.is_empty() {
                    skipped_history(
                        imported,
                        row,
                        &history_nodes,
                        plays.len(),
                        RekordboxMigrationAction::SkippedHistoryFolder,
                        if plays.is_empty() {
                            "The history folder has no child lists"
                        } else {
                            "The source attached track entries directly to a history folder"
                        },
                    );
                }
                stack.extend(history_children(&path, nested));
            }
            _ => skipped_history(
                imported,
                row,
                &history_nodes,
                plays.len(),
                RekordboxMigrationAction::SkippedHistoryType,
                &format!("Unsupported native history type {}", row.kind),
            ),
        }
    }
    for row in histories
        .iter()
        .filter(|row| !visited.contains(row.id.as_str()))
    {
        let plays = entries.remove(&row.id).unwrap_or_default();
        skipped_history(
            imported,
            row,
            &history_nodes,
            plays.len(),
            RekordboxMigrationAction::SkippedDisconnectedHistory,
            "The parent history folder is missing, unsupported, or cyclic",
        );
    }
    let mut orphaned: Vec<_> = entries.into_keys().collect();
    orphaned.sort_unstable();
    for id in orphaned {
        warn(
            imported,
            &id,
            "unavailable_history_list",
            "Skipped plays referencing an absent history list",
        );
    }
    Ok(())
}

fn history_children<'a>(
    parent: &[String],
    rows: Vec<&'a PlaylistRow>,
) -> Vec<(Vec<String>, &'a PlaylistRow)> {
    let mut names = HashSet::new();
    let mut items: Vec<_> = rows
        .into_iter()
        .map(|row| {
            let label = if row.name.trim().is_empty() {
                "History"
            } else {
                &row.name
            };
            let name = unused_history_name(label, &names);
            names.insert(name.clone());
            let mut path = parent.to_owned();
            path.push(name);
            (path, row)
        })
        .collect();
    items.reverse();
    items
}

fn skipped_history(
    imported: &mut CollectionImport,
    row: &PlaylistRow,
    nodes: &HashMap<&str, &PlaylistRow>,
    entries: usize,
    action: RekordboxMigrationAction,
    reason: &str,
) {
    let path = history_path(row, nodes);
    warn(
        imported,
        &row.id,
        "unsupported_history_shape",
        format!("{} · {reason}", path.join(" › ")),
    );
    imported.rekordbox.record(RekordboxMigrationItem {
        action,
        source_id: row.id.clone(),
        path,
        entries,
        rule_count: None,
        reason: Some(reason.to_owned()),
    });
}

fn history_path<'a>(row: &'a PlaylistRow, nodes: &HashMap<&str, &'a PlaylistRow>) -> Vec<String> {
    let mut path = Vec::new();
    let mut visited = HashSet::new();
    let mut next = Some(row);
    while let Some(row) = next.filter(|row| visited.insert(row.id.as_str())) {
        path.push(if row.name.trim().is_empty() {
            row.id.clone()
        } else {
            row.name.clone()
        });
        next = nodes.get(row.parent.as_str()).copied();
    }
    path.reverse();
    path
}

fn unused_history_name(name: &str, used: &HashSet<String>) -> String {
    let mut candidate = name.to_owned();
    let mut number = 2;
    while used.contains(&candidate) {
        candidate = format!("{name} ({number})");
        number += 1;
    }
    candidate
}

fn warn(imported: &mut CollectionImport, id: &str, kind: &'static str, detail: impl Into<String>) {
    if imported.warnings.len() < MAX_MIGRATION_WARNINGS {
        imported.warnings.push(ImportWarning {
            track_key: id.to_owned(),
            kind,
            detail: detail.into(),
        });
    } else {
        imported.omitted_warnings += 1;
    }
}
