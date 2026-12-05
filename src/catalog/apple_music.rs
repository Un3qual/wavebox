use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
};

use roxmltree::{Document, Node, ParsingOptions};
use serde::Serialize;

use super::{
    ImportedTrack, Result, invalid,
    migration::{CollectionImport, CollectionImportReport, CollectionPlaylist, write_collection},
    rekordbox_xml::local_file_path,
};

#[derive(Debug, Serialize)]
pub struct AppleMusicImportReport {
    pub collection: CollectionImportReport,
    /// Streaming, subscription, and other entries without a local file URL.
    pub nonlocal_tracks: usize,
    /// Local video and protected audio entries.
    pub unsupported_tracks: usize,
    /// Playlist references without an imported track, including repeated references.
    pub skipped_entries: usize,
}

/// Import a Music or iTunes library or playlist XML export and keep its media in place.
pub fn import_apple_music_xml(source: &Path, catalog: &Path) -> Result<AppleMusicImportReport> {
    let source = source.canonicalize()?;
    let xml = fs::read_to_string(&source)?;
    let document = Document::parse_with_options(
        &xml,
        ParsingOptions {
            // Music exports declare Apple's external plist DTD. roxmltree does not fetch it.
            allow_dtd: true,
            ..ParsingOptions::default()
        },
    )
    .map_err(|error| invalid(format!("Apple Music XML: {error}")))?;
    let plist = document.root_element();
    if !plist.has_tag_name("plist") {
        return Err(invalid("Expected a Music or iTunes plist export").into());
    }
    let contents = plist
        .first_element_child()
        .ok_or_else(|| invalid("Apple Music plist is empty"))?;
    let root = Dict::read(contents)?;
    let mut imported = CollectionImport {
        source,
        tracks: Vec::new(),
        rekordbox_metadata: Default::default(),
        playlists: Vec::new(),
        warnings: Vec::new(),
        omitted_warnings: 0,
        rekordbox: Default::default(),
    };
    let track_nodes = root
        .get("Tracks")
        .ok_or_else(|| invalid("Apple Music plist is missing Tracks"))?;
    let mut ids = HashMap::new();
    let mut identities = HashSet::new();
    let mut nonlocal_tracks = 0;
    let mut unsupported_tracks = 0;
    for (id, node) in Dict::read(track_nodes)?.0 {
        let id = id.parse::<u64>()?;
        let track = Dict::read(node)?;
        let location = track.text("Location").unwrap_or_default();
        let path = local_file_path(location).filter(|_| {
            !track.flag("Apple Music")
                && track
                    .text("Track Type")
                    .is_none_or(|kind| kind.eq_ignore_ascii_case("File"))
        });
        let Some(path) = path else {
            nonlocal_tracks += 1;
            continue;
        };
        if track.flag("Has Video")
            || track.flag("Movie")
            || track.flag("TV Show")
            || path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("m4p"))
        {
            unsupported_tracks += 1;
            continue;
        }
        let key = track
            .text("Persistent ID")
            .filter(|key| !key.is_empty())
            .map_or_else(|| format!("id:{id}"), |key| format!("persistent:{key}"));
        if ids.insert(id, key.clone()).is_some() || !identities.insert(key.clone()) {
            return Err(invalid("Apple Music plist contains duplicate track identities").into());
        }
        let rating = track
            .integer("Rating")
            .filter(|rating| *rating <= 100)
            .map(|rating| ((rating + 10) / 20) as u8);
        let average_bpm = track
            .integer("BPM")
            .filter(|bpm| *bpm != 0)
            .map(|bpm| bpm as f64);
        imported.tracks.push((
            key,
            ImportedTrack {
                title: track.text("Name").map(str::to_owned),
                artist: track.text("Artist").map(str::to_owned),
                album: track.text("Album").map(str::to_owned),
                genre: track.text("Genre").map(str::to_owned),
                comment: track.text("Comments").map(str::to_owned),
                rating,
                color: None,
                key: None,
                average_bpm,
                location: location.to_owned(),
                local_path: Some(path),
                position_marks: Vec::new(),
                grid_anchors: Vec::new(),
            },
        ));
    }
    let mut skipped_entries = 0;
    if let Some(playlists) = root.get("Playlists") {
        imported.playlists = read_playlists(playlists, &ids, &mut skipped_entries)?;
    }
    Ok(AppleMusicImportReport {
        collection: write_collection(imported, catalog)?,
        nonlocal_tracks,
        unsupported_tracks,
        skipped_entries,
    })
}

type XmlNode<'a> = Node<'a, 'a>;

struct Dict<'a>(Vec<(&'a str, XmlNode<'a>)>);

impl<'a> Dict<'a> {
    fn read(node: XmlNode<'a>) -> Result<Self> {
        if !node.has_tag_name("dict") {
            return Err(invalid("Expected an Apple Music plist dictionary").into());
        }
        let mut nodes = node.children().filter(Node::is_element);
        let mut entries = Vec::new();
        while let Some(key) = nodes.next() {
            let key = key
                .text()
                .filter(|_| key.has_tag_name("key"))
                .ok_or_else(|| invalid("Expected an Apple Music plist dictionary key"))?;
            let value = nodes
                .next()
                .filter(|value| !value.has_tag_name("key"))
                .ok_or_else(|| invalid("Apple Music plist dictionary key has no value"))?;
            entries.push((key, value));
        }
        Ok(Self(entries))
    }

    fn get(&self, key: &str) -> Option<XmlNode<'a>> {
        self.0
            .iter()
            .rev()
            .find_map(|&(name, value)| (name == key).then_some(value))
    }

    fn text(&self, key: &str) -> Option<&'a str> {
        self.get(key)
            .filter(|node| node.has_tag_name("string"))?
            .text()
    }

    fn integer(&self, key: &str) -> Option<u64> {
        self.get(key)
            .filter(|node| node.has_tag_name("integer"))?
            .text()?
            .trim()
            .parse()
            .ok()
    }

    fn flag(&self, key: &str) -> bool {
        self.get(key).is_some_and(|node| node.has_tag_name("true"))
    }
}

fn array(node: XmlNode<'_>) -> Result<impl Iterator<Item = XmlNode<'_>>> {
    if !node.has_tag_name("array") {
        return Err(invalid("Expected an Apple Music plist array").into());
    }
    Ok(node.children().filter(Node::is_element))
}

fn read_playlists(
    nodes: XmlNode<'_>,
    ids: &HashMap<u64, String>,
    skipped_entries: &mut usize,
) -> Result<Vec<CollectionPlaylist>> {
    struct Playlist {
        name: String,
        folder: bool,
        parent: Option<usize>,
        entry_keys: Vec<String>,
    }

    let mut dictionaries = Vec::new();
    let mut folders = HashMap::new();
    for node in array(nodes)? {
        let playlist = Dict::read(node)?;
        if playlist.flag("Master") || playlist.integer("Distinguished Kind").unwrap_or(0) != 0 {
            continue;
        }
        if playlist.flag("Folder")
            && let Some(id) = playlist.text("Playlist Persistent ID")
            && folders.insert(id, dictionaries.len()).is_some()
        {
            return Err(invalid("Apple Music plist contains duplicate playlist folder IDs").into());
        }
        dictionaries.push(playlist);
    }
    let mut playlists = Vec::with_capacity(dictionaries.len());
    let mut sibling_names = HashSet::new();
    for playlist in dictionaries {
        let parent = playlist
            .text("Parent Persistent ID")
            .and_then(|id| folders.get(id))
            .copied();
        let name = playlist.text("Name").unwrap_or("Untitled Playlist");
        let mut unique = name.to_owned();
        let mut suffix = 2;
        while !sibling_names.insert((parent, unique.clone())) {
            unique = format!("{name} ({suffix})");
            suffix += 1;
        }
        let folder = playlist.flag("Folder");
        let mut entry_keys = Vec::new();
        if !folder && let Some(items) = playlist.get("Playlist Items") {
            for item in array(items)? {
                let id = Dict::read(item)?.integer("Track ID");
                if let Some(key) = id.and_then(|id| ids.get(&id)) {
                    entry_keys.push(key.clone());
                } else {
                    *skipped_entries += 1;
                }
            }
        }
        playlists.push(Playlist {
            name: unique,
            folder,
            parent,
            entry_keys,
        });
    }

    let mut imported = Vec::new();
    for (index, playlist) in playlists.iter().enumerate() {
        let mut seen = HashSet::from([index]);
        let mut path = vec![playlist.name.clone()];
        let mut parent = playlist.parent;
        while let Some(index) = parent {
            if !seen.insert(index) {
                return Err(invalid("Apple Music playlist folders form a cycle").into());
            }
            let folder = &playlists[index];
            path.push(folder.name.clone());
            parent = folder.parent;
        }
        if !playlist.folder {
            path.reverse();
            imported.push(CollectionPlaylist {
                smart_rules: None,
                path,
                entry_keys: playlist.entry_keys.clone(),
            });
        }
    }
    Ok(imported)
}
