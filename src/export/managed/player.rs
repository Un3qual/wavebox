use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};

use rbox::{
    DeviceLibrary, OneLibrary, Track,
    anlz::{Anlz, CueType},
};
use sha2::{Digest, Sha256};

use super::{Tree, conflict, file_type};

const STANDARD: &str = "rekordbox/export.pdb";
const EXTENDED: &str = "rekordbox/exportExt.pdb";

// These are ancillary paths observed on the RX3 and macOS. Keep their exact
// bytes in the staged library, and refuse other new paths inside the library.
fn sidecar(path: &Path, digest: &Option<[u8; 32]>) -> bool {
    if digest.is_none() {
        return path == Path::new("log");
    }
    if [".DS_Store", "USBANLZ/.DS_Store", "rekordbox/RBFLTR.DAT"]
        .iter()
        .any(|name| path == Path::new(name))
    {
        return true;
    }
    path.parent() == Some(Path::new("log"))
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                let Some((identity, sequence)) = name
                    .strip_suffix(".json")
                    .and_then(|name| name.split_once("-alog_"))
                else {
                    return false;
                };
                identity.len() == 32
                    && identity.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && !sequence.is_empty()
                    && sequence.bytes().all(|byte| byte.is_ascii_digit())
            })
}

/// Validate changes before a catalog sync can accept a new exact live snapshot.
pub(super) fn changed(root: &Path, expected: &Tree, live: &Tree) -> io::Result<bool> {
    let mut requires_review = false;
    for (path, old) in expected {
        if live.contains_key(path) || sidecar(path, old) {
            continue;
        }
        return Err(conflict(root.join(path), "managed library path is missing"));
    }
    for (path, found) in live {
        let old = expected.get(path);
        if old == Some(found) {
            continue;
        }
        if sidecar(path, found) && old.is_none_or(|old| old.is_some() == found.is_some()) {
            continue;
        }
        if let (Some(Some(digest)), Some(_)) = (old, found) {
            let file = root.join(path);
            if path == Path::new(EXTENDED) && extended_header_update(&file, digest)? {
                continue;
            }
            if path == Path::new(STANDARD) {
                requires_review = true;
                continue;
            }
            if path.starts_with("USBANLZ")
                && matches!(
                    path.extension().and_then(|value| value.to_str()),
                    Some("DAT" | "EXT")
                )
            {
                validate_analysis(&file).map_err(|error| conflict(file, error))?;
                requires_review = true;
                continue;
            }
        }
        return Err(conflict(root.join(path), "managed library files differ"));
    }
    if requires_review {
        verify_tracks(root).map_err(|error| conflict(root, error))?;
    }
    Ok(requires_review)
}

fn validate_analysis(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut edited = Anlz::load(path)?;
    if path.extension().is_some_and(|extension| extension == "EXT") {
        let mut main = Anlz::load(path.with_extension("DAT"))?;
        for hot in [false, true] {
            let dat = if hot {
                main.get_hot_cues()?
            } else {
                main.get_memory_cues()?
            };
            let ext = if hot {
                edited.get_extended_hot_cues()?
            } else {
                edited.get_extended_memory_cues()?
            };
            // The reader uses legacy cue lists when present. Block resync if
            // doing so would conceal a mark in a modified extended list.
            if let (Some(dat), Some(ext)) = (dat, ext)
                && !dat.cues.is_empty()
                && ext.cues.iter().any(|cue| {
                    !dat.cues.iter().any(|other| {
                        cue.hot_cue == other.hot_cue
                            && cue.cue_type == other.cue_type
                            && cue.time == other.time
                            && (cue.cue_type == CueType::Point || cue.loop_time == other.loop_time)
                    })
                })
            {
                return Err("edited extended cues disagree with the Device Library cues".into());
            }
        }
    }
    edited.into_data()?;
    Ok(())
}

fn verify_tracks(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut library = DeviceLibrary::from_paths(root.join(STANDARD), None)?;
    let modern = OneLibrary::from_path(root.join("rekordbox/exportLibrary.db"))?;
    let files = |tracks: Vec<Track>| {
        tracks
            .into_iter()
            .map(|track| (track.path, track.analysis_data_path))
            .collect::<BTreeSet<_>>()
    };
    if files(library.get_tracks()?) != files(modern.get_tracks()?) {
        return Err("legacy library audio and analysis references changed".into());
    }
    Ok(())
}

fn extended_header_update(path: &Path, expected: &[u8; 32]) -> io::Result<bool> {
    let mut bytes = fs::read(path)?;
    let Some(header) = bytes.get_mut(0x10..0x18) else {
        return Ok(false);
    };
    let flags = u32::from_le_bytes(header[..4].try_into().unwrap());
    let sequence = u32::from_le_bytes(header[4..].try_into().unwrap());
    if !matches!(flags, 1 | 5) || sequence < 2 {
        return Ok(false);
    }
    // The generated extended library always starts with flags 1 and sequence 2.
    // Confirm every other byte still matches the original owned PDB.
    header[..4].copy_from_slice(&1u32.to_le_bytes());
    header[4..].copy_from_slice(&2u32.to_le_bytes());
    Ok(<[u8; 32]>::from(Sha256::digest(bytes)) == *expected)
}

pub(super) fn preserve(source: &Path, destination: &Path, tree: &Tree) -> io::Result<()> {
    for (path, digest) in tree.iter().filter(|(path, digest)| sidecar(path, digest)) {
        let to = destination.join(path);
        if digest.is_some() {
            let from = source.join(path);
            if !file_type(&from)?.is_some_and(|kind| kind.is_file()) {
                return Err(conflict(from, "player file changed since preview"));
            }
            let mut input = File::open(&from)?;
            let mut output = OpenOptions::new().write(true).create_new(true).open(to)?;
            io::copy(&mut input, &mut output)?;
        } else {
            fs::create_dir(to)?;
        }
    }
    Ok(())
}

pub(super) fn verify_sidecars(previous: &Tree, next: &Tree) -> bool {
    previous
        .iter()
        .filter(|(path, digest)| sidecar(path, digest))
        .all(|(path, digest)| next.get(path) == Some(digest))
}
