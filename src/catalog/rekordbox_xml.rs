use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use url::Url;

use super::{
    GridAnchor, ImportWarning, ImportedTrack, PlaylistImport, PositionMark, Result, invalid,
};

#[derive(Deserialize)]
enum Document {
    #[serde(rename = "DJ_PLAYLISTS")]
    DjPlaylists(CollectionExport),
}

#[derive(Deserialize)]
struct CollectionExport {
    #[serde(rename = "COLLECTION")]
    collection: Collection,
    #[serde(rename = "PLAYLISTS")]
    playlists: Playlists,
}

#[derive(Deserialize)]
struct Collection {
    #[serde(rename = "TRACK", default)]
    tracks: Vec<XmlTrack>,
}

#[derive(Deserialize)]
struct Playlists {
    #[serde(rename = "NODE")]
    root: Node,
}

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "@Name")]
    name: String,
    #[serde(rename = "@Type")]
    node_type: String,
    #[serde(rename = "@KeyType")]
    key_type: Option<String>,
    #[serde(rename = "NODE", default)]
    children: Vec<Node>,
    #[serde(rename = "TRACK", default)]
    entries: Vec<Key>,
}

#[derive(Deserialize)]
struct Key {
    #[serde(rename = "@Key")]
    value: String,
}

#[derive(Deserialize)]
struct XmlTrack {
    #[serde(rename = "@TrackID")]
    id: Option<String>,
    #[serde(rename = "@Location")]
    location: Option<String>,
    #[serde(rename = "@Name")]
    title: Option<String>,
    #[serde(rename = "@Artist")]
    artist: Option<String>,
    #[serde(rename = "@Album")]
    album: Option<String>,
    #[serde(rename = "$value", default)]
    preparation: Vec<Preparation>,
}

#[derive(Deserialize)]
enum Preparation {
    #[serde(rename = "POSITION_MARK")]
    Mark(XmlMark),
    #[serde(rename = "TEMPO")]
    Grid(XmlGrid),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct XmlMark {
    #[serde(rename = "@Name", default)]
    name: String,
    #[serde(rename = "@Type")]
    kind: Option<String>,
    #[serde(rename = "@Num")]
    slot: Option<String>,
    #[serde(rename = "@Start")]
    start: Option<String>,
    #[serde(rename = "@End")]
    end: Option<String>,
}

#[derive(Deserialize)]
struct XmlGrid {
    #[serde(rename = "@Inizio")]
    start: Option<String>,
    #[serde(rename = "@Bpm")]
    bpm: Option<String>,
    #[serde(rename = "@Metro")]
    meter: Option<String>,
    #[serde(rename = "@Battito")]
    beat: Option<String>,
}

fn read_document(path: &Path) -> Result<CollectionExport> {
    let file = File::open(path)?;
    let mut reader = quick_xml::reader::NsReader::from_reader(BufReader::new(file));
    reader.config_mut().trim_text(true);
    let mut xml = quick_xml::de::Deserializer::buffering(reader);
    let Document::DjPlaylists(collection) = Document::deserialize(&mut xml)
        .map_err(|error| invalid(format!("Rekordbox XML {}: {error}", path.display())))?;
    if !xml.is_empty() {
        return Err(invalid("Unexpected content after the Rekordbox XML document").into());
    }
    Ok(collection)
}

pub(super) fn read_playlist(path: &Path, playlist_path: &[String]) -> Result<PlaylistImport> {
    let source = path.canonicalize()?;
    let document = read_document(&source)?;
    let node = select_playlist(&document.playlists.root, playlist_path)?;
    let by_id = match node.key_type.as_deref() {
        Some("0") => true,
        Some("1") => false,
        _ => {
            return Err(invalid(format!(
                "Playlist {playlist_path:?} has an unsupported KeyType"
            ))
            .into());
        }
    };
    let mut by_key = HashMap::new();
    for track in &document.collection.tracks {
        let key = if by_id { &track.id } else { &track.location };
        if let Some(key) = key.as_deref() {
            by_key
                .entry(key)
                .and_modify(|found| *found = None)
                .or_insert(Some(track));
        }
    }

    let mut imported = PlaylistImport {
        source,
        path: playlist_path.to_vec(),
        entry_keys: Vec::with_capacity(node.entries.len()),
        tracks: HashMap::new(),
        warnings: Vec::new(),
    };
    let mut selected = HashMap::new();
    for entry in &node.entries {
        let track = match by_key.get(entry.value.as_str()) {
            Some(Some(track)) => *track,
            Some(None) => {
                return Err(invalid(format!(
                    "Playlist {playlist_path:?} has an ambiguous track reference {:?}",
                    entry.value
                ))
                .into());
            }
            None => {
                return Err(invalid(format!(
                    "Playlist {playlist_path:?} refers to missing track {:?}",
                    entry.value
                ))
                .into());
            }
        };
        let id = track
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid(format!("Track at {:?} has no TrackID", entry.value)))?;
        match selected.insert(id, track) {
            Some(previous) if !std::ptr::eq(previous, track) => {
                return Err(invalid(format!(
                    "Playlist {playlist_path:?} has duplicate TrackID {id}"
                ))
                .into());
            }
            Some(_) => {}
            None => {
                let track = import_track(track, id, &mut imported.warnings)?;
                imported.tracks.insert(id.to_owned(), track);
            }
        }
        imported.entry_keys.push(id.to_owned());
    }
    Ok(imported)
}

fn select_playlist<'a>(root: &'a Node, path: &[String]) -> Result<&'a Node> {
    if path.is_empty() {
        return Err(invalid("Supply a Rekordbox playlist name").into());
    }
    let mut node = root;
    for part in path {
        let mut matches = node.children.iter().filter(|child| &child.name == part);
        node = matches
            .next()
            .filter(|_| node.node_type == "0")
            .ok_or_else(|| invalid(format!("Rekordbox playlist {path:?} was not found")))?;
        if matches.next().is_some() {
            return Err(invalid(format!("Rekordbox playlist path {path:?} is ambiguous")).into());
        }
    }
    if node.node_type != "1" {
        return Err(invalid(format!("Rekordbox path {path:?} refers to a folder")).into());
    }
    Ok(node)
}

fn import_track(
    track: &XmlTrack,
    id: &str,
    warnings: &mut Vec<ImportWarning>,
) -> Result<ImportedTrack> {
    let location = track.location.clone().unwrap_or_default();
    let local_path = local_file_path(&location);
    let media_warning = match &local_path {
        Some(path) if !path.is_file() => Some("missing_media"),
        None => Some("unavailable_media"),
        Some(_) => None,
    };
    if let Some(kind) = media_warning {
        warnings.push(ImportWarning {
            track_key: id.to_owned(),
            kind,
            detail: location.clone(),
        });
    }
    let mut imported = ImportedTrack {
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        location,
        local_path,
        position_marks: Vec::new(),
        grid_anchors: Vec::new(),
    };
    for datum in &track.preparation {
        match datum {
            Preparation::Mark(mark) => {
                if let Some(mark) = read_mark(mark, id, warnings)? {
                    imported.position_marks.push(mark);
                }
            }
            Preparation::Grid(grid) => imported.grid_anchors.push(read_grid(grid, id)?),
            Preparation::Other => {}
        }
    }
    Ok(imported)
}

fn local_file_path(location: &str) -> Option<PathBuf> {
    let (scheme, rest) = location.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("file")
        || !rest.contains('/')
        || location.chars().any(char::is_control)
    {
        return None;
    }
    if location.split('%').skip(1).any(|part| {
        !part
            .as_bytes()
            .get(..2)
            .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
    }) {
        return None;
    }
    let url = Url::parse(location).ok()?;
    if url.host_str().is_some_and(|host| host != "localhost")
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let path = url.to_file_path().ok()?;
    (!path.as_os_str().as_encoded_bytes().contains(&0)).then_some(path)
}

fn field<T: std::str::FromStr>(id: &str, name: &str, value: Option<&str>) -> Result<T> {
    value
        .and_then(|value| value.parse::<T>().ok())
        .ok_or_else(|| bad_field(id, name, value).into())
}

fn bad_field(id: &str, name: &str, value: Option<&str>) -> std::io::Error {
    invalid(format!(
        "Track {id} has invalid {name}: {}",
        value.unwrap_or("(missing)")
    ))
}

fn timestamp(id: &str, name: &str, value: Option<&str>) -> Result<i64> {
    let micros = (field::<f64>(id, name, value)? * 1_000_000.0).round();
    if !micros.is_finite() || micros < i64::MIN as f64 || micros >= i64::MAX as f64 {
        return Err(bad_field(id, name, value).into());
    }
    Ok(micros as i64)
}

fn read_mark(
    mark: &XmlMark,
    id: &str,
    warnings: &mut Vec<ImportWarning>,
) -> Result<Option<PositionMark>> {
    let kind = match field::<i32>(id, "POSITION_MARK Type", mark.kind.as_deref())? {
        0 => "cue",
        4 => "loop",
        other => {
            warnings.push(ImportWarning {
                track_key: id.to_owned(),
                kind: "unsupported_position_mark",
                detail: format!("Type {other} ({})", mark.name),
            });
            return Ok(None);
        }
    };
    let slot = field::<i32>(id, "POSITION_MARK Num", mark.slot.as_deref())?;
    if slot < -1 {
        return Err(bad_field(id, "POSITION_MARK Num", mark.slot.as_deref()).into());
    }
    let start_us = timestamp(id, "POSITION_MARK Start", mark.start.as_deref())?;
    if start_us < 0 {
        return Err(bad_field(id, "POSITION_MARK Start", mark.start.as_deref()).into());
    }
    let end_us = if kind == "loop" {
        let end = timestamp(id, "POSITION_MARK End", mark.end.as_deref())?;
        if end <= start_us {
            return Err(bad_field(id, "POSITION_MARK End", mark.end.as_deref()).into());
        }
        Some(end)
    } else {
        None
    };
    Ok(Some(PositionMark {
        name: mark.name.clone(),
        kind,
        slot: (slot >= 0).then_some(i64::from(slot)),
        start_us,
        end_us,
    }))
}

fn read_grid(grid: &XmlGrid, id: &str) -> Result<GridAnchor> {
    let start_us = timestamp(id, "TEMPO Inizio", grid.start.as_deref())?;
    let bpm = field::<f64>(id, "TEMPO Bpm", grid.bpm.as_deref())?;
    if !bpm.is_finite() || bpm <= 0.0 {
        return Err(bad_field(id, "TEMPO Bpm", grid.bpm.as_deref()).into());
    }
    let meter_value = grid.meter.as_deref();
    let Some((upper, lower)) = meter_value.and_then(|meter| meter.split_once('/')) else {
        return Err(bad_field(id, "TEMPO Metro", meter_value).into());
    };
    let upper: u32 = field(id, "TEMPO Metro", Some(upper.trim()))?;
    let lower: u32 = field(id, "TEMPO Metro", Some(lower.trim()))?;
    if upper == 0 || lower == 0 {
        return Err(bad_field(id, "TEMPO Metro", meter_value).into());
    }
    let beat: u32 = field(id, "TEMPO Battito", grid.beat.as_deref())?;
    if !(1..=upper).contains(&beat) {
        return Err(bad_field(id, "TEMPO Battito", grid.beat.as_deref()).into());
    }
    Ok(GridAnchor {
        start_us,
        bpm,
        meter: grid.meter.clone().unwrap_or_default(),
        beat: i64::from(beat),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/rekordbox-playlist.xml");

    fn playlist_path(parts: &[&str]) -> Vec<String> {
        parts.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn preserves_playlist_order_media_and_preparation() {
        let directory = tempfile::tempdir().unwrap();
        let audio = directory.path().join("Élan %20.wav");
        let mut wav = hound::WavWriter::create(
            &audio,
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
        let xml = directory.path().join("collection.xml");
        let directory_url = url::Url::from_directory_path(directory.path()).unwrap();
        std::fs::write(
            &xml,
            FIXTURE.replace("@MEDIA@", directory_url.path().trim_matches('/')),
        )
        .unwrap();

        let imported = read_playlist(&xml, &playlist_path(&["Test & Sets", "A/B"])).unwrap();
        assert_eq!(imported.entry_keys, ["42", "7", "42"]);
        let track = &imported.tracks["42"];
        assert_eq!(track.title.as_deref(), Some("Élan & Friends"));
        assert_eq!(track.artist.as_deref(), Some("Mina"));
        assert_eq!(track.album.as_deref(), Some("Night Set"));
        assert_eq!(track.local_path.as_deref(), Some(audio.as_path()));
        assert!(track.location.ends_with("%C3%89lan%20%2520.wav"));
        assert_eq!(track.position_marks.len(), 4);
        assert_eq!(track.position_marks[0].start_us, 1_250_000);
        assert_eq!(track.position_marks[0].slot, Some(0));
        assert_eq!(track.position_marks[1].slot, None);
        assert_eq!(track.position_marks[2].end_us, Some(4_500_000));
        assert_eq!(track.position_marks[3].slot, Some(7));
        assert_eq!(track.grid_anchors.len(), 2);
        assert_eq!(track.grid_anchors[1].bpm, 124.5);
        assert_eq!(track.grid_anchors[1].meter, "3/4");
        assert_eq!(track.grid_anchors[1].beat, 2);
        assert!(
            imported
                .warnings
                .iter()
                .any(|warning| warning.track_key == "7" && warning.kind == "missing_media")
        );
        assert!(imported.warnings.iter().any(
            |warning| warning.track_key == "42" && warning.kind == "unsupported_position_mark"
        ));

        let other = read_playlist(&xml, &playlist_path(&["Other", "A/B"])).unwrap();
        assert_eq!(other.entry_keys, ["42", "9"]);
        assert!(other.tracks["9"].local_path.is_none());
        assert!(
            other
                .warnings
                .iter()
                .any(|warning| warning.track_key == "9" && warning.kind == "unavailable_media")
        );
        let empty = read_playlist(&xml, &playlist_path(&["Test & Sets", "Empty"])).unwrap();
        assert!(empty.entry_keys.is_empty());
    }

    #[test]
    fn reports_invalid_selected_input() {
        let directory = tempfile::tempdir().unwrap();
        let xml = directory.path().join("collection.xml");
        let path = playlist_path(&["Test & Sets", "A/B"]);
        for (before, after, message) in [
            ("Name=\"Other\"", "Name=\"Test &amp; Sets\"", "ambiguous"),
            ("Key=\"7\"", "Key=\"70\"", "70"),
            ("Start=\"1.250\"", "Start=\"NaN\"", "Start"),
            ("End=\"4.5\"", "End=\"2\"", "End"),
            ("Battito=\"2\"", "Battito=\"0\"", "Battito"),
            ("</DJ_PLAYLISTS>", "", "XML"),
        ] {
            std::fs::write(&xml, FIXTURE.replace(before, after)).unwrap();
            let error = read_playlist(&xml, &path).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
    }
}
