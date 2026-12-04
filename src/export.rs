use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rbox::DeviceLibrary;
use rbox::core::enums::FileType;
use rbox::devlib::{LibraryCreateOptions, models::NewDevContent};
use rbox::onelib::models::NewContent;

mod analysis;
pub(crate) use analysis::Preparation;
use analysis::write_analysis;
mod onelibrary;

const LIBRARY_ID: i64 = 4_262_010;
const MY_TAG_LIBRARY_ID: i64 = 4_262_011;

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

    fn analysis_path(&self) -> String {
        format!("/PIONEER/USBANLZ/P000/{:08X}/ANLZ0000.DAT", self.id)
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
        .ok_or("invalid fixture staging name")?;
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

pub(crate) fn write_libraries(
    root: &Path,
    playlist_name: &str,
    tracks: &[PreparedTrack],
) -> Result<(), Box<dyn Error>> {
    let database_dir = root.join("PIONEER/rekordbox");
    fs::create_dir_all(&database_dir)?;
    let options = LibraryCreateOptions::new("2026-12-03", "Wavebox", MY_TAG_LIBRARY_ID);
    let mut legacy = DeviceLibrary::create(&database_dir, &options)?;
    let modern =
        onelibrary::create_for_export(&database_dir.join("exportLibrary.db"), MY_TAG_LIBRARY_ID)?;
    let legacy_playlist = legacy.create_playlist(playlist_name, None, None)?;
    let modern_playlist = modern.create_playlist(playlist_name, None, None)?;

    for track in tracks {
        write_analysis(root, track)?;
        let path = track.audio_path();
        let analysis_path = track.analysis_path();
        let bpmx100 = i64::from(track.preparation.bpm) * 100;
        let mut device_track = NewDevContent::new(&path);
        device_track.title = track.title.into();
        device_track.master_db_id = LIBRARY_ID;
        device_track.master_content_id = track.id;
        device_track.file_type = FileType::WAV.into();
        device_track.file_size = track.file_size;
        device_track.length = track.duration_secs;
        device_track.sample_rate = track.sample_rate;
        device_track.bit_depth = track.bit_depth;
        device_track.bitrate = track.bitrate;
        device_track.bpmx100 = bpmx100;
        device_track.analysis_path = analysis_path.clone();
        device_track.hot_cue_auto_load = "on".into();
        let device_track = legacy.insert_content(device_track)?;
        legacy.create_playlist_content(legacy_playlist.id, device_track.id, None)?;

        let mut one_track = NewContent::new(path);
        one_track.title = Some(track.title.into());
        one_track.master_db_id = Some(LIBRARY_ID);
        one_track.master_content_id = Some(track.id);
        one_track.file_name = Some(track.file_name.into());
        one_track.file_type = Some(FileType::WAV.into());
        one_track.file_size = Some(track.file_size);
        one_track.length = Some(track.duration_secs);
        one_track.sampling_rate = Some(track.sample_rate);
        one_track.bit_depth = Some(track.bit_depth);
        one_track.bitrate = Some(track.bitrate);
        one_track.bpmx100 = Some(bpmx100);
        one_track.analysis_data_file_path = Some(analysis_path);
        one_track.is_hot_cue_auto_load_on = Some(1);
        one_track.analysed_bits = Some(105);
        one_track.content_link = Some(788_224);
        let one_track = modern.insert_content(one_track)?;
        modern.create_playlist_content(modern_playlist.id, one_track.id, None)?;
    }

    legacy.save()?;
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
