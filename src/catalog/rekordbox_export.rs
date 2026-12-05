use std::{
    borrow::Cow,
    collections::HashMap,
    io::{self, BufWriter, Write},
    path::Path,
};

use diesel::{Connection, SqliteConnection};
use quick_xml::{
    Writer,
    events::{BytesDecl, BytesEnd, BytesStart, Event},
};
use url::Url;

use super::{
    CatalogTrack, GridAnchor, HOT_CUE_COUNT, MarkKind, PositionMark, Result, TrackPreparation,
    invalid,
    native::native_folders_in,
    preparation::read_preparation,
    rekordbox_xml::local_file_path,
    sqlite::{
        catalog_playlists_in, catalog_tracks_in, check_catalog, open_read_only, playlist_tracks_in,
    },
};

/// Counts for the published Rekordbox XML file and values requiring attention.
#[derive(Debug, Default)]
pub struct RekordboxExportReport {
    pub tracks: usize,
    pub playlists: usize,
    /// Tracks with a local link that currently points to a missing file.
    pub missing_media: usize,
    /// Tracks retained in the collection without a local file URL.
    pub unavailable_media: usize,
    /// Smart Playlists written with their current membership as ordinary playlists.
    pub smart_playlists: usize,
    /// Playlist name conflicts resolved by adding numeric suffixes.
    pub renamed_playlists: usize,
    pub omitted_marks: usize,
    pub omitted_grid_anchors: usize,
    /// Cue colors have no field in the published XML format.
    pub omitted_cue_colors: usize,
    /// Active Censor regions are outside the published XML format.
    pub omitted_censor_regions: usize,
    /// Attribute values containing characters prohibited by XML 1.0.
    pub replaced_text_fields: usize,
}

/// Export the effective Wavebox collection, with links to the original audio files.
/// Wavebox-specific data such as My Tags and analysis locks are outside the XML format.
/// An existing destination is preserved even if another writer creates it during export.
pub fn export_rekordbox_collection(
    catalog: &Path,
    destination: &Path,
) -> Result<RekordboxExportReport> {
    let destination = std::path::absolute(destination)?;
    let directory = destination
        .parent()
        .ok_or_else(|| invalid("The destination has no parent directory"))?;
    let mut connection = open_read_only(catalog)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    let mut file = BufWriter::new(staged.as_file_mut());
    let mut xml = Writer::new_with_indent(&mut file, b' ', 2);
    let report = connection.transaction(|connection| write_snapshot(connection, &mut xml))?;
    writeln!(file)?;
    file.flush()?;
    drop(file);
    staged.as_file().sync_all()?;
    staged.persist_noclobber(&destination).map_err(|failure| {
        if failure.error.kind() == io::ErrorKind::AlreadyExists {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", destination.display()),
            )
        } else {
            failure.error
        }
    })?;
    Ok(report)
}

fn write_snapshot(
    connection: &mut SqliteConnection,
    xml: &mut Writer<impl Write>,
) -> Result<RekordboxExportReport> {
    let version = check_catalog(connection)?;
    let tracks = catalog_tracks_in(connection, version)?;
    let entries = i32::try_from(tracks.len())?.to_string();
    let mut report = RekordboxExportReport {
        tracks: tracks.len(),
        ..Default::default()
    };
    let mut track_ids = HashMap::with_capacity(tracks.len());
    xml.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    xml.write_event(Event::Start(
        BytesStart::new("DJ_PLAYLISTS").with_attributes([("Version", "1.0.0")]),
    ))?;
    xml.write_event(Event::Empty(BytesStart::new("PRODUCT").with_attributes([
        ("Name", "Wavebox"),
        ("Version", env!("CARGO_PKG_VERSION")),
        ("Company", "Wavebox"),
    ])))?;
    xml.write_event(Event::Start(
        BytesStart::new("COLLECTION").with_attributes([("Entries", entries.as_str())]),
    ))?;
    for (index, track) in tracks.iter().enumerate() {
        let id = i32::try_from(index + 1)?;
        track_ids.insert(track.id, id);
        let preparation = read_preparation(connection, track.id, version)?;
        report.omitted_censor_regions += preparation.censor_regions.len();
        write_track(xml, track, id, &preparation, &mut report)?;
    }
    xml.write_event(Event::End(BytesEnd::new("COLLECTION")))?;

    let mut tree = PlaylistTree::new();
    for playlist in catalog_playlists_in(connection)?
        .into_iter()
        .filter(|playlist| !playlist.is_collection())
    {
        let (name, parents) = playlist
            .path
            .split_last()
            .ok_or_else(|| invalid("Missing playlist name"))?;
        let ids: Vec<_> = if let Some(rules) = &playlist.smart_rules {
            report.smart_playlists += 1;
            let matcher = rules.matcher();
            tracks
                .iter()
                .filter(|track| matcher.matches_catalog_track(track))
                .map(|track| track.id)
                .collect()
        } else {
            playlist_tracks_in(connection, playlist.id, version)?
                .into_iter()
                .map(|track| track.id)
                .collect()
        };
        let entries = ids
            .into_iter()
            .map(|id| {
                track_ids
                    .get(&id)
                    .copied()
                    .ok_or_else(|| invalid(format!("Missing playlist track {id}")))
            })
            .collect::<io::Result<_>>()?;
        let parent = tree.ensure_folder(parents, &mut report);
        let name = xml_text(name, &mut report).into_owned();
        let name = tree.available_name(parent, name, &mut report);
        tree.add(parent, name, PlaylistContents::Tracks(entries));
        report.playlists += 1;
    }
    for folder in native_folders_in(connection)? {
        tree.ensure_folder(&folder, &mut report);
    }
    xml.write_event(Event::Start(BytesStart::new("PLAYLISTS")))?;
    tree.write(xml)?;
    xml.write_event(Event::End(BytesEnd::new("PLAYLISTS")))?;
    xml.write_event(Event::End(BytesEnd::new("DJ_PLAYLISTS")))?;
    Ok(report)
}

fn write_track(
    xml: &mut Writer<impl Write>,
    track: &CatalogTrack,
    id: i32,
    preparation: &TrackPreparation,
    report: &mut RekordboxExportReport,
) -> Result<()> {
    let mut element = BytesStart::new("TRACK");
    element.push_attribute(("TrackID", id.to_string().as_str()));
    for (name, value) in [
        ("Name", &track.title),
        ("Artist", &track.artist),
        ("Album", &track.album),
        ("Genre", &track.genre),
        ("Label", &track.label),
        ("Comments", &track.comment),
        ("DateAdded", &track.date_added),
    ] {
        if let Some(value) = value {
            element.push_attribute((name, xml_text(value, report)));
        }
    }
    if let Some(plays) = track.play_count {
        element.push_attribute(("PlayCount", plays.to_string().as_str()));
    }
    if let Some(stars) = track.rating.filter(|v| (0..=5).contains(v)) {
        element.push_attribute(("Rating", (stars * 51).to_string().as_str()));
    }
    if let Some(color) = track.color() {
        element.push_attribute(("Colour", format!("0x{:06X}", color.device_rgb()).as_str()));
    }
    if let Some(bpm) = track.bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0) {
        element.push_attribute(("AverageBpm", bpm.to_string().as_str()));
    }
    if let Some(key) = track.key_code.and_then(crate::MusicalKey::from_code) {
        let notes = [
            "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
        ];
        let code = key.code() as usize;
        let suffix = if code < 12 { "" } else { "m" };
        element.push_attribute(("Tonality", format!("{}{suffix}", notes[code % 12]).as_str()));
    }
    let fallback = track
        .local_path
        .is_none()
        .then(|| local_file_path(&track.location))
        .flatten();
    let media = track
        .local_path
        .as_deref()
        .map(Path::new)
        .or(fallback.as_deref());
    let link = media.and_then(|path| {
        let url = Url::from_file_path(path).ok()?;
        (url.host_str().is_none() && local_file_path(url.as_str()).is_some()).then_some((path, url))
    });
    if let Some((path, url)) = link {
        element.push_attribute((
            "Location",
            format!("file://localhost{}", url.path()).as_str(),
        ));
        match path.metadata() {
            Ok(metadata) if metadata.is_file() => {
                if let Ok(size) = i64::try_from(metadata.len()) {
                    element.push_attribute(("Size", size.to_string().as_str()));
                }
            }
            _ => report.missing_media += 1,
        }
    } else {
        report.unavailable_media += 1;
        element.push_attribute(("Location", ""));
    }
    xml.write_event(Event::Start(element))?;
    for anchor in &preparation.grid {
        write_grid(xml, anchor, report)?;
    }
    let mut slots = [false; HOT_CUE_COUNT];
    for mark in &preparation.marks {
        write_mark(xml, mark, &mut slots, report)?;
    }
    xml.write_event(Event::End(BytesEnd::new("TRACK")))?;
    Ok(())
}

fn write_mark(
    xml: &mut Writer<impl Write>,
    mark: &PositionMark,
    slots: &mut [bool; HOT_CUE_COUNT],
    report: &mut RekordboxExportReport,
) -> io::Result<()> {
    if mark.start_us < 0
        || matches!(mark.kind, MarkKind::Loop) && mark.end_us.is_none_or(|end| end <= mark.start_us)
    {
        report.omitted_marks += 1;
        return Ok(());
    }
    if let Some(slot) = mark.slot {
        let Some(used) = usize::try_from(slot)
            .ok()
            .and_then(|slot| slots.get_mut(slot))
        else {
            report.omitted_marks += 1;
            return Ok(());
        };
        if std::mem::replace(used, true) {
            report.omitted_marks += 1;
            return Ok(());
        }
    }
    let kind = match mark.kind {
        MarkKind::Cue => "0",
        MarkKind::Loop => "4",
    };
    let mut element = BytesStart::new("POSITION_MARK");
    element.push_attribute(("Name", xml_text(&mark.name, report)));
    element.push_attribute(("Type", kind));
    element.push_attribute(("Start", seconds(mark.start_us).as_str()));
    element.push_attribute(("Num", mark.slot.unwrap_or(-1).to_string().as_str()));
    if let Some(end) = mark.end_us {
        element.push_attribute(("End", seconds(end).as_str()));
    }
    report.omitted_cue_colors += usize::from(mark.color.is_some());
    xml.write_event(Event::Empty(element))
}

fn write_grid(
    xml: &mut Writer<impl Write>,
    anchor: &GridAnchor,
    report: &mut RekordboxExportReport,
) -> io::Result<()> {
    let valid_meter = anchor.meter.split_once('/').is_some_and(|(upper, lower)| {
        let upper = upper.trim().parse::<u32>().unwrap_or(0);
        let lower = lower.trim().parse::<u32>().unwrap_or(0);
        lower > 0 && (1..=i64::from(upper)).contains(&anchor.beat)
    });
    if !valid_meter
        || i32::try_from(anchor.beat).is_err()
        || !anchor.bpm.is_finite()
        || anchor.bpm <= 0.0
    {
        report.omitted_grid_anchors += 1;
        return Ok(());
    }
    xml.write_event(Event::Empty(BytesStart::new("TEMPO").with_attributes([
        ("Inizio", seconds(anchor.start_us).as_str()),
        ("Bpm", anchor.bpm.to_string().as_str()),
        ("Metro", anchor.meter.as_str()),
        ("Battito", anchor.beat.to_string().as_str()),
    ])))
}

fn seconds(micros: i64) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let micros = micros.unsigned_abs();
    let whole = micros / 1_000_000;
    let fraction = micros % 1_000_000;
    format!("{sign}{whole}.{fraction:06}")
}

fn xml_text<'a>(value: &'a str, report: &mut RekordboxExportReport) -> Cow<'a, str> {
    let valid = |ch| matches!(ch, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}');
    if value.chars().all(valid) {
        return Cow::Borrowed(value);
    }
    report.replaced_text_fields += 1;
    Cow::Owned(
        value
            .chars()
            .map(|ch| if valid(ch) { ch } else { '\u{fffd}' })
            .collect(),
    )
}

struct PlaylistTree {
    nodes: Vec<(String, PlaylistContents)>,
    names: HashMap<(usize, String), usize>,
}

enum PlaylistContents {
    Folder(Vec<usize>),
    Tracks(Vec<i32>),
}

impl PlaylistTree {
    fn new() -> Self {
        Self {
            nodes: vec![("ROOT".into(), PlaylistContents::Folder(Vec::new()))],
            names: HashMap::new(),
        }
    }

    fn add(&mut self, parent: usize, name: String, contents: PlaylistContents) -> usize {
        let index = self.nodes.len();
        if let PlaylistContents::Folder(children) = &mut self.nodes[parent].1 {
            children.push(index);
        }
        self.names.insert((parent, name.clone()), index);
        self.nodes.push((name, contents));
        index
    }

    fn ensure_folder(&mut self, path: &[String], report: &mut RekordboxExportReport) -> usize {
        let mut parent = 0;
        for folder in path {
            let name = xml_text(folder, report).into_owned();
            let key = (parent, name.clone());
            if let Some(&index) = self.names.get(&key) {
                if matches!(self.nodes[index].1, PlaylistContents::Folder(_)) {
                    parent = index;
                    continue;
                }
                let renamed = self.available_name(parent, name.clone(), report);
                self.names.insert((parent, renamed.clone()), index);
                self.nodes[index].0 = renamed;
            }
            parent = self.add(parent, name, PlaylistContents::Folder(Vec::new()));
        }
        parent
    }

    fn available_name(
        &self,
        parent: usize,
        name: String,
        report: &mut RekordboxExportReport,
    ) -> String {
        if !self.names.contains_key(&(parent, name.clone())) {
            return name;
        }
        report.renamed_playlists += 1;
        for suffix in 2.. {
            let candidate = format!("{name} ({suffix})");
            if !self.names.contains_key(&(parent, candidate.clone())) {
                return candidate;
            }
        }
        unreachable!("An unbounded suffix sequence always produces a new name")
    }

    fn write(&self, xml: &mut Writer<impl Write>) -> Result<()> {
        let mut children = vec![[0].as_slice().iter()];
        while let Some(batch) = children.last_mut() {
            let Some(&index) = batch.next() else {
                children.pop();
                if !children.is_empty() {
                    xml.write_event(Event::End(BytesEnd::new("NODE")))?;
                }
                continue;
            };
            let (name, contents) = &self.nodes[index];
            match contents {
                PlaylistContents::Folder(nested) => {
                    xml.write_event(Event::Start(BytesStart::new("NODE").with_attributes([
                        ("Type", "0"),
                        ("Name", name.as_str()),
                        ("Count", i32::try_from(nested.len())?.to_string().as_str()),
                    ])))?;
                    children.push(nested.iter());
                }
                PlaylistContents::Tracks(entries) => {
                    xml.write_event(Event::Start(BytesStart::new("NODE").with_attributes([
                        ("Type", "1"),
                        ("Name", name.as_str()),
                        ("KeyType", "0"),
                        (
                            "Entries",
                            i32::try_from(entries.len())?.to_string().as_str(),
                        ),
                    ])))?;
                    for id in entries {
                        xml.write_event(Event::Empty(
                            BytesStart::new("TRACK")
                                .with_attributes([("Key", id.to_string().as_str())]),
                        ))?;
                    }
                    xml.write_event(Event::End(BytesEnd::new("NODE")))?;
                }
            }
        }
        Ok(())
    }
}
