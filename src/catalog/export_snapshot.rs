use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use diesel::Connection;

use crate::export::CatalogExportSelection;

use super::{
    CatalogPlaylist, CatalogTrack, Result, TrackPreparation, invalid,
    preparation::read_preparation,
    sqlite::{catalog_playlists_in, check_catalog, open_read_only, playlist_tracks_in},
};

pub(crate) struct ExportSnapshot {
    pub tracks: Vec<(CatalogTrack, TrackPreparation)>,
    pub playlists: Vec<SelectedPlaylist>,
}

pub(crate) struct SelectedPlaylist {
    pub source: String,
    pub path: Vec<String>,
    pub entries: Vec<usize>,
}

/// Resolve folder selections, membership, and effective preparation in one SQLite snapshot.
pub(crate) fn export_snapshot(
    path: &Path,
    selection: &[CatalogExportSelection],
) -> Result<ExportSnapshot> {
    if selection.is_empty() {
        return Err(invalid("Select at least one playlist or folder").into());
    }
    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        let catalog = catalog_playlists_in(connection)?;
        let mut ids = HashSet::new();
        for choice in selection {
            let mut found = false;
            for playlist in &catalog {
                if !playlist.is_collection() && matches_selection(choice, playlist) {
                    ids.insert(playlist.id);
                    found = true;
                }
            }
            if !found {
                return Err(invalid(
                    "A selected playlist or folder is missing or has no playlists",
                )
                .into());
            }
        }
        let mut playlists = Vec::with_capacity(ids.len());
        let mut tracks = Vec::new();
        let mut indices = HashMap::new();
        for playlist in catalog.into_iter().filter(|item| ids.contains(&item.id)) {
            let mut entries = Vec::new();
            for track in playlist_tracks_in(connection, playlist.id, version)? {
                let index = match indices.entry(track.id) {
                    std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let prep = read_preparation(connection, track.id, version)?;
                        if !prep.censor_regions.is_empty() {
                            let name = track.title.as_deref().unwrap_or(&track.location);
                            return Err(invalid(format!(
                                "USB libraries cannot carry Active Censor regions for {name}. Use an audio file with the effects already applied."
                            ))
                            .into());
                        }
                        let index = tracks.len();
                        tracks.push((track, prep));
                        *entry.insert(index)
                    }
                };
                entries.push(index);
            }
            playlists.push(SelectedPlaylist {
                source: playlist.source,
                path: playlist.path,
                entries,
            });
        }
        Ok(ExportSnapshot { tracks, playlists })
    })
}

fn matches_selection(choice: &CatalogExportSelection, playlist: &CatalogPlaylist) -> bool {
    match choice {
        CatalogExportSelection::Playlist(id) => playlist.id == *id,
        CatalogExportSelection::Folder { source, path } => {
            !path.is_empty()
                && playlist.source == *source
                && playlist.path.len() > path.len()
                && playlist.path.starts_with(path)
        }
    }
}
