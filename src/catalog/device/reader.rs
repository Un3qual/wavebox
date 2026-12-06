use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    path::Path,
};

use diesel::{SqliteConnection, prelude::*};
use rbox::{
    DeviceLibrary, Track,
    core::enums::{HistoryType, PlaylistType},
    db::{Model, ModelRelations},
    devlib::models::DevPlaylist,
    onelib::{
        models::{Content, Cue, History, HistoryContent, Playlist},
        schema::{cue, playlist_content},
    },
};

use crate::UsbLibraryFormat;

use super::{HOT_CUE_COUNT, MarkKind, PositionMark, Result};
use crate::catalog::database_snapshot::{check_sidecars, read_only_options, with_database_copy};

pub(crate) const DEVICE_DATABASE: &str = "rekordbox/export.pdb";
pub(crate) const EXTENDED_DATABASE: &str = "rekordbox/exportExt.pdb";
pub(crate) const ONE_LIBRARY_DATABASE: &str = "rekordbox/exportLibrary.db";

pub(crate) fn database_path(format: UsbLibraryFormat) -> &'static str {
    match format {
        UsbLibraryFormat::DeviceLibrary => DEVICE_DATABASE,
        UsbLibraryFormat::OneLibrary => ONE_LIBRARY_DATABASE,
    }
}

const SIDECAR_ERROR: &str = "Safely eject the USB from Rekordbox before reading OneLibrary";

pub(crate) fn check_one_library_sidecars(source: &Path) -> io::Result<()> {
    check_sidecars(source, SIDECAR_ERROR)
}

/// Open SQLCipher read-only on a local copy of the exact reviewed database.
pub(crate) fn with_one_library<T>(
    source: &Path,
    expected: &[u8; 32],
    operation: impl FnOnce(&mut SqliteConnection) -> Result<T>,
) -> Result<T> {
    let result = with_database_copy(
        source,
        Some(*expected),
        SIDECAR_ERROR,
        "OneLibrary changed while copying. Browse the USB again.",
        |copy| {
            operation(&mut rbox::onelib::establish_connection(
                copy,
                &read_only_options(),
            )?)
        },
    )?;
    check_one_library_sidecars(source)?;
    Ok(result)
}

pub(crate) enum LibraryReader<'a> {
    Device(&'a mut DeviceLibrary),
    OneLibrary(&'a mut SqliteConnection),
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
        match self {
            Self::Device(library) => Ok(match ids {
                Some(ids) => library.get_tracks_by_ids(ids)?,
                None => library.get_tracks()?,
            }),
            Self::OneLibrary(connection) => {
                let tracks = if let Some(ids) = ids {
                    let mut ids = ids.to_vec();
                    ids.sort_unstable();
                    ids.dedup();
                    let mut rows = Vec::new();
                    for chunk in ids.chunks(500) {
                        rows.extend(Content::by_ids(connection, chunk)?);
                    }
                    rows.sort_unstable_by_key(|row| row.id);
                    Content::resolve_many(connection, rows)?
                } else {
                    Content::all_with_relations(connection)?
                };
                tracks
                    .into_iter()
                    .map(|row| Ok(Track::try_from(row)?))
                    .collect()
            }
        }
    }

    pub(crate) fn playlists(&mut self) -> Result<Vec<PlaylistNode>> {
        Ok(match self {
            Self::Device(library) => library
                .get_playlists()?
                .into_iter()
                .map(PlaylistNode::from)
                .collect(),
            Self::OneLibrary(connection) => Playlist::all(connection)?
                .into_iter()
                .map(PlaylistNode::from)
                .collect(),
        })
    }

    /// Read raw track IDs in playback order, retaining every occurrence.
    pub(crate) fn playlist_memberships(
        &mut self,
        playlist: Option<i64>,
    ) -> Result<HashMap<i64, Vec<i64>>> {
        let entries: Vec<(i64, i64)> = match self {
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
            Self::OneLibrary(connection) => {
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
                query.load(*connection)?
            }
        };
        let mut memberships = HashMap::<_, Vec<_>>::new();
        for (playlist, track) in entries {
            memberships.entry(playlist).or_default().push(track);
        }
        Ok(memberships)
    }

    pub(super) fn histories(&mut self) -> Result<Vec<(i64, String, Vec<i64>)>> {
        match self {
            Self::Device(library) => library
                .get_histories()?
                .into_iter()
                .map(|history| {
                    let entries = library.get_history_entries(history.id)?;
                    Ok((
                        history.id,
                        history.name,
                        entries.into_iter().map(|entry| entry.content_id).collect(),
                    ))
                })
                .collect(),
            Self::OneLibrary(connection) => History::all(connection)?
                .into_iter()
                .filter(|history| history.attribute != HistoryType::Folder)
                .map(|history| {
                    let entries = HistoryContent::by_history_id(connection, history.id)?;
                    Ok((
                        history.id,
                        history.name,
                        entries.into_iter().map(|entry| entry.content_id).collect(),
                    ))
                })
                .collect(),
        }
    }

    pub(super) fn marks(&mut self, ids: Option<&[i64]>) -> Result<HashMap<i64, Vec<PositionMark>>> {
        let Self::OneLibrary(connection) = self else {
            return Ok(HashMap::new());
        };
        let cues = if let Some(ids) = ids {
            let mut cues = Vec::new();
            for ids in ids.chunks(500) {
                cues.extend(
                    Cue::query()
                        .filter(cue::content_id.eq_any(ids))
                        .load::<Cue>(*connection)?,
                );
            }
            cues
        } else {
            Cue::all(connection)?
        };
        let mut grouped = HashMap::<_, Vec<_>>::new();
        for cue in cues {
            let Some(start_us) = cue.in_usec.filter(|&start| start >= 0) else {
                continue;
            };
            let Some(kind) = cue
                .kind
                .filter(|&kind| (0..=HOT_CUE_COUNT as i32).contains(&kind))
            else {
                continue;
            };
            let slot = (kind != 0).then_some(i64::from(kind) - 1);
            let end_us = cue.out_usec.filter(|&end| end > start_us);
            let color = if slot.is_none() {
                cue.color_table_index
                    .and_then(|index| u8::try_from(index).ok())
                    .and_then(crate::CueColor::from_memory_index)
            } else {
                None
            };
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
                    color,
                });
        }
        for marks in grouped.values_mut() {
            marks.sort_by_key(|mark| (mark.slot, mark.start_us, mark.end_us));
        }
        Ok(grouped)
    }
}

#[derive(Clone, Debug)]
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
) -> Result<Vec<(PlaylistNode, Vec<String>)>> {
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
            playlists.push((node.clone(), path));
        }
    }
    playlists.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(playlists)
}
