use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use baken_export::anlz::hash::AnlzSlots;
use baken_export::pdb::{self, Export, ExportPlaylist, rows::TrackRow};
use rbox::devlib::{CreateOptions, DeviceSqlConnection, binary::DatabaseKind};
use rbox::onelib::models::NewContent;
use rbox::{DeviceLibrary, OneLibrary, anlz::Anlz};

mod analysis;
pub(crate) use analysis::Preparation;
use analysis::write_analysis;
pub(crate) mod managed;
mod onelibrary;
mod playlist;
pub use playlist::{
    CatalogSyncChanges, CatalogSyncPlan, export_catalog_playlist, preview_catalog_sync,
    sync_catalog_playlist,
};

const LIBRARY_ID: i64 = 4_262_010;
const MY_TAG_LIBRARY_ID: u32 = 4_262_011;
const EXPORT_DATE: &str = "2026-12-03";

pub(crate) struct PreparedTrack {
    pub id: i64,
    pub title: &'static str,
    pub file_name: &'static str,
    pub file_size: i64,
    pub duration_secs: i32,
    pub sample_rate: i64,
    pub bit_depth: i32,
    pub bitrate: i64,
    pub tone_hz: u16,
    pub preparation: Preparation,
}

impl PreparedTrack {
    fn audio_path(&self) -> String {
        format!("/Contents/{}", self.file_name)
    }
}

pub(crate) fn write_fresh_export(
    parent: &Path,
    write: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
) -> Result<PathBuf, Box<dyn Error>> {
    const STAGING_PREFIX: &str = ".wavebox-staging-";
    let parent = parent.canonicalize()?;
    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(&parent)?;
    write(staging.path())?;

    let suffix = staging
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(STAGING_PREFIX))
        .ok_or("invalid export staging name")?;
    let output = parent.join(format!("wavebox-export-{suffix}"));
    match output.symlink_metadata() {
        Ok(_) => {
            return Err(
                io::Error::new(io::ErrorKind::AlreadyExists, output.display().to_string()).into(),
            );
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        Err(_) => {}
    }
    fs::rename(staging.path(), &output)?;
    drop(staging.keep());
    Ok(output)
}

struct LibraryTrack {
    master_id: i64,
    artist: Option<String>,
    album: Option<String>,
    row: TrackRow,
}

fn track_analysis_path(library_dir: &str, path: &str, slots: &mut AnlzSlots) -> io::Result<String> {
    let (directory, slot) = slots.assign(path);
    let directory = directory
        .strip_prefix("/PIONEER/")
        .ok_or_else(|| io::Error::other("Unexpected analysis directory from the path allocator"))?;
    Ok(format!("/{library_dir}/{directory}/ANLZ{slot:04}.DAT"))
}

pub(crate) fn write_libraries(
    root: &Path,
    library_dir: &str,
    playlist_name: &str,
    tracks: &[PreparedTrack],
) -> Result<(), Box<dyn Error>> {
    let mut slots = AnlzSlots::default();
    let mut rows = Vec::with_capacity(tracks.len());
    for (index, track) in tracks.iter().enumerate() {
        let path = track.audio_path();
        let analysis_path = track_analysis_path(library_dir, &path, &mut slots)?;
        write_analysis(root, track, &path, &analysis_path)?;
        rows.push(LibraryTrack {
            master_id: track.id,
            artist: None,
            album: None,
            row: TrackRow {
                id: u32::try_from(index + 1)?,
                title: track.title.into(),
                filename: track.file_name.into(),
                file_path: path,
                file_type: pdb::rows::FILE_TYPE_WAV,
                file_size: track.file_size.try_into()?,
                duration_seconds: track.duration_secs.try_into()?,
                sample_rate: track.sample_rate.try_into()?,
                sample_depth: track.bit_depth.try_into()?,
                bitrate: track.bitrate.try_into()?,
                tempo: u32::from(track.preparation.bpm) * 100,
                analyze_path: analysis_path,
                date_added: EXPORT_DATE.into(),
                analyze_date: EXPORT_DATE.into(),
                ..TrackRow::default()
            },
        });
    }
    write_device_libraries(
        root,
        library_dir,
        playlist_name,
        EXPORT_DATE,
        rows,
        &(0..tracks.len()).collect::<Vec<_>>(),
        None,
    )
}

fn write_device_libraries(
    root: &Path,
    library_dir: &str,
    playlist_name: &str,
    export_date: &str,
    tracks: Vec<LibraryTrack>,
    order: &[usize],
    reused_audio_root: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    let database_dir = root.join(library_dir).join("rekordbox");
    fs::create_dir_all(&database_dir)?;
    let mut legacy = Export {
        device_name: "Wavebox".into(),
        export_date: export_date.into(),
        ..Export::default()
    };
    let modern = onelibrary::create_for_export(
        &database_dir.join("exportLibrary.db"),
        i64::from(MY_TAG_LIBRARY_ID),
    )?;
    let modern_playlist = modern.create_playlist(playlist_name, None, None)?;
    let mut modern_tracks = Vec::with_capacity(tracks.len());
    let mut artists = HashMap::new();
    let mut albums = HashMap::new();

    for LibraryTrack {
        mut row,
        master_id,
        artist,
        album,
    } in tracks
    {
        let artist_ids = if let Some(name) = artist {
            if let Some(&ids) = artists.get(&name) {
                Some(ids)
            } else {
                let legacy_id = u32::try_from(legacy.artists.len() + 1)?;
                let modern_id = modern.create_artist(name.clone())?.id;
                legacy.artists.push((legacy_id, name.clone()));
                let ids = (legacy_id, modern_id);
                artists.insert(name, ids);
                Some(ids)
            }
        } else {
            None
        };
        let legacy_artist_id = artist_ids.map_or(0, |(id, _)| id);
        let modern_artist_id = artist_ids.map(|(_, id)| id);
        let album_ids = if let Some(name) = album {
            let key = (legacy_artist_id, name);
            if let Some(&ids) = albums.get(&key) {
                Some(ids)
            } else {
                let legacy_id = u32::try_from(legacy.albums.len() + 1)?;
                let modern_id = modern
                    .create_album(key.1.clone(), modern_artist_id, None)?
                    .id;
                legacy
                    .albums
                    .push((legacy_id, legacy_artist_id, key.1.clone()));
                let ids = (legacy_id, modern_id);
                albums.insert(key, ids);
                Some(ids)
            }
        } else {
            None
        };
        row.artist_id = legacy_artist_id;
        row.album_id = album_ids.map_or(0, |(id, _)| id);

        let mut one_track = NewContent::new(row.file_path.clone());
        one_track.title = Some(row.title.clone());
        one_track.artist_id = modern_artist_id;
        one_track.album_id = album_ids.map(|(_, id)| id);
        one_track.master_db_id = Some(LIBRARY_ID);
        one_track.master_content_id = Some(master_id);
        one_track.file_name = Some(row.filename.clone());
        one_track.file_type = Some(i32::from(row.file_type));
        one_track.file_size = Some(i64::from(row.file_size));
        one_track.length = Some(i32::from(row.duration_seconds));
        one_track.sampling_rate = Some(i64::from(row.sample_rate));
        one_track.bit_depth = Some(i32::from(row.sample_depth));
        one_track.bitrate = Some(i64::from(row.bitrate));
        one_track.bpmx100 = (row.tempo != 0).then_some(i64::from(row.tempo));
        one_track.analysis_data_file_path = Some(row.analyze_path.clone());
        one_track.is_hot_cue_auto_load_on = Some(1);
        one_track.analysed_bits = Some(105);
        one_track.content_link = Some(788_224);
        modern_tracks.push(one_track);
        legacy.tracks.push(row);
    }
    let mut track_ids = Vec::with_capacity(order.len());
    for &index in order {
        let row = legacy
            .tracks
            .get(index)
            .ok_or("Invalid export playlist entry")?;
        track_ids.push(row.id);
        // OneLibrary keys entries by (playlist, content). A repeated entry needs
        // another logical content row pointing at the same audio and analysis.
        let content = modern.insert_content(modern_tracks[index].clone())?;
        modern.create_playlist_content(modern_playlist.id, content.id, None)?;
    }
    legacy.playlists.push(ExportPlaylist {
        id: 1,
        parent: 0,
        sort_order: 1,
        is_folder: false,
        name: playlist_name.into(),
        track_ids,
    });
    fs::write(database_dir.join("export.pdb"), pdb::write(&legacy))?;
    let ext_options = CreateOptions::extended(MY_TAG_LIBRARY_ID)?;
    DeviceSqlConnection::create_with_options(DatabaseKind::Extended, &ext_options)?
        .save_as(database_dir.join("exportExt.pdb"))?;
    drop(modern);
    verify_export(
        root,
        &database_dir,
        playlist_name,
        &legacy.tracks,
        order,
        reused_audio_root,
    )
}

fn verify_export(
    root: &Path,
    database_dir: &Path,
    playlist_name: &str,
    tracks: &[TrackRow],
    order: &[usize],
    reused_audio_root: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    let mut legacy = DeviceLibrary::new(database_dir)?;
    let modern = OneLibrary::from_path(database_dir.join("exportLibrary.db"))?;
    let legacy_playlists = legacy.get_playlists()?;
    let modern_playlists = modern.get_playlists()?;
    let ([legacy_playlist], [modern_playlist]) =
        (legacy_playlists.as_slice(), modern_playlists.as_slice())
    else {
        return Err("staged libraries must each contain one playlist".into());
    };
    if legacy_playlist.name != playlist_name || modern_playlist.name != playlist_name {
        return Err("staged playlist names differ from the export".into());
    }
    let legacy_tracks = legacy.get_playlist_contents(legacy_playlist.id)?;
    let modern_tracks = modern.get_playlist_contents(modern_playlist.id)?;
    if legacy_tracks.len() != order.len() || modern_tracks.len() != order.len() {
        return Err("staged playlist lengths differ from the export".into());
    }

    for ((legacy, modern), &index) in legacy_tracks.iter().zip(&modern_tracks).zip(order) {
        let track = &tracks[index];
        if legacy.title != track.title
            || modern.title.as_deref() != Some(&track.title)
            || legacy.path != track.file_path
            || modern.path != track.file_path
            || legacy.analysis_path != track.analyze_path
            || modern.analysis_data_file_path.as_deref() != Some(&track.analyze_path)
        {
            return Err(format!(
                "{}: staged library references differ from the export",
                track.title
            )
            .into());
        }
        let audio = root.join(track.file_path.trim_start_matches('/'));
        if !audio.is_file()
            && !reused_audio_root
                .is_some_and(|live| live.join(track.file_path.trim_start_matches('/')).is_file())
        {
            return Err(
                io::Error::new(io::ErrorKind::NotFound, audio.display().to_string()).into(),
            );
        }
        let dat = root.join(track.analyze_path.trim_start_matches('/'));
        for extension in ["DAT", "EXT", "2EX"] {
            let path = dat.with_extension(extension);
            if Anlz::load(&path)?.get_path()?.as_deref() != Some(&track.file_path) {
                return Err(format!(
                    "{}: analysis references a different audio file",
                    path.display()
                )
                .into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn publishes_the_export_name_only_after_writing() -> Result<(), Box<dyn Error>> {
        let parent = tempfile::tempdir()?;
        let output = write_fresh_export(parent.path(), |staging| {
            for entry in fs::read_dir(parent.path())? {
                assert!(
                    !entry?
                        .file_name()
                        .to_string_lossy()
                        .starts_with("wavebox-export-")
                );
            }
            fs::write(staging.join("completed"), "fixture")?;
            Ok(())
        })?;
        assert!(
            output
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("wavebox-export-")
        );
        assert_eq!(fs::read_to_string(output.join("completed"))?, "fixture");
        assert_eq!(fs::read_dir(parent.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn failure_leaves_no_output_child() -> Result<(), Box<dyn Error>> {
        let parent = tempfile::tempdir()?;
        fs::write(parent.path().join("keep"), "original")?;
        let mut attempted = false;
        let result = write_fresh_export(parent.path(), |root| {
            attempted = true;
            fs::write(root.join("partial"), "incomplete")?;
            Err("fixture write failed".into())
        });
        assert!(attempted);
        assert_eq!(result.unwrap_err().to_string(), "fixture write failed");
        assert_eq!(fs::read_dir(parent.path())?.count(), 1);
        assert_eq!(fs::read_to_string(parent.path().join("keep"))?, "original");
        Ok(())
    }
}
