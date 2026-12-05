use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

use same_file::Handle;
use zip::{ZipArchive, read::ZipReadOptions};

use super::{CollectionImport, Result, invalid, read_database_copy, read_fixed_anlz_grid};

const MAX_MEMBERS: usize = 500_000;
const MAX_DATABASE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_ANALYSIS_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TOTAL_ANALYSIS_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const DATABASE_MEMBER: &str = "master.db";

type BackupArchive = ZipArchive<BufReader<File>>;

pub(super) fn read_backup(source: PathBuf) -> Result<CollectionImport> {
    let file = File::open(&source)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(invalid("Choose a regular Rekordbox backup ZIP file").into());
    }
    let handle = Handle::from_file(file.try_clone()?)?;
    let mut archive = ZipArchive::new(BufReader::new(file))?;
    let (database, analysis) = archive_members(&archive)?;
    let scratch = tempfile::tempdir()?;
    let copy = scratch.path().join(DATABASE_MEMBER);
    let dat = scratch.path().join("ANLZ0000.DAT");
    copy_member(&mut archive, database, &copy, MAX_DATABASE_BYTES)?;

    // Analysis is opened only for a track whose database reference matches a DAT member.
    let mut parsed = HashMap::new();
    let mut remaining = MAX_TOTAL_ANALYSIS_BYTES;
    let imported = read_database_copy(source.clone(), &copy, |path| {
        let Some(key) = member_key(path.trim_start_matches('/')) else {
            return Ok(None);
        };
        let Some(index) = analysis_key(&key).and_then(|name| analysis.get(name)) else {
            return Ok(None);
        };
        let grid = match parsed.entry(*index) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                remaining -= copy_member(
                    &mut archive,
                    *index,
                    &dat,
                    remaining.min(MAX_ANALYSIS_BYTES),
                )?;
                entry.insert(read_fixed_anlz_grid(&dat).ok().flatten())
            }
        };
        Ok(grid.clone())
    })?;

    let after = fs::metadata(&source)?;
    if before.len() != after.len()
        || before.modified()? != after.modified()?
        || handle != Handle::from_path(&source)?
    {
        return Err(invalid("The Rekordbox backup ZIP changed during import").into());
    }
    Ok(imported)
}

fn archive_members(archive: &BackupArchive) -> Result<(usize, HashMap<String, usize>)> {
    if archive.len() > MAX_MEMBERS {
        return Err(invalid("Rekordbox backup ZIP contains too many members").into());
    }
    if archive.has_duplicate_names() {
        return Err(invalid("Rekordbox backup ZIP contains duplicate member names").into());
    }
    let metadata = archive.metadata();
    let mut names = HashSet::with_capacity(archive.len());
    let mut database = None;
    let mut analysis = HashMap::new();
    for index in 0..archive.len() {
        let member = metadata.entry(index)?;
        let name = member.name()?;
        let key = member_key(&name)
            .ok_or_else(|| invalid("Rekordbox backup ZIP has an unsafe member path"))?;
        if !names.insert(key.clone()) {
            return Err(
                invalid("Rekordbox backup ZIP has duplicate normalized member names").into(),
            );
        }
        if member.is_symlink() {
            return Err(invalid("Rekordbox backup ZIP has an unsafe symbolic-link member").into());
        }
        if matches!(
            key.as_str(),
            "master.db-journal" | "master.db-wal" | "master.db-shm"
        ) {
            return Err(
                invalid("Rekordbox backup ZIP contains a database journal or WAL sidecar").into(),
            );
        }
        if !member.is_file() {
            continue;
        }
        if name == DATABASE_MEMBER {
            database = Some(index);
        }
        if let Some(path) = analysis_key(&key)
            && analysis.insert(path.to_owned(), index).is_some()
        {
            return Err(invalid("Rekordbox backup ZIP has duplicate analysis paths").into());
        }
    }
    let database = database
        .ok_or_else(|| invalid("Rekordbox backup ZIP must contain master.db at its root"))?;
    Ok((database, analysis))
}

fn member_key(name: &str) -> Option<String> {
    let path = name.replace('\\', "/");
    let path = path.strip_suffix('/').unwrap_or(&path);
    if path.contains(['\0', ':'])
        || path
            .split('/')
            .any(|component| matches!(component, "" | "." | ".."))
    {
        return None;
    }
    Some(path.to_ascii_lowercase())
}

fn analysis_key(path: &str) -> Option<&str> {
    let path = path.strip_prefix("share/").unwrap_or(path);
    (path.starts_with("pioneer/usbanlz/") && path.ends_with(".dat")).then_some(path)
}

fn copy_member(
    archive: &mut BackupArchive,
    index: usize,
    destination: &Path,
    limit: u64,
) -> Result<u64> {
    let member = archive.by_index_with_options(
        index,
        ZipReadOptions::new().enforce_header_consistency(true),
    )?;
    let bytes = member.size();
    if bytes > limit {
        return Err(invalid(format!(
            "Rekordbox backup ZIP member {} exceeds the expansion limit",
            member.name()?
        ))
        .into());
    }
    // The destination is chosen by Wavebox, never from the archive path.
    let mut output = File::create(destination)?;
    let copied = io::copy(&mut member.take(bytes + 1), &mut output)?;
    if copied != bytes {
        return Err(
            invalid("Rekordbox backup ZIP member size differs from the directory entry").into(),
        );
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn refuses_to_expand_an_oversized_member() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("backup.zip");
        let mut writer = ZipWriter::new(File::create(&path)?);
        writer.start_file(DATABASE_MEMBER, SimpleFileOptions::default())?;
        writer.write_all(b"oversized")?;
        writer.finish()?;
        let mut archive = ZipArchive::new(BufReader::new(File::open(&path)?))?;
        let target = scratch.path().join(DATABASE_MEMBER);
        let error = copy_member(&mut archive, 0, &target, 4).unwrap_err();
        assert!(error.to_string().contains("expansion limit"));
        assert!(!target.exists());
        Ok(())
    }
}
