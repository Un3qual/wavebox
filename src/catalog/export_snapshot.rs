use std::{collections::HashMap, path::Path};

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, sql_query,
    sql_types::{BigInt, Text},
};

use super::{
    CatalogTrack, Result, TrackPreparation, invalid,
    preparation::read_preparation,
    sqlite::{check_catalog, open_read_only, playlist_tracks_in},
};

pub(crate) struct ExportSnapshot {
    pub name: String,
    pub tracks: Vec<(CatalogTrack, TrackPreparation)>,
    pub entries: Vec<usize>,
}

/// Read playlist membership and effective preparation from one SQLite snapshot.
pub(crate) fn export_snapshot(path: &Path, playlist_id: i64) -> Result<ExportSnapshot> {
    #[derive(QueryableByName)]
    struct Playlist {
        #[diesel(sql_type = Text)]
        path_json: String,
    }

    let mut connection = open_read_only(path)?;
    connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        let playlist = sql_query("SELECT path_json FROM playlists WHERE id = ?")
            .bind::<BigInt, _>(playlist_id)
            .get_result::<Playlist>(connection)
            .optional()?
            .ok_or_else(|| invalid("The playlist is no longer in the catalog"))?;
        let path: Vec<String> = serde_json::from_str(&playlist.path_json)?;
        let name = path
            .into_iter()
            .last()
            .ok_or_else(|| invalid("The playlist has no name"))?;
        let mut entries = Vec::new();
        let mut tracks = Vec::new();
        let mut indices = HashMap::new();
        for track in playlist_tracks_in(connection, playlist_id, version)? {
            let index = match indices.entry(track.id) {
                std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let prep = read_preparation(connection, track.id, version)?;
                    let index = tracks.len();
                    tracks.push((track, prep));
                    *entry.insert(index)
                }
            };
            entries.push(index);
        }
        Ok(ExportSnapshot {
            name,
            tracks,
            entries,
        })
    })
}
