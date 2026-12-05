use std::{fs, io, path::Path};

use serde::{Serialize, de::DeserializeOwned};

pub(super) fn read<T: Default + DeserializeOwned>(catalog: &Path, name: &str) -> io::Result<T> {
    match fs::read(catalog.with_added_extension(name)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

pub(super) fn write<T: Serialize>(catalog: &Path, name: &str, value: &T) -> io::Result<()> {
    if !catalog.try_exists()? {
        return Ok(());
    }
    let path = catalog.with_added_extension(name);
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file_mut(), value).map_err(io::Error::other)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
