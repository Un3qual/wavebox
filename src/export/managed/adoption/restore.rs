use std::{
    collections::HashSet,
    fs::{self, File},
    io,
    path::{Component, Path},
};

use serde::{Deserialize, Serialize};

use super::on_usb_volume;
use crate::export::managed::{
    CONTENTS, Layout, RESTORE, Tree, check_root_names, check_state_names, conflict, entry_identity,
    file_type, has_appledouble_header, move_tree, read_appledouble, read_json, read_tree, sync_dir,
    verify_tree_aliases, write_json,
};

const INVENTORY: &str = "wavebox-usb-backup.json";

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BackupInventory {
    pub(super) layout: Layout,
    pub(super) library: Tree,
    pub(super) contents: Option<Tree>,
    pub(super) library_sidecar: Option<[u8; 32]>,
}

impl BackupInventory {
    pub(super) fn write(&self, path: &Path) -> io::Result<()> {
        write_json(&path.join(INVENTORY), self)
    }

    pub(super) fn read(path: &Path) -> io::Result<Self> {
        let inventory = read_json::<Self>(&path.join(INVENTORY))?.ok_or_else(|| {
            conflict(
                path,
                "Choose a Wavebox USB backup with a verified inventory",
            )
        })?;
        for entry in inventory
            .library
            .keys()
            .chain(inventory.contents.iter().flatten().map(|(path, _)| path))
        {
            if entry.as_os_str().is_empty()
                || !entry
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err(conflict(path, "Invalid path in the USB backup inventory"));
            }
        }
        Ok(inventory)
    }

    fn directories(&self) -> [(&str, Option<&Tree>); 2] {
        [
            (CONTENTS, self.contents.as_ref()),
            (self.layout.name(), Some(&self.library)),
        ]
    }

    pub(super) fn verify(&self, path: &Path, flush: bool, allow_aliases: bool) -> io::Result<()> {
        for (name, entries) in self.directories() {
            verify_directory(&path.join(name), entries, flush, allow_aliases)?;
        }
        let sidecar = path.join(self.layout.sidecar_name());
        if read_appledouble(&sidecar, flush)? != self.library_sidecar {
            return Err(conflict(
                sidecar,
                "USB backup library metadata differs from the verified inventory",
            ));
        }
        Ok(())
    }

    pub(super) fn copy_verified(
        &self,
        from: &Path,
        to: &Path,
        allow_aliases: bool,
    ) -> io::Result<()> {
        for (name, entries) in self.directories() {
            if let Some(entries) = entries {
                copy_tree(&from.join(name), &to.join(name), entries)?;
            }
        }
        let sidecar = self.layout.sidecar_name();
        let destination = to.join(sidecar);
        if self.library_sidecar.is_some() {
            copy_file(&from.join(sidecar), &destination, true)?;
        } else if read_appledouble(&destination, false)?.is_some() {
            fs::remove_file(destination)?;
        }
        self.verify(to, true, allow_aliases)
    }
}

/// Verify and restore a Wavebox adoption backup onto a spare volume. Resume an
/// interrupted restore by selecting the same backup and volume again.
pub fn restore_usb_backup(backup: &Path, root: &Path) -> io::Result<()> {
    restore_with_checkpoint(backup, root, |_| Ok(()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RestoreStep {
    ContentsPublished,
    LibraryPublished,
}

fn restore_with_checkpoint(
    backup: &Path,
    root: &Path,
    mut checkpoint: impl FnMut(RestoreStep) -> io::Result<()>,
) -> io::Result<()> {
    let backup = backup.canonicalize()?;
    let root = root.canonicalize()?;
    if backup.starts_with(&root) || root.starts_with(&backup) || on_usb_volume(&root, &backup)? {
        return Err(conflict(
            root,
            "Choose a spare drive on a different volume from the backup",
        ));
    }
    let journal = root.join(RESTORE);
    let inventory = BackupInventory::read(&backup)?;
    inventory.verify(&backup, false, true)?;
    let library = inventory.layout.name();
    let sidecar = inventory.layout.sidecar_name();

    if file_type(&journal)?.is_none() {
        check_root_names(&root, &[])?;
        let stage = tempfile::Builder::new()
            .prefix(".wavebox-restore-")
            .tempdir_in(&root)?;
        inventory.copy_verified(&backup, stage.path(), true)?;
        inventory.write(stage.path())?;
        move_tree(stage.path(), &journal)?;
    }

    let manifest = journal.join(INVENTORY);
    if !file_type(&journal)?.is_some_and(|kind| kind.is_dir())
        || !file_type(&manifest)?.is_some_and(|kind| kind.is_file())
    {
        return Err(conflict(&journal, "Unrecognized Wavebox restore directory"));
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&manifest)?;
    lock.try_lock()
        .map_err(|error| conflict(&journal, format!("Cannot lock USB restore: {error}")))?;
    check_state_names(&journal, &[INVENTORY], &[CONTENTS, library])?;
    if BackupInventory::read(&journal)? != inventory {
        return Err(conflict(
            &journal,
            "Resume the restore with its original backup",
        ));
    }
    check_root_names(&root, &[RESTORE, CONTENTS, library])?;
    for (name, entries) in inventory.directories() {
        let staged = journal.join(name);
        let live = root.join(name);
        if file_type(&staged)?.is_some() {
            verify_directory(&staged, entries, false, true)?;
            if file_type(&live)?.is_some() {
                return Err(conflict(live, "Restore would replace existing files"));
            }
        } else {
            verify_directory(&live, entries, false, true)?;
        }
    }
    let staged_sidecar = journal.join(sidecar);
    let live_sidecar = root.join(sidecar);
    match (
        read_appledouble(&staged_sidecar, false)?,
        read_appledouble(&live_sidecar, false)?,
    ) {
        (Some(found), None) | (None, Some(found)) if Some(found) == inventory.library_sidecar => {}
        (None, None) if inventory.library_sidecar.is_none() => {}
        _ => {
            return Err(conflict(
                live_sidecar,
                "Restore would replace existing library metadata",
            ));
        }
    }

    // Publish Contents first so the deck cannot see a library until its audio is available.
    if file_type(&journal.join(CONTENTS))?.is_some() {
        move_tree(&journal.join(CONTENTS), &root.join(CONTENTS))?;
    }
    checkpoint(RestoreStep::ContentsPublished)?;
    if file_type(&journal.join(library))?.is_some() {
        move_tree(&journal.join(library), &root.join(library))?;
    }
    checkpoint(RestoreStep::LibraryPublished)?;
    // FAT can move the companion automatically with the primary directory.
    if file_type(&staged_sidecar)?.is_some() {
        move_tree(&staged_sidecar, &live_sidecar)?;
    }
    inventory.verify(&root, true, true)?;
    let cleanup = tempfile::Builder::new()
        .prefix(".wavebox-restored-")
        .tempdir_in(&root)?;
    move_tree(&journal, &cleanup.path().join(RESTORE))?;
    drop(lock);
    cleanup.close()?;
    sync_dir(&root)
}

fn verify_directory(
    path: &Path,
    expected: Option<&Tree>,
    flush: bool,
    allow_aliases: bool,
) -> io::Result<()> {
    let actual = read_tree(path, flush)?;
    if actual.as_ref() == expected {
        return Ok(());
    }
    if allow_aliases && let (Some(actual), Some(expected)) = (actual, expected) {
        return verify_tree_aliases(path, &actual, expected);
    }
    Err(conflict(
        path,
        "USB files differ from the verified backup inventory",
    ))
}

pub(in crate::export::managed) fn copy_tree(
    from: &Path,
    to: &Path,
    expected: &Tree,
) -> io::Result<()> {
    fs::create_dir(to)?;
    let sidecar = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("._"))
    };
    for (relative, digest) in expected {
        if digest.is_none() {
            fs::create_dir(to.join(relative))?;
        } else if !sidecar(relative) {
            copy_file(&from.join(relative), &to.join(relative), false)?;
        }
    }
    // Create normal files before restoring companions because macOS can
    // generate its own AppleDouble files while populating FAT volumes.
    for (relative, _) in expected
        .iter()
        .filter(|(path, digest)| digest.is_some() && sidecar(path))
    {
        copy_file(&from.join(relative), &to.join(relative), true)?;
    }
    let expected_sidecars = expected
        .iter()
        .filter(|(path, digest)| digest.is_some() && sidecar(path))
        .map(|(path, _)| entry_identity(&to.join(path)))
        .collect::<io::Result<HashSet<_>>>()?;
    let directories = std::iter::once(to.to_owned()).chain(
        expected
            .iter()
            .filter(|(_, digest)| digest.is_none())
            .map(|(path, _)| to.join(path)),
    );
    for directory in directories {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if sidecar(&path)
                && entry.file_type()?.is_file()
                && has_appledouble_header(&path)?
                && !expected_sidecars.contains(&entry_identity(&path)?)
            {
                fs::remove_file(path)?;
            }
        }
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path, companion: bool) -> io::Result<()> {
    if !file_type(from)?.is_some_and(|kind| kind.is_file()) {
        return Err(conflict(from, "USB backup file is missing"));
    }
    let mut input = File::open(from)?;
    let mut output = if companion
        && file_type(to)?.is_some_and(|kind| kind.is_file())
        && has_appledouble_header(to)?
    {
        File::create(to)?
    } else {
        File::create_new(to)?
    };
    io::copy(&mut input, &mut output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{super::OriginalUsb, *};

    #[test]
    fn usb_backup_restore_retries_an_interruption_and_rejects_existing_or_changed_files()
    -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let parent = tempfile::tempdir()?;
        let host = tempfile::tempdir_in(
            std::env::var_os("WAVEBOX_TEST_USB_BACKUP_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(std::env::temp_dir),
        )?;
        for (hidden, base) in [(false, "PIONEER"), (true, ".PIONEER")] {
            // The visible fixture also exercises a backup from a different filesystem.
            let source = tempfile::tempdir_in(if hidden { parent.path() } else { host.path() })?;
            let root = if hidden {
                crate::export_fixture_for_hfs_plus(source.path())
            } else {
                crate::export_fixture(source.path())
            }
            .map_err(|error| error.to_string())?;
            let companion = [0, 5, 0x16, 7, 0, 2, 0, 0, 90, 10];
            fs::write(root.join(format!("._{base}")), companion)?;
            let (preview, _) = OriginalUsb::inspect(&root)?;
            let backup = preview.back_up(host.path())?.path().to_owned();
            let spare = tempfile::tempdir_in(parent.path())?;
            let target = spare.path();
            fs::write(target.join("notes.txt"), b"personal notes")?;
            let library = target.join(base);
            let interrupt = |boundary| {
                move |step| {
                    if step == boundary {
                        Err(io::Error::other("simulated interruption"))
                    } else {
                        Ok(())
                    }
                }
            };
            let result =
                restore_with_checkpoint(&backup, target, interrupt(RestoreStep::ContentsPublished));
            assert_eq!(result.unwrap_err().to_string(), "simulated interruption");
            assert!(target.join(CONTENTS).exists());
            assert!(!library.exists());
            assert!(target.join(RESTORE).exists());
            let result =
                restore_with_checkpoint(&backup, target, interrupt(RestoreStep::LibraryPublished));
            assert_eq!(result.unwrap_err().to_string(), "simulated interruption");
            assert!(library.exists());
            restore_usb_backup(&backup, target)?;
            assert!(!target.join(RESTORE).exists());
            assert_eq!(fs::read(target.join("notes.txt"))?, b"personal notes");
            assert_eq!(fs::read(target.join(format!("._{base}")))?, companion);
            let restored = OriginalUsb::inspect(target)?.0;
            assert_eq!(restored.libraries.len(), 2);
            assert!(
                restored
                    .libraries
                    .iter()
                    .all(|library| library.track_count == 3)
            );
            let legacy = library.join("rekordbox/export.pdb");
            let old_legacy = fs::read(&legacy)?;
            assert!(restore_usb_backup(&backup, target).is_err());
            assert_eq!(fs::read(legacy)?, old_legacy);
            fs::write(backup.join(base).join("rekordbox/export.pdb"), b"changed")?;
            let another_spare = tempfile::tempdir_in(parent.path())?;
            assert!(restore_usb_backup(&backup, another_spare.path()).is_err());
            assert!(!another_spare.path().join(base).exists());
        }
        Ok(())
    }
}
