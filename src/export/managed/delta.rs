use std::{
    fs, io,
    path::{Component, Path},
};

use super::{Tree, conflict, file_type, move_tree, parent, read_audio_tree, sync_dir};

type Digest = [u8; 32];

/// The journal keeps inventories of both complete generations. Only the paths
/// whose digests differ take part in the per-file moves.
pub(in crate::export) struct AudioDelta<'a> {
    previous: &'a Tree,
    next: &'a Tree,
}

pub(in crate::export) enum AudioChange {
    Add(Digest),
    Update(Digest, Digest),
    Remove(Digest),
    Unchanged(Digest),
}

impl AudioChange {
    fn moves(self) -> Option<(Option<Digest>, Option<Digest>)> {
        match self {
            Self::Add(after) => Some((None, Some(after))),
            Self::Update(before, after) => Some((Some(before), Some(after))),
            Self::Remove(before) => Some((Some(before), None)),
            Self::Unchanged(_) => None,
        }
    }
}

impl<'a> AudioDelta<'a> {
    pub(in crate::export) fn new(previous: &'a Tree, next: &'a Tree) -> io::Result<Self> {
        // Empty former album directories remain owned. Avoid moving or pruning
        // them mid-update, and reject journal paths that could escape Contents.
        for (tree, other) in [(previous, next), (next, previous)] {
            for (path, digest) in tree {
                let ancestor = parent(path)?;
                if path.as_os_str().is_empty()
                    || !path
                        .components()
                        .all(|part| matches!(part, Component::Normal(_)))
                    || (!ancestor.as_os_str().is_empty() && tree.get(ancestor) != Some(&None))
                    || other
                        .get(path)
                        .is_some_and(|value| value.is_some() != digest.is_some())
                {
                    return Err(conflict(path, "invalid managed audio inventory entry"));
                }
            }
        }
        if previous
            .iter()
            .any(|(path, digest)| digest.is_none() && next.get(path) != Some(&None))
        {
            return Err(io::Error::other(
                "incremental sync cannot remove managed audio directories",
            ));
        }
        Ok(Self { previous, next })
    }

    pub(in crate::export) fn previous_audio(&self) -> &Tree {
        self.previous
    }

    pub(in crate::export) fn change(&self, path: &Path) -> Option<AudioChange> {
        let before = self.previous.get(path).copied().flatten();
        let after = self.next.get(path).copied().flatten();
        match (before, after) {
            (None, Some(after)) => Some(AudioChange::Add(after)),
            (Some(before), Some(after)) if before == after => Some(AudioChange::Unchanged(after)),
            (Some(before), Some(after)) => Some(AudioChange::Update(before, after)),
            (Some(before), None) => Some(AudioChange::Remove(before)),
            (None, None) => None,
        }
    }

    pub(in crate::export) fn removed(&self) -> impl Iterator<Item = &Path> {
        self.previous
            .keys()
            .map(|path| path.as_path())
            .filter(|path| matches!(self.change(path), Some(AudioChange::Remove(_))))
    }

    fn moves(&self) -> impl Iterator<Item = (&Path, (Option<Digest>, Option<Digest>))> {
        self.next
            .keys()
            .chain(
                self.previous
                    .keys()
                    .filter(|path| !self.next.contains_key(*path)),
            )
            .filter_map(|path| Some((path.as_path(), self.change(path)?.moves()?)))
    }

    pub(super) fn staged(&self) -> Tree {
        self.partial_tree(true)
    }

    fn backup(&self) -> Tree {
        self.partial_tree(false)
    }

    fn partial_tree(&self, staging: bool) -> Tree {
        let mut tree = Tree::new();
        for (path, (before, after)) in self.moves() {
            if let Some(digest) = if staging { after } else { before } {
                add_file(&mut tree, path, digest);
            }
        }
        tree
    }

    pub(super) fn apply(
        &self,
        live: &Path,
        staged: &Path,
        backup: &Path,
        mut moved: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let new_dirs = self
            .next
            .iter()
            .filter(|(path, value)| value.is_none() && !self.previous.contains_key(*path));
        for (path, _) in new_dirs {
            create_directory(&live.join(path))?;
        }
        let backup_tree = self.backup();
        if !backup_tree.is_empty() {
            create_directory(backup)?;
            for (path, digest) in backup_tree {
                if digest.is_none() {
                    create_directory(&backup.join(path))?;
                }
            }
        }
        for (path, (before, after)) in self.moves() {
            let audio = live.join(path);
            if before.is_some() {
                move_file(&audio, &backup.join(path))?;
                moved()?;
            }
            if after.is_some() {
                move_file(&staged.join(path), &audio)?;
                moved()?;
            }
        }
        Ok(())
    }

    pub(super) fn verify_backup(&self, backup: &Path) -> io::Result<()> {
        let expected = self.backup();
        let actual = read_audio_tree(backup, false, true)?;
        if (expected.is_empty() && actual.is_some())
            || (!expected.is_empty() && actual.as_ref() != Some(&expected))
        {
            return Err(conflict(backup, "previous managed audio changed"));
        }
        Ok(())
    }

    pub(super) fn verify_cleanup(&self, backup: &Path, remaining: &Tree) -> io::Result<()> {
        check_subset(backup, remaining, &self.backup())
    }

    pub(super) fn rollback(
        &self,
        live: &Path,
        live_tree: &Tree,
        staged: &Path,
        backup: &Path,
    ) -> io::Result<()> {
        let staged_tree = read_audio_tree(staged, false, true)?
            .ok_or_else(|| conflict(staged, "missing staged audio"))?;
        let backup_tree = read_audio_tree(backup, false, true)?.unwrap_or_default();
        check_subset(staged, &staged_tree, &self.staged())?;
        check_subset(backup, &backup_tree, &self.backup())?;
        for (path, value) in live_tree {
            if self.previous.get(path) != Some(value) && self.next.get(path) != Some(value) {
                return Err(conflict(
                    live.join(path),
                    "unrecognized audio during recovery",
                ));
            }
        }
        for (path, value) in self.previous {
            if self.change(path).and_then(AudioChange::moves).is_none()
                && live_tree.get(path) != Some(value)
            {
                return Err(conflict(
                    live.join(path),
                    "unchanged audio missing during recovery",
                ));
            }
        }

        let mut moves = Vec::new();
        for (path, (before, after)) in self.moves() {
            let current = live_tree.get(path).copied().flatten();
            let saved = backup_tree.get(path).copied().flatten();
            let pending = staged_tree.get(path).copied().flatten();
            let returning_new = after.is_some() && current == after;
            let restoring_old = before.is_some() && saved == before;
            let old_copies =
                usize::from(restoring_old) + usize::from(before.is_some() && current == before);
            let new_copies =
                usize::from(returning_new) + usize::from(after.is_some() && pending == after);
            if old_copies != usize::from(before.is_some())
                || new_copies != usize::from(after.is_some())
            {
                return Err(conflict(
                    live.join(path),
                    "cannot locate both managed generations",
                ));
            }
            moves.push((path, returning_new, restoring_old));
        }
        for (path, returning_new, restoring_old) in moves {
            if returning_new {
                move_file(&live.join(path), &staged.join(path))?;
            }
            if restoring_old {
                move_file(&backup.join(path), &live.join(path))?;
            }
        }
        for (path, _) in live_tree
            .iter()
            .rev()
            .filter(|(path, value)| value.is_none() && !self.previous.contains_key(*path))
        {
            let directory = live.join(path);
            fs::remove_dir(&directory)?;
            sync_dir(parent(&directory)?)?;
        }
        Ok(())
    }
}

pub(in crate::export) fn existing_audio_path<'a>(
    contents: &Path,
    inventory: &'a Tree,
    relative: &'a Path,
) -> io::Result<&'a Path> {
    let requested = contents.join(relative);
    if !inventory.contains_key(relative)
        && file_type(&requested)?.is_some_and(|kind| kind.is_file())
    {
        for (path, digest) in inventory {
            if digest.is_some() && same_file::is_same_file(&requested, contents.join(path))? {
                return Ok(path);
            }
        }
    }
    Ok(relative)
}

pub(in crate::export) fn add_file(tree: &mut Tree, path: &Path, digest: Digest) {
    tree.insert(path.to_path_buf(), Some(digest));
    for parent in path
        .ancestors()
        .skip(1)
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        tree.insert(parent.to_path_buf(), None);
    }
}

fn create_directory(path: &Path) -> io::Result<()> {
    fs::create_dir(path)?;
    sync_dir(parent(path)?)
}

fn check_subset(root: &Path, actual: &Tree, expected: &Tree) -> io::Result<()> {
    if let Some((path, _)) = actual
        .iter()
        .find(|(path, value)| expected.get(*path) != Some(value))
    {
        return Err(conflict(
            root.join(path),
            "unrecognized managed audio during recovery",
        ));
    }
    Ok(())
}

fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if !file_type(from)?.is_some_and(|kind| kind.is_file()) {
        return Err(conflict(from, "expected a regular managed audio file"));
    }
    move_tree(from, to)
}
