use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use diesel::{SqliteConnection, prelude::*};
use rbox::{
    DeviceLibrary, OneLibrary, Track,
    core::enums::PlaylistType,
    db::{ConnectionOptions, Model, OpenMode},
    devlib::models::DevPlaylist,
    onelib::{models::Playlist, schema::playlist_content},
};

use crate::UsbLibraryFormat;

use super::{Result, invalid, read_fingerprint};

pub(crate) const DEVICE_DATABASE: &str = "rekordbox/export.pdb";
pub(crate) const EXTENDED_DATABASE: &str = "rekordbox/exportExt.pdb";
pub(crate) const ONE_LIBRARY_DATABASE: &str = "rekordbox/exportLibrary.db";

pub(crate) fn database_path(format: UsbLibraryFormat) -> &'static str {
    match format {
        UsbLibraryFormat::DeviceLibrary => DEVICE_DATABASE,
        UsbLibraryFormat::OneLibrary => ONE_LIBRARY_DATABASE,
    }
}

pub(crate) struct OneLibraryReader {
    copy: PathBuf,
    pub(crate) connection: SqliteConnection,
}

impl OneLibraryReader {
    fn open(copy: PathBuf) -> Result<Self> {
        let connection = rbox::onelib::establish_connection(&copy, &read_only_options())?;
        Ok(Self { copy, connection })
    }

    pub(crate) fn tracks(&self, ids: Option<&[i64]>) -> Result<Vec<Track>> {
        let library = OneLibrary::from_path_with_open_options(&self.copy, &read_only_options())?;
        Ok(match ids {
            Some(ids) => library.get_tracks_by_ids(ids)?,
            None => library.get_tracks()?,
        })
    }
}

fn read_only_options() -> ConnectionOptions {
    ConnectionOptions {
        open_mode: OpenMode::ReadOnly,
        ..ConnectionOptions::default()
    }
}

pub(crate) fn check_one_library_sidecars(source: &Path) -> io::Result<()> {
    let name = source
        .file_name()
        .ok_or_else(|| invalid("Missing OneLibrary filename"))?;
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sibling = name.to_os_string();
        sibling.push(suffix);
        match source.with_file_name(sibling).symlink_metadata() {
            Ok(_) => {
                return Err(invalid(
                    "Safely eject the USB from Rekordbox before reading OneLibrary",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Open SQLCipher read-only on a local copy of the exact reviewed database.
pub(crate) fn with_one_library<T>(
    source: &Path,
    expected: &[u8; 32],
    operation: impl FnOnce(&mut OneLibraryReader) -> Result<T>,
) -> Result<T> {
    check_one_library_sidecars(source)?;
    if !source.symlink_metadata()?.is_file() {
        return Err(invalid("Expected a regular OneLibrary file").into());
    }
    let scratch = tempfile::tempdir()?;
    let copy = scratch.path().join("exportLibrary.db");
    fs::copy(source, &copy)?;
    check_one_library_sidecars(source)?;
    if &read_fingerprint(&copy)? != expected {
        return Err(invalid("OneLibrary changed while copying. Browse the USB again.").into());
    }
    let result = operation(&mut OneLibraryReader::open(copy)?)?;
    check_one_library_sidecars(source)?;
    Ok(result)
}

pub(crate) enum LibraryReader<'a> {
    Device(&'a mut DeviceLibrary),
    OneLibrary(&'a mut OneLibraryReader),
}

/// Use the caller's USB snapshot. DeviceSQL checks its source file while reading;
/// callers also check their reviewed tree or generation before accepting the result.
pub(crate) fn with_library<T>(
    source: &Path,
    format: UsbLibraryFormat,
    expected: &[u8; 32],
    operation: impl FnOnce(LibraryReader<'_>) -> Result<T>,
) -> Result<T> {
    match format {
        UsbLibraryFormat::DeviceLibrary => operation(LibraryReader::Device(
            &mut DeviceLibrary::from_paths(source, None)?,
        )),
        UsbLibraryFormat::OneLibrary => with_one_library(source, expected, |library| {
            operation(LibraryReader::OneLibrary(library))
        }),
    }
}

impl LibraryReader<'_> {
    pub(crate) fn tracks(&mut self, ids: Option<&[i64]>) -> Result<Vec<Track>> {
        Ok(match self {
            Self::Device(library) => match ids {
                Some(ids) => library.get_tracks_by_ids(ids)?,
                None => library.get_tracks()?,
            },
            Self::OneLibrary(library) => library.tracks(ids)?,
        })
    }

    pub(crate) fn playlists(&mut self) -> Result<Vec<PlaylistNode>> {
        Ok(match self {
            Self::Device(library) => library
                .get_playlists()?
                .into_iter()
                .map(PlaylistNode::from)
                .collect(),
            Self::OneLibrary(library) => Playlist::all(&mut library.connection)?
                .into_iter()
                .map(PlaylistNode::from)
                .collect(),
        })
    }

    /// Read (playlist ID, track ID) occurrences in playback order.
    pub(crate) fn entries(&mut self, playlist: Option<i64>) -> Result<Vec<(i64, i64)>> {
        Ok(match self {
            Self::Device(library) => {
                let entries = match playlist {
                    Some(id) => library.get_playlist_entries(id)?,
                    None => {
                        let mut entries = library.get_playlist_associations()?;
                        // Ties retain physical order, exactly as in the single-playlist reader.
                        entries.sort_by_key(|entry| (entry.playlist_id, entry.seq));
                        entries
                    }
                };
                entries
                    .into_iter()
                    .map(|entry| (entry.playlist_id, entry.content_id))
                    .collect()
            }
            Self::OneLibrary(library) => {
                let mut query = playlist_content::table
                    .select((playlist_content::playlist_id, playlist_content::content_id))
                    .order((
                        playlist_content::playlist_id,
                        playlist_content::seq,
                        playlist_content::content_id,
                    ))
                    .into_boxed();
                if let Some(id) = playlist {
                    query = query.filter(playlist_content::playlist_id.eq(id));
                }
                query.load(&mut library.connection)?
            }
        })
    }
}

pub(crate) struct PlaylistNode {
    pub(crate) id: i64,
    parent: i64,
    name: String,
    attribute: PlaylistType,
    image_id: Option<i64>,
}

impl PlaylistNode {
    pub(crate) fn is_folder(&self) -> bool {
        self.attribute == PlaylistType::Folder
    }

    pub(crate) fn same_metadata(&self, other: &Self) -> bool {
        self.parent == other.parent
            && self.name == other.name
            && self.attribute == other.attribute
            && self.image_id == other.image_id
    }
}

impl From<DevPlaylist> for PlaylistNode {
    fn from(node: DevPlaylist) -> Self {
        Self {
            id: node.id,
            parent: node.parent_id,
            name: node.name,
            attribute: node.attribute,
            image_id: None,
        }
    }
}

impl From<Playlist> for PlaylistNode {
    fn from(node: Playlist) -> Self {
        Self {
            id: node.id,
            parent: node.parent_id,
            name: node.name,
            attribute: node.attribute,
            image_id: node.image_id,
        }
    }
}

pub(crate) fn playlist_paths(
    nodes: impl IntoIterator<Item = PlaylistNode>,
) -> Result<Vec<(i64, Vec<String>)>> {
    let mut by_id = BTreeMap::new();
    for node in nodes {
        if node.id == 0 || by_id.insert(node.id, node).is_some() {
            return Err("Invalid or duplicate USB playlist ID".into());
        }
    }
    let mut playlists = Vec::new();
    for (&id, node) in &by_id {
        let mut seen = BTreeSet::from([id]);
        let mut path = vec![node.name.clone()];
        let mut parent = node.parent;
        while parent != 0 {
            let node = by_id
                .get(&parent)
                .filter(|node| node.is_folder())
                .ok_or("USB playlist has an invalid parent folder")?;
            if !seen.insert(parent) {
                return Err("USB playlist folders contain a cycle".into());
            }
            path.push(node.name.clone());
            parent = node.parent;
        }
        if !node.is_folder() {
            path.reverse();
            playlists.push((id, path));
        }
    }
    playlists.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(playlists)
}
