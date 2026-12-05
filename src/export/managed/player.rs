use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};

use baken_export::settings::{OPTIONAL, REQUIRED, validate};
use rbox::anlz::{Anlz, CueType};
use sha2::{Digest, Sha256};

use crate::{
    UsbLibraryFormat,
    catalog::usb_reader::{
        DEVICE_DATABASE as STANDARD, EXTENDED_DATABASE as EXTENDED, database_path, with_library,
    },
};

use super::{Tree, conflict, file_type};

pub(super) mod onelibrary;

#[derive(Default)]
pub(super) struct Changes {
    pub(super) legacy: bool,
    pub(super) one_library: bool,
}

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

fn settings_path(path: &Path) -> bool {
    REQUIRED
        .into_iter()
        .chain([OPTIONAL])
        .any(|name| path == Path::new(name))
}

/// Validate changes before a catalog sync can accept a new exact live snapshot.
pub(super) fn changed(
    root: &Path,
    expected: &Tree,
    live: &Tree,
    modern_baseline: Option<&onelibrary::Baseline>,
    remove_modern: &[i64],
) -> io::Result<Changes> {
    let mut changes = Changes::default();
    for (path, old) in expected {
        if live.contains_key(path) || sidecar(path, old) || (old.is_some() && settings_path(path)) {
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
        if settings_path(path) && found.is_some() && old.is_none_or(Option::is_some) {
            let file = root.join(path);
            validate(&file).map_err(|error| conflict(file, error))?;
            continue;
        }
        if let (Some(Some(digest)), Some(live_digest)) = (old, found) {
            let file = root.join(path);
            if path == Path::new(EXTENDED) && extended_header_update(&file, digest)? {
                continue;
            }
            if path == Path::new(STANDARD) {
                changes.legacy = true;
                continue;
            }
            if path == Path::new(onelibrary::DATABASE) {
                let baseline = modern_baseline.ok_or_else(|| {
                    conflict(
                        &file,
                        "OneLibrary changed without a recorded playback baseline",
                    )
                })?;
                changes.one_library = baseline
                    .check(root, live_digest, remove_modern)
                    .map_err(|error| conflict(file, error))?;
                continue;
            }
            if path.starts_with("USBANLZ")
                && matches!(
                    path.extension().and_then(|value| value.to_str()),
                    Some("DAT" | "EXT")
                )
            {
                validate_analysis(&file).map_err(|error| conflict(file, error))?;
                changes.legacy = true;
                continue;
            }
        }
        return Err(conflict(root.join(path), "managed library files differ"));
    }
    if changes.legacy {
        verify_tracks(root, live).map_err(|error| conflict(root, error))?;
    }
    Ok(changes)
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

fn verify_tracks(root: &Path, live: &Tree) -> crate::catalog::Result<()> {
    let files = |format: UsbLibraryFormat| -> crate::catalog::Result<_> {
        let filename = database_path(format);
        let digest = live
            .get(Path::new(filename))
            .and_then(Option::as_ref)
            .ok_or_else(|| format!("{} is missing", format.label()))?;
        let tracks = with_library(&root.join(filename), format, digest, |mut library| {
            library.tracks(None)
        })?;
        Ok(tracks
            .into_iter()
            .map(|track| (track.path, track.analysis_data_path))
            .collect::<BTreeSet<_>>())
    };
    if files(UsbLibraryFormat::DeviceLibrary)? != files(UsbLibraryFormat::OneLibrary)? {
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

pub(super) fn preserve_settings(source: &Path, stage: &Path, previous: &Tree) -> io::Result<Tree> {
    let mut retained = Tree::new();
    for (path, digest) in previous
        .iter()
        .filter(|(path, digest)| digest.is_some() && settings_path(path))
    {
        let to = stage.join(path);
        if let Some(kind) = file_type(&to)? {
            if !kind.is_file() {
                return Err(conflict(to, "expected a settings file"));
            }
            // A selected profile already put its approved version here.
            continue;
        }
        let from = source.join(path);
        if !file_type(&from)?.is_some_and(|kind| kind.is_file()) {
            return Err(conflict(from, "settings file changed since preview"));
        }
        let mut input = File::open(&from)?;
        let mut output = OpenOptions::new().write(true).create_new(true).open(to)?;
        io::copy(&mut input, &mut output)?;
        retained.insert(path.clone(), *digest);
    }
    Ok(retained)
}

pub(super) fn verify_sidecars(previous: &Tree, next: &Tree) -> bool {
    previous
        .iter()
        .filter(|(path, digest)| sidecar(path, digest))
        .all(|(path, digest)| next.get(path) == Some(digest))
}
