use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Component, Path},
};

use super::{Tree, conflict, file_type, move_tree, parent, read_audio_tree, sync_dir};

type Digest = [u8; 32];

/// The journal keeps inventories of both complete generations. Only the paths
/// whose digests differ take part in the per-file moves.
pub(super) struct AudioDelta<'a> {
    previous: &'a Tree,
    next: &'a Tree,
    files: BTreeMap<&'a Path, (Option<Digest>, Option<Digest>)>,
}

impl<'a> AudioDelta<'a> {
    pub(super) fn new(previous: &'a Tree, next: &'a Tree) -> io::Result<Self> {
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
        let mut files = BTreeMap::<_, (Option<Digest>, Option<Digest>)>::new();
        for (path, digest) in previous {
            if let Some(digest) = digest {
                files.entry(path.as_path()).or_default().0 = Some(*digest);
            }
        }
        for (path, digest) in next {
            if let Some(digest) = digest {
                files.entry(path.as_path()).or_default().1 = Some(*digest);
            }
        }
        files.retain(|_, (before, after)| before != after);
        Ok(Self {
            previous,
            next,
            files,
        })
    }

    pub(super) fn staged(&self) -> Tree {
        self.partial_tree(true)
    }

    fn backup(&self) -> Tree {
        self.partial_tree(false)
    }

    fn partial_tree(&self, staging: bool) -> Tree {
        let mut tree = Tree::new();
        for (&path, &(before, after)) in &self.files {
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
        for (&path, &(before, after)) in &self.files {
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

    pub(super) fn rollback(&self, live: &Path, staged: &Path, backup: &Path) -> io::Result<()> {
        let live_tree = read_audio_tree(live, false, true)?
            .ok_or_else(|| conflict(live, "missing live audio"))?;
        let staged_tree = read_audio_tree(staged, false, true)?
            .ok_or_else(|| conflict(staged, "missing staged audio"))?;
        let backup_tree = read_audio_tree(backup, false, true)?.unwrap_or_default();
        check_subset(staged, &staged_tree, &self.staged())?;
        check_subset(backup, &backup_tree, &self.backup())?;
        for (path, value) in &live_tree {
            if self.previous.get(path) != Some(value) && self.next.get(path) != Some(value) {
                return Err(conflict(
                    live.join(path),
                    "unrecognized audio during recovery",
                ));
            }
        }
        for (path, value) in self.previous {
            if !self.files.contains_key(path.as_path()) && live_tree.get(path) != Some(value) {
                return Err(conflict(
                    live.join(path),
                    "unchanged audio missing during recovery",
                ));
            }
        }

        let mut moves = Vec::new();
        for (&path, &(before, after)) in &self.files {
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
        let new_dirs: BTreeSet<_> = live_tree
            .iter()
            .filter(|(path, value)| value.is_none() && !self.previous.contains_key(*path))
            .map(|(path, _)| path)
            .collect();
        for path in new_dirs.into_iter().rev() {
            let directory = live.join(path);
            fs::remove_dir(&directory)?;
            sync_dir(parent(&directory)?)?;
        }
        Ok(())
    }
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
