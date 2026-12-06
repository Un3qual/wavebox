use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use roxmltree::{Document, Node};
use url::Url;

use super::{
    GridAnchor, ImportWarning, ImportedTrack, MarkKind, PositionMark, Result, invalid,
    migration::{
        CollectionImport, CollectionPlaylist, MAX_MIGRATION_WARNINGS, RekordboxTrackMetadata,
    },
};

type XmlNode<'a> = Node<'a, 'a>;
type TrackIndex<'a> = HashMap<&'a str, Option<XmlNode<'a>>>;

fn read_document<'a>(text: &'a str, path: &Path) -> Result<Document<'a>> {
    let document = Document::parse(text)
        .map_err(|error| invalid(format!("Rekordbox XML {}: {error}", path.display())))?;
    if !document.root_element().has_tag_name("DJ_PLAYLISTS") {
        return Err(invalid("Expected a DJ_PLAYLISTS root in Rekordbox XML").into());
    }
    Ok(document)
}

fn children<'a, 'n>(
    node: XmlNode<'a>,
    tag: &'n str,
) -> impl Iterator<Item = XmlNode<'a>> + use<'a, 'n> {
    node.children().filter(move |node| node.has_tag_name(tag))
}

fn required_child<'a>(node: XmlNode<'a>, tag: &str) -> Result<XmlNode<'a>> {
    let mut nodes = children(node, tag);
    let child = nodes
        .next()
        .ok_or_else(|| invalid(format!("Rekordbox XML is missing {tag}")))?;
    if nodes.next().is_some() {
        return Err(invalid(format!("Rekordbox XML contains more than one {tag}")).into());
    }
    Ok(child)
}

fn playlist_root<'a>(document: &'a Document<'_>) -> Result<XmlNode<'a>> {
    required_child(
        required_child(document.root_element(), "PLAYLISTS")?,
        "NODE",
    )
}

fn playlist_nodes(root: XmlNode<'_>) -> impl Iterator<Item = (Vec<String>, XmlNode<'_>)> {
    root.descendants()
        .filter(move |node| {
            *node != root && node.has_tag_name("NODE") && node.attribute("Type") == Some("1")
        })
        .filter_map(move |node| {
            let mut path = vec![node.attribute("Name")?.to_owned()];
            for folder in node
                .ancestors()
                .skip(1)
                .take_while(|folder| *folder != root)
            {
                if !folder.has_tag_name("NODE") || folder.attribute("Type") != Some("0") {
                    return None;
                }
                path.push(folder.attribute("Name")?.to_owned());
            }
            path.reverse();
            Some((path, node))
        })
}

pub(super) fn playlist_paths(path: &Path) -> Result<Vec<Vec<String>>> {
    let text = fs::read_to_string(path)?;
    let document = read_document(&text, path)?;
    if children(document.root_element(), "PLAYLISTS")
        .next()
        .is_none()
    {
        required_child(document.root_element(), "COLLECTION")?;
        return Ok(Vec::new());
    }
    Ok(playlist_nodes(playlist_root(&document)?)
        .map(|(path, _)| path)
        .collect())
}

fn track_index<'a>(collection: XmlNode<'a>, attribute: &str) -> TrackIndex<'a> {
    let mut index = HashMap::new();
    for track in children(collection, "TRACK") {
        if let Some(key) = track.attribute(attribute) {
            index
                .entry(key)
                .and_modify(|found| *found = None)
                .or_insert(Some(track));
        }
    }
    index
}

pub(super) fn read_import(path: &Path, selected: Option<&[String]>) -> Result<CollectionImport> {
    let source = path.canonicalize()?;
    let text = fs::read_to_string(&source)?;
    let document = read_document(&text, &source)?;
    let collection = required_child(document.root_element(), "COLLECTION")?;
    let by_id = track_index(collection, "TrackID");
    let mut imported = CollectionImport::new(source);
    if selected.is_none() {
        imported.tracks.reserve(by_id.len());
        for node in children(collection, "TRACK") {
            let id = node
                .attribute("TrackID")
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid("A track in the collection has no TrackID"))?;
            if matches!(by_id.get(id), Some(None)) {
                return Err(invalid(format!("Collection has duplicate TrackID {id}")).into());
            }
            import_track(&mut imported, node, id, true)?;
        }
    }
    let (single, root) = match selected {
        Some(path) => {
            let node = select_playlist(playlist_root(&document)?, path)?;
            (Some((path.to_vec(), node)), None)
        }
        None if children(document.root_element(), "PLAYLISTS")
            .next()
            .is_some() =>
        {
            (None, Some(playlist_root(&document)?))
        }
        None => (None, None),
    };
    let mut paths = HashSet::new();
    let mut by_location = None;
    for (path, node) in single
        .into_iter()
        .chain(root.into_iter().flat_map(playlist_nodes))
    {
        if selected.is_none() && !paths.insert(path.clone()) {
            return Err(invalid(format!("Rekordbox playlist path {path:?} is ambiguous")).into());
        }
        let by_key = match node.attribute("KeyType") {
            Some("0") => &by_id,
            Some("1") => by_location.get_or_insert_with(|| track_index(collection, "Location")),
            _ => {
                return Err(
                    invalid(format!("Playlist {path:?} has an unsupported KeyType")).into(),
                );
            }
        };
        let entries = resolve_entries(node, &path, &by_id, by_key)?;
        if selected.is_some() {
            let mut seen = HashSet::new();
            for &(id, track) in &entries {
                if seen.insert(id) {
                    import_track(&mut imported, track, id, false)?;
                }
            }
        }
        imported.playlists.push(CollectionPlaylist {
            smart_rules: None,
            path,
            entry_keys: entries.into_iter().map(|(id, _)| id.to_owned()).collect(),
        });
    }
    Ok(imported)
}

fn resolve_entries<'a>(
    node: XmlNode<'a>,
    path: &[String],
    by_id: &TrackIndex<'a>,
    by_key: &TrackIndex<'a>,
) -> Result<Vec<(&'a str, XmlNode<'a>)>> {
    children(node, "TRACK")
        .map(|entry| {
            let key = entry
                .attribute("Key")
                .ok_or_else(|| invalid(format!("A track in playlist {path:?} has no Key")))?;
            let track = by_key
                .get(key)
                .ok_or_else(|| {
                    invalid(format!("Playlist {path:?} refers to missing track {key:?}"))
                })?
                .ok_or_else(|| {
                    invalid(format!(
                        "Playlist {path:?} has an ambiguous track reference {key:?}"
                    ))
                })?;
            let id = track
                .attribute("TrackID")
                .filter(|id| !id.is_empty())
                .ok_or_else(|| invalid(format!("Track at {key:?} has no TrackID")))?;
            if matches!(by_id.get(id), Some(None)) {
                return Err(
                    invalid(format!("Playlist {path:?} has duplicate TrackID {id}")).into(),
                );
            }
            Ok((id, track))
        })
        .collect()
}

fn select_playlist<'a>(mut node: XmlNode<'a>, path: &[String]) -> Result<XmlNode<'a>> {
    if path.is_empty() {
        return Err(invalid("Supply a Rekordbox playlist name").into());
    }
    for part in path {
        let mut matches =
            children(node, "NODE").filter(|child| child.attribute("Name") == Some(part.as_str()));
        node = matches
            .next()
            .filter(|_| node.attribute("Type") == Some("0"))
            .ok_or_else(|| invalid(format!("Rekordbox playlist {path:?} was not found")))?;
        if matches.next().is_some() {
            return Err(invalid(format!("Rekordbox playlist path {path:?} is ambiguous")).into());
        }
    }
    if node.attribute("Type") != Some("1") {
        return Err(invalid(format!("Rekordbox path {path:?} refers to a folder")).into());
    }
    Ok(node)
}

fn import_track(
    imported: &mut CollectionImport,
    track: XmlNode<'_>,
    id: &str,
    whole_collection: bool,
) -> Result<()> {
    let location = track.attribute("Location").unwrap_or_default().to_owned();
    let local_path = local_file_path(&location);
    if !whole_collection {
        let media_warning = match &local_path {
            Some(path) if !path.is_file() => Some("missing_media"),
            None => Some("unavailable_media"),
            Some(_) => None,
        };
        if let Some(kind) = media_warning {
            imported.warnings.push(ImportWarning {
                track_key: id.to_owned(),
                kind,
                detail: location.clone(),
            });
        }
    }
    let mut parsed = ImportedTrack {
        title: track.attribute("Name").map(str::to_owned),
        artist: track.attribute("Artist").map(str::to_owned),
        album: track.attribute("Album").map(str::to_owned),
        genre: track.attribute("Genre").map(str::to_owned),
        comment: track.attribute("Comments").map(str::to_owned),
        rating: track
            .attribute("Rating")
            .and_then(|rating| rating.parse::<u8>().ok())
            .filter(|rating| rating % 51 == 0)
            .map(|rating| rating / 51),
        color: track
            .attribute("Colour")
            .and_then(super::TrackColor::from_xml),
        key: track
            .attribute("Tonality")
            .and_then(crate::MusicalKey::parse_name),
        average_bpm: decimal(id, "AverageBpm", track.attribute("AverageBpm"))
            .ok()
            .filter(|bpm| bpm.is_finite() && *bpm > 0.0),
        location,
        local_path,
        position_marks: Vec::new(),
        grid_anchors: Vec::new(),
    };
    for mark in children(track, "POSITION_MARK") {
        if let Some(mark) = read_mark(mark, id, &mut imported.warnings)? {
            parsed.position_marks.push(mark);
        }
    }
    for grid in children(track, "TEMPO") {
        parsed.grid_anchors.push(read_grid(grid, id)?);
    }
    if whole_collection {
        imported.omitted_warnings += imported
            .warnings
            .len()
            .saturating_sub(MAX_MIGRATION_WARNINGS);
        imported.warnings.truncate(MAX_MIGRATION_WARNINGS);
        let date_added = track
            .attribute("DateAdded")
            .and_then(RekordboxTrackMetadata::date);
        let label = track.attribute("Label").map(str::to_owned);
        let play_count = track
            .attribute("PlayCount")
            .and_then(|value| value.parse::<i32>().ok())
            .filter(|value| *value >= 0);
        if date_added.is_some() || label.is_some() || play_count.is_some() {
            imported.rekordbox_metadata.insert(
                id.to_owned(),
                RekordboxTrackMetadata {
                    source_has_date: date_added.is_some(),
                    date_added,
                    label,
                    play_count,
                },
            );
        }
    }
    imported.tracks.push((id.to_owned(), parsed));
    Ok(())
}

pub(super) fn local_file_path(location: &str) -> Option<PathBuf> {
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

fn decimal(id: &str, name: &str, value: Option<&str>) -> Result<f64> {
    if let Some(value) = value.filter(|value| value.contains(',')) {
        return value
            .replace(',', ".")
            .parse()
            .map_err(|_| bad_field(id, name, Some(value)).into());
    }
    field(id, name, value)
}

fn timestamp(id: &str, name: &str, value: Option<&str>) -> Result<i64> {
    let micros = (decimal(id, name, value)? * 1_000_000.0).round();
    if !micros.is_finite() || micros < i64::MIN as f64 || micros >= i64::MAX as f64 {
        return Err(bad_field(id, name, value).into());
    }
    Ok(micros as i64)
}

fn read_mark(
    mark: XmlNode<'_>,
    id: &str,
    warnings: &mut Vec<ImportWarning>,
) -> Result<Option<PositionMark>> {
    let kind = match field::<i32>(id, "POSITION_MARK Type", mark.attribute("Type"))? {
        0 => MarkKind::Cue,
        4 => MarkKind::Loop,
        other => {
            warnings.push(ImportWarning {
                track_key: id.to_owned(),
                kind: "unsupported_position_mark",
                detail: format!(
                    "Type {other} ({})",
                    mark.attribute("Name").unwrap_or_default()
                ),
            });
            return Ok(None);
        }
    };
    let slot = field::<i32>(id, "POSITION_MARK Num", mark.attribute("Num"))?;
    if slot < -1 {
        return Err(bad_field(id, "POSITION_MARK Num", mark.attribute("Num")).into());
    }
    let start_us = timestamp(id, "POSITION_MARK Start", mark.attribute("Start"))?;
    if start_us < 0 {
        return Err(bad_field(id, "POSITION_MARK Start", mark.attribute("Start")).into());
    }
    let end_us = if kind == MarkKind::Loop {
        let end = timestamp(id, "POSITION_MARK End", mark.attribute("End"))?;
        if end <= start_us {
            return Err(bad_field(id, "POSITION_MARK End", mark.attribute("End")).into());
        }
        Some(end)
    } else {
        None
    };
    Ok(Some(PositionMark {
        name: mark.attribute("Name").unwrap_or_default().to_owned(),
        kind,
        slot: (slot >= 0).then_some(i64::from(slot)),
        start_us,
        end_us,
        color: None,
    }))
}

fn read_grid(grid: XmlNode<'_>, id: &str) -> Result<GridAnchor> {
    let start_us = timestamp(id, "TEMPO Inizio", grid.attribute("Inizio"))?;
    let bpm = decimal(id, "TEMPO Bpm", grid.attribute("Bpm"))?;
    if !bpm.is_finite() || bpm <= 0.0 {
        return Err(bad_field(id, "TEMPO Bpm", grid.attribute("Bpm")).into());
    }
    let meter_value = grid.attribute("Metro");
    let Some((upper, lower)) = meter_value.and_then(|meter| meter.split_once('/')) else {
        return Err(bad_field(id, "TEMPO Metro", meter_value).into());
    };
    let upper: u32 = field(id, "TEMPO Metro", Some(upper.trim()))?;
    let lower: u32 = field(id, "TEMPO Metro", Some(lower.trim()))?;
    if upper == 0 || lower == 0 {
        return Err(bad_field(id, "TEMPO Metro", meter_value).into());
    }
    let beat: u32 = field(id, "TEMPO Battito", grid.attribute("Battito"))?;
    if !(1..=upper).contains(&beat) {
        return Err(bad_field(id, "TEMPO Battito", grid.attribute("Battito")).into());
    }
    Ok(GridAnchor {
        start_us,
        bpm,
        meter: meter_value.unwrap_or_default().to_owned(),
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

    fn track<'a>(imported: &'a CollectionImport, id: &str) -> &'a ImportedTrack {
        &imported.tracks.iter().find(|(key, _)| key == id).unwrap().1
    }

    #[test]
    fn preserves_playlist_order_media_and_preparation() {
        let directory = tempfile::tempdir().unwrap();
        let audio = directory.path().join("Élan %20.wav");
        crate::test_audio::write_wav(&audio, 1, 44_100, [1_i16]).unwrap();
        let xml = directory.path().join("collection.xml");
        let directory_url = url::Url::from_directory_path(directory.path()).unwrap();
        std::fs::write(
            &xml,
            FIXTURE.replace("@MEDIA@", directory_url.path().trim_matches('/')),
        )
        .unwrap();

        let imported = read_import(&xml, Some(&playlist_path(&["Test & Sets", "A/B"]))).unwrap();
        assert_eq!(imported.playlists[0].entry_keys, ["42", "7", "42"]);
        let elan = track(&imported, "42");
        assert_eq!(elan.title.as_deref(), Some("Élan & Friends"));
        assert_eq!(elan.artist.as_deref(), Some("Mina"));
        assert_eq!(elan.album.as_deref(), Some("Night Set"));
        assert_eq!(elan.local_path.as_deref(), Some(audio.as_path()));
        assert!(elan.location.ends_with("%C3%89lan%20%2520.wav"));
        assert_eq!(elan.position_marks.len(), 4);
        assert_eq!(elan.position_marks[0].start_us, 1_250_000);
        assert_eq!(elan.position_marks[0].slot, Some(0));
        assert_eq!(elan.position_marks[1].slot, None);
        assert_eq!(elan.position_marks[2].end_us, Some(4_500_000));
        assert_eq!(elan.position_marks[3].slot, Some(7));
        assert_eq!(elan.grid_anchors.len(), 2);
        assert_eq!(elan.grid_anchors[1].bpm, 124.5);
        assert_eq!(elan.grid_anchors[1].meter, "3/4");
        assert_eq!(elan.grid_anchors[1].beat, 2);
        assert!(
            imported
                .warnings
                .iter()
                .any(|warning| warning.track_key == "7" && warning.kind == "missing_media")
        );
        assert!(imported.warnings.iter().any(
            |warning| warning.track_key == "42" && warning.kind == "unsupported_position_mark"
        ));

        let other = read_import(&xml, Some(&playlist_path(&["Other", "A/B"]))).unwrap();
        assert_eq!(other.playlists[0].entry_keys, ["42", "9"]);
        assert!(track(&other, "9").local_path.is_none());
        assert!(
            other
                .warnings
                .iter()
                .any(|warning| warning.track_key == "9" && warning.kind == "unavailable_media")
        );
        let empty = read_import(&xml, Some(&playlist_path(&["Test & Sets", "Empty"]))).unwrap();
        assert!(empty.playlists[0].entry_keys.is_empty());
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
            ("</DJ_PLAYLISTS>", "</DJ_PLAYLISTS><EXTRA/>", "XML"),
            (
                "Name=\"rekordbox\"",
                "Name=\"rekordbox\" Name=\"duplicate\"",
                "XML",
            ),
            ("Name=\"rekordbox\"", "Name=unquoted", "XML"),
            (
                "</DJ_PLAYLISTS>",
                "</DJ_PLAYLISTS><?xml version=\"1.0\"?>",
                "XML",
            ),
        ] {
            std::fs::write(&xml, FIXTURE.replace(before, after)).unwrap();
            let error = read_import(&xml, Some(&path)).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn reads_decimal_commas_without_aliasing_ids_in_location_playlists() {
        let directory = tempfile::tempdir().unwrap();
        let xml = directory.path().join("collection.xml");
        let path = playlist_path(&["Other", "A/B"]);
        let localized = FIXTURE.replace("1.250", "1,250").replace("124.5", "124,5");
        std::fs::write(&xml, &localized).unwrap();
        let imported = read_import(&xml, Some(&path)).unwrap();
        let elan = track(&imported, "42");
        assert_eq!(elan.position_marks[0].start_us, 1_250_000);
        assert_eq!(elan.grid_anchors[1].bpm, 124.5);
        std::fs::write(&xml, localized.replace("TrackID=\"7\"", "TrackID=\"42\"")).unwrap();
        assert!(
            read_import(&xml, Some(&path))
                .unwrap_err()
                .to_string()
                .contains("duplicate TrackID 42")
        );
    }
}
