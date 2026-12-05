use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use diesel::{
    RunQueryDsl, sql_query,
    sql_types::{BigInt, Text},
};
use serde::{Deserialize, Serialize};

use super::copy_catalog;
use crate::catalog::{
    Result, catalog_tracks, device::read_fingerprint, invalid, sqlite::update_catalog,
};

const CATALOG: &str = "Catalog.sqlite";
const MANIFEST: &str = "Backup.json";
const AUDIO: &str = "Audio";

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u8,
    catalog_sha256: [u8; 32],
    files: Vec<BackupFile>,
    tracks: BTreeMap<i64, usize>,
}

#[derive(Serialize, Deserialize)]
struct BackupFile {
    name: String,
    sha256: [u8; 32],
}

/// Copy a verified catalog and its audio into a new portable backup directory.
pub fn backup_catalog_with_audio(catalog: &Path, parent: &Path) -> Result<PathBuf> {
    let (staging, output) = new_bundle(parent, "backup")?;
    let copied_catalog = copy_catalog(catalog, &staging.path().join(CATALOG))?;
    let tracks = catalog_tracks(&copied_catalog)?;
    let media = tracks
        .iter()
        .map(|track| {
            track
                .local_path
                .as_deref()
                .and_then(|path| Path::new(path).canonicalize().ok())
                .filter(|path| path.is_file())
                .ok_or_else(|| {
                    invalid(format!(
                        "Relink {} before backing up with audio",
                        track.title.as_deref().unwrap_or(&track.location),
                    ))
                })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let audio_dir = staging.path().join(AUDIO);
    fs::create_dir(&audio_dir)?;

    let mut manifest = Manifest {
        version: 1,
        catalog_sha256: read_fingerprint(&copied_catalog)?,
        files: Vec::new(),
        tracks: BTreeMap::new(),
    };
    let mut known = HashMap::new();
    for (track, source) in tracks.iter().zip(media) {
        let index = match known.entry(source) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let index = manifest.files.len();
                let source = entry.key();
                let mut name = format!("track-{}", index + 1);
                if let Some(extension) = source.extension().and_then(|value| value.to_str())
                    && extension.len() <= 12
                    && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
                {
                    name.push('.');
                    name.push_str(extension);
                }
                let sha256 = read_fingerprint(source)?;
                checked_copy(source, &audio_dir.join(&name), &sha256)?;
                manifest.files.push(BackupFile { name, sha256 });
                entry.insert(index);
                index
            }
        };
        manifest.tracks.insert(track.id, index);
    }
    let manifest_file = File::create(staging.path().join(MANIFEST))?;
    serde_json::to_writer(&manifest_file, &manifest)?;
    manifest_file.sync_all()?;
    publish_bundle(staging, &output)?;
    Ok(output)
}

/// Verify a portable backup and restore a new catalog with its own local audio.
pub fn restore_catalog_with_audio(backup: &Path, parent: &Path) -> Result<PathBuf> {
    let backup = backup.canonicalize()?;
    let parent = parent.canonicalize()?;
    if parent.starts_with(&backup) {
        return Err(invalid("Choose a restore folder outside the backup").into());
    }
    let source_audio = backup.join(AUDIO);
    if !source_audio.symlink_metadata()?.is_dir() {
        return Err(invalid("The backup does not contain its own audio directory").into());
    }
    let manifest_path = backup.join(MANIFEST);
    if !manifest_path.symlink_metadata()?.is_file() {
        return Err(invalid("Choose a Wavebox portable backup").into());
    }
    let manifest: Manifest = serde_json::from_reader(File::open(manifest_path)?)?;
    if manifest.version != 1 {
        return Err(invalid("Unsupported Wavebox portable backup version").into());
    }
    let (staging, output) = new_bundle(&parent, "restored")?;
    let staged_catalog = staging.path().join(CATALOG);
    checked_copy(
        &backup.join(CATALOG),
        &staged_catalog,
        &manifest.catalog_sha256,
    )?;
    let tracks = catalog_tracks(&staged_catalog)?;
    if tracks.len() != manifest.tracks.len()
        || tracks
            .iter()
            .any(|track| !manifest.tracks.contains_key(&track.id))
        || manifest
            .tracks
            .values()
            .any(|index| *index >= manifest.files.len())
        || manifest.tracks.values().collect::<HashSet<_>>().len() != manifest.files.len()
    {
        return Err(invalid("The backup catalog and audio inventory disagree").into());
    }

    let audio_dir = staging.path().join(AUDIO);
    fs::create_dir(&audio_dir)?;
    let mut names = HashSet::new();
    for file in &manifest.files {
        if !file.name.starts_with("track-")
            || !file
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
            || !names.insert(file.name.to_ascii_lowercase())
        {
            return Err(invalid("Invalid file name in the backup audio inventory").into());
        }
        checked_copy(
            &source_audio.join(&file.name),
            &audio_dir.join(&file.name),
            &file.sha256,
        )?;
    }
    update_catalog(&staged_catalog, |connection| {
        for (track, index) in manifest.tracks {
            let location = output.join(AUDIO).join(&manifest.files[index].name);
            let path = location.to_str().ok_or("Choose a UTF-8 catalog path")?;
            let updated = sql_query("UPDATE tracks SET local_path = ? WHERE id = ?")
                .bind::<Text, _>(path)
                .bind::<BigInt, _>(track)
                .execute(connection)?;
            if updated != 1 {
                return Err(invalid("A backed up track was missing from the catalog").into());
            }
        }
        Ok(())
    })?;
    File::options()
        .write(true)
        .open(staged_catalog)?
        .sync_all()?;
    publish_bundle(staging, &output)?;
    Ok(output.join(CATALOG))
}

fn new_bundle(parent: &Path, label: &str) -> Result<(tempfile::TempDir, PathBuf)> {
    let parent = parent.canonicalize()?;
    let prefix = ".wavebox-catalog-";
    let staging = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(&parent)?;
    let suffix = staging
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(prefix))
        .ok_or("Invalid backup staging directory")?;
    let output = parent.join(format!("wavebox-catalog-{label}-{suffix}"));
    Ok((staging, output))
}

fn publish_bundle(staging: tempfile::TempDir, output: &Path) -> Result<()> {
    match output.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err(invalid("The generated catalog folder already exists").into()),
    }
    fs::rename(staging.path(), output)?;
    drop(staging.keep());
    Ok(())
}

fn checked_copy(source: &Path, destination: &Path, sha256: &[u8; 32]) -> Result<()> {
    if !source.symlink_metadata()?.is_file() {
        return Err(invalid(format!("Expected a regular file at {}", source.display())).into());
    }
    let mut source_file = File::open(source)?;
    let mut destination_file = File::create_new(destination)?;
    io::copy(&mut source_file, &mut destination_file)?;
    if read_fingerprint(destination)? != *sha256 {
        return Err(invalid(format!("File verification failed for {}", source.display())).into());
    }
    destination_file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PositionMark, PreparationEdit, add_local_audio, append_catalog_tracks,
        catalog_playlist_tracks, catalog_track_preparation, create_native_playlist,
        save_track_preparation,
    };

    #[test]
    fn portable_catalog_restores_audio_and_preparation_after_the_source_moves()
    -> super::super::super::Result<()> {
        let temporary = tempfile::tempdir()?;
        let live = temporary.path().join("Live.sqlite");
        let source = temporary.path().join("Intro.wav");
        let separate = temporary.path().join("Archives");
        std::fs::create_dir(&separate)?;
        let mut writer = hound::WavWriter::create(
            &source,
            hound::WavSpec {
                channels: 1,
                sample_rate: 8_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        for _ in 0..8_000 {
            writer.write_sample(1_000i16)?;
        }
        writer.finalize()?;
        let audio = std::fs::read(&source)?;

        let id = create_native_playlist(&live, "Booth")?;
        add_local_audio(&live, id, std::slice::from_ref(&source))?;
        let track = catalog_playlist_tracks(&live, id)?[0].id;
        append_catalog_tracks(&live, id, &[track])?;
        let cue = PositionMark::hot_cue(0, 150_000);
        save_track_preparation(
            &live,
            track,
            PreparationEdit::Marks {
                before: &[],
                after: std::slice::from_ref(&cue),
            },
        )?;

        let backup = backup_catalog_with_audio(&live, &separate)?;
        assert_eq!(std::fs::read_dir(backup.join("Audio"))?.count(), 1);
        std::fs::remove_file(source)?;
        let moved = separate.join("Moved archive");
        std::fs::rename(backup, &moved)?;
        assert!(restore_catalog_with_audio(&moved, &moved).is_err());
        let restored = restore_catalog_with_audio(&moved, temporary.path())?;
        let tracks = catalog_playlist_tracks(&restored, id)?;
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].id, tracks[1].id);
        assert_eq!(catalog_track_preparation(&restored, track)?.marks, [cue]);
        let path = std::path::Path::new(
            tracks[0]
                .local_path
                .as_deref()
                .ok_or("Missing restored audio path")?,
        );
        assert!(path.starts_with(restored.parent().ok_or("No restore directory")?));
        assert_eq!(std::fs::read(path)?, audio);

        let corrupt = std::fs::read_dir(moved.join("Audio"))?
            .next()
            .ok_or("No backup audio")??
            .path();
        std::fs::write(corrupt, b"Corrupt backup")?;
        let prior = std::fs::read_dir(temporary.path())?.count();
        assert!(restore_catalog_with_audio(&moved, temporary.path()).is_err());
        assert_eq!(std::fs::read_dir(temporary.path())?.count(), prior);
        Ok(())
    }
}
