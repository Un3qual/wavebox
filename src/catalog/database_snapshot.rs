use std::{
    fs::{self, File},
    io,
    path::Path,
};

use rbox::db::{ConnectionOptions, OpenMode};
use sha2::{Digest, Sha256};

use super::{Result, invalid};

pub(super) fn read_only_options() -> ConnectionOptions {
    ConnectionOptions {
        open_mode: OpenMode::ReadOnly,
        ..ConnectionOptions::default()
    }
}

pub(super) fn check_sidecars(source: &Path, message: &str) -> io::Result<()> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = source.as_os_str().to_os_string();
        sidecar.push(suffix);
        match fs::symlink_metadata(sidecar) {
            Ok(_) => return Err(invalid(message)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// SQLCipher can create sidecars on a read-only connection. Open a private copy.
pub(super) fn with_database_copy<T>(
    source: &Path,
    expected: Option<[u8; 32]>,
    sidecar_error: &str,
    changed_error: &str,
    read: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    check_sidecars(source, sidecar_error)?;
    if !source.symlink_metadata()?.is_file() {
        return Err(invalid("Expected a regular database file").into());
    }
    let expected = match expected {
        Some(fingerprint) => fingerprint,
        None => read_fingerprint(source)?,
    };
    let scratch = tempfile::tempdir()?;
    let copy = scratch.path().join("database.db");
    fs::copy(source, &copy)?;
    check_sidecars(source, sidecar_error)?;
    if read_fingerprint(&copy)? != expected {
        return Err(invalid(changed_error).into());
    }
    read(&copy)
}

pub(super) fn read_fingerprint(path: &Path) -> io::Result<[u8; 32]> {
    if !fs::metadata(path)?.is_file() {
        return Err(invalid("Expected a regular file"));
    }
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(invalid("Expected a regular file"));
    }
    let mut digest = Sha256::new();
    let count = io::copy(&mut file, &mut digest)?;
    let after = fs::metadata(path)?;
    if !after.is_file()
        || count != before.len()
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || same_file::Handle::from_file(file)? != same_file::Handle::from_path(path)?
    {
        return Err(invalid("File changed while checking its contents"));
    }
    Ok(digest.finalize().into())
}
