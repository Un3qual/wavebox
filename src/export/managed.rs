use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, File, FileType, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

const CONTENTS: &str = "Contents";
const STATE: &str = ".wavebox";
const LOCK: &str = "lock-v1";
const SIGNATURE: &[u8] = b"Wavebox managed export v1\n";
const CURRENT: &str = "current.json";
const TRANSACTION: &str = "transaction";
const CLEANUP: &str = "cleanup";
const CANDIDATE: &str = "candidate";
const BACKUP: &str = "previous-library";
const INTENT: &str = "intent.json";
const COMMITTED: &str = "committed";
const COMMIT_RECORD: &[u8] = b"committed\n";

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Layout {
    Visible,
    HfsPlus,
}

impl Layout {
    fn name(self) -> &'static str {
        match self {
            Self::Visible => "PIONEER",
            Self::HfsPlus => ".PIONEER",
        }
    }
}

// Directories have no digest. Recording them also catches extra empty directories.
type Tree = BTreeMap<PathBuf, Option<[u8; 32]>>;

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    layout: Layout,
    audio: Tree,
    library: Tree,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    previous: Option<Inventory>,
    next: Inventory,
}

struct Destination {
    root: PathBuf,
    state: PathBuf,
    _lock: File,
}

pub(crate) fn publish_managed_export(
    destination: &Path,
    library_dir: &str,
    build: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let layout = match library_dir {
        "PIONEER" => Layout::Visible,
        ".PIONEER" => Layout::HfsPlus,
        _ => return Err("unknown USB library layout".into()),
    };
    let root = destination.canonicalize()?;
    let destination = Destination::open(root, true)?.ok_or("missing Wavebox state")?;
    destination.recover()?;
    let transaction = destination.state.join(TRANSACTION);
    let previous = destination.current()?;
    if previous
        .as_ref()
        .is_some_and(|current| current.layout != layout)
    {
        return Err(conflict(library_dir, "managed layout differs").into());
    }
    verify_live(&destination.root, previous.as_ref())?;
    fs::create_dir(&transaction)?;
    sync_dir(&destination.state)?;
    let candidate = transaction.join(CANDIDATE);
    fs::create_dir(&candidate)?;
    if let Err(error) = build(&candidate) {
        destination.retire(&transaction)?;
        return Err(error);
    }
    let next = Inventory {
        layout,
        audio: read_tree(&candidate.join(CONTENTS), true)?
            .ok_or_else(|| conflict(&candidate, "missing staged audio"))?,
        library: read_tree(&candidate.join(library_dir), true)?
            .ok_or_else(|| conflict(&candidate, "missing staged library"))?,
    };
    sync_dir(&candidate)?;
    if previous
        .as_ref()
        .is_some_and(|current| current.audio != next.audio)
    {
        destination.retire(&transaction)?;
        return Err(conflict(&destination.root, "managed fixture audio differs").into());
    }
    verify_live(&destination.root, previous.as_ref())?;
    let intent = Intent { previous, next };
    write_json(&transaction.join(INTENT), &intent)?;
    if intent.previous.is_some() {
        move_tree(
            &destination.root.join(library_dir),
            &transaction.join(BACKUP),
        )?;
    } else {
        move_tree(&candidate.join(CONTENTS), &destination.root.join(CONTENTS))?;
    }
    move_tree(
        &candidate.join(library_dir),
        &destination.root.join(library_dir),
    )?;
    write_record(&transaction.join(COMMITTED), COMMIT_RECORD)?;
    destination.finish_commit(&transaction, &intent.next)?;
    Ok(())
}

/// Restore a complete export if a managed USB update was interrupted.
pub fn recover_managed_export(destination: &Path) -> Result<(), Box<dyn Error>> {
    let root = destination.canonicalize()?;
    if let Some(destination) = Destination::open(root, false)? {
        destination.recover()?;
    }
    Ok(())
}

impl Destination {
    fn open(root: PathBuf, create: bool) -> io::Result<Option<Self>> {
        check_root_names(&root, &[".wavebox", CONTENTS, "PIONEER", ".PIONEER"])?;
        let state = root.join(STATE);
        if file_type(&state)?.is_none() {
            if !create {
                return Ok(None);
            }
            verify_live(&root, None)?;
            let initial = tempfile::Builder::new()
                .prefix(".wavebox-init-")
                .tempdir_in(&root)?;
            write_record(&initial.path().join(LOCK), SIGNATURE)?;
            match fs::rename(initial.path(), &state) {
                Ok(()) => {
                    drop(initial.keep());
                    sync_dir(&root)?;
                }
                Err(error) => {
                    if file_type(&state)?.is_none() {
                        return Err(error);
                    }
                }
            }
        }
        if !file_type(&state)?.is_some_and(|kind| kind.is_dir()) {
            return Err(conflict(&state, "unrecognized Wavebox state directory"));
        }
        let lock_path = state.join(LOCK);
        if !file_type(&lock_path)?.is_some_and(|kind| kind.is_file())
            || fs::read(&lock_path)? != SIGNATURE
        {
            return Err(conflict(&state, "unrecognized Wavebox state directory"));
        }
        let lock = OpenOptions::new().read(true).write(true).open(&lock_path)?;
        lock.try_lock()
            .map_err(|error| conflict(&lock_path, format!("cannot lock export: {error}")))?;
        check_state_names(
            &state,
            &[LOCK, CURRENT, "current.pending", TRANSACTION, CLEANUP],
        )?;
        Ok(Some(Self {
            root,
            state,
            _lock: lock,
        }))
    }

    fn current(&self) -> io::Result<Option<Inventory>> {
        read_json(&self.state.join(CURRENT))
    }

    fn finish_commit(&self, transaction: &Path, next: &Inventory) -> io::Result<()> {
        verify_live(&self.root, Some(next))?;
        write_json(&self.state.join(CURRENT), next)?;
        self.retire(transaction)
    }

    fn recover(&self) -> io::Result<()> {
        let current = self.current()?;
        let transaction = self.state.join(TRANSACTION);
        let cleanup = self.state.join(CLEANUP);
        let active = file_type(&transaction)?;
        if let Some(kind) = file_type(&cleanup)? {
            if !kind.is_dir() || active.is_some() {
                return Err(conflict(&cleanup, "ambiguous export cleanup"));
            }
            verify_live(&self.root, current.as_ref())?;
            fs::remove_dir_all(&cleanup)?;
            return sync_dir(&self.state);
        }
        let Some(kind) = active else {
            return verify_live(&self.root, current.as_ref());
        };
        if !kind.is_dir() {
            return Err(conflict(&transaction, "unexpected export transaction type"));
        }
        check_state_names(
            &transaction,
            &[
                CANDIDATE,
                BACKUP,
                INTENT,
                "intent.pending",
                COMMITTED,
                "committed.pending",
            ],
        )?;
        let committed = match file_type(&transaction.join(COMMITTED))? {
            None => false,
            Some(kind)
                if kind.is_file() && fs::read(transaction.join(COMMITTED))? == COMMIT_RECORD =>
            {
                true
            }
            Some(_) => return Err(conflict(&transaction, "invalid export commit record")),
        };
        let Some(intent) = read_json::<Intent>(&transaction.join(INTENT))? else {
            if committed || file_type(&transaction.join(BACKUP))?.is_some() {
                return Err(conflict(
                    &transaction,
                    "missing journal for a published change",
                ));
            }
            verify_live(&self.root, current.as_ref())?;
            return self.retire(&transaction);
        };
        let current_matches =
            current == intent.previous || (committed && current.as_ref() == Some(&intent.next));
        let consistent = intent.previous.as_ref().is_none_or(|previous| {
            previous.layout == intent.next.layout && previous.audio == intent.next.audio
        });
        if !current_matches || !consistent {
            return Err(conflict(
                &transaction,
                "export journal contradicts the ownership record",
            ));
        }
        if committed {
            return self.finish_commit(&transaction, &intent.next);
        }
        self.rollback(&transaction, &intent)?;
        verify_live(&self.root, intent.previous.as_ref())?;
        self.retire(&transaction)
    }

    fn rollback(&self, transaction: &Path, intent: &Intent) -> io::Result<()> {
        let library_dir = intent.next.layout.name();
        check_root_names(&self.root, &[STATE, CONTENTS, library_dir])?;
        let candidate = transaction.join(CANDIDATE);
        if !file_type(&candidate)?.is_some_and(|kind| kind.is_dir()) {
            return Err(conflict(
                &candidate,
                "missing staging directory for rollback",
            ));
        }
        let audio = self.root.join(CONTENTS);
        let library = self.root.join(library_dir);
        let backup = transaction.join(BACKUP);
        let live_audio = read_tree(&audio, false)?;
        let live_library = read_tree(&library, false)?;
        let backup_inventory = read_tree(&backup, false)?;

        if let Some(previous) = &intent.previous {
            if live_audio.as_ref() != Some(&previous.audio) {
                return Err(conflict(&audio, "managed audio changed during the update"));
            }
            match backup_inventory {
                Some(found) if found == previous.library => {
                    if check_rollback_move(
                        &library,
                        live_library.as_ref(),
                        &intent.next.library,
                        &candidate.join(library_dir),
                    )? {
                        move_tree(&library, &candidate.join(library_dir))?;
                    }
                    move_tree(&backup, &library)?;
                }
                None if live_library.as_ref() == Some(&previous.library) => {}
                _ => {
                    return Err(conflict(
                        &library,
                        "cannot locate the previous export library",
                    ));
                }
            }
        } else {
            if backup_inventory.is_some() {
                return Err(conflict(&backup, "unexpected backup for the first export"));
            }
            let staged_library = candidate.join(library_dir);
            let staged_audio = candidate.join(CONTENTS);
            let undo_library = check_rollback_move(
                &library,
                live_library.as_ref(),
                &intent.next.library,
                &staged_library,
            )?;
            let undo_audio = check_rollback_move(
                &audio,
                live_audio.as_ref(),
                &intent.next.audio,
                &staged_audio,
            )?;
            if undo_library {
                move_tree(&library, &staged_library)?;
            }
            if undo_audio {
                move_tree(&audio, &staged_audio)?;
            }
        }
        Ok(())
    }

    fn retire(&self, transaction: &Path) -> io::Result<()> {
        // Remove the journal from the active name before deleting its contents.
        let cleanup = self.state.join(CLEANUP);
        move_tree(transaction, &cleanup)?;
        fs::remove_dir_all(&cleanup)?;
        sync_dir(&self.state)
    }
}

fn check_rollback_move(
    source: &Path,
    found: Option<&Tree>,
    expected: &Tree,
    staged: &Path,
) -> io::Result<bool> {
    match found {
        None => Ok(false),
        Some(tree) if tree == expected && file_type(staged)?.is_none() => Ok(true),
        Some(_) => Err(conflict(
            source,
            "cannot identify an uncommitted export tree",
        )),
    }
}

fn check_state_names(directory: &Path, allowed: &[&str]) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if allowed.iter().any(|allowed| name == *allowed) {
            continue;
        }
        // macOS can store filesystem metadata beside our state files on FAT.
        let sidecar_for = name.to_str().and_then(|name| name.strip_prefix("._"));
        if sidecar_for.is_some_and(|name| allowed.contains(&name))
            && entry.file_type()?.is_file()
            && has_appledouble_header(&entry.path())?
        {
            continue;
        }
        return Err(conflict(entry.path(), "unexpected file in Wavebox state"));
    }
    Ok(())
}

fn has_appledouble_header(path: &Path) -> io::Result<bool> {
    let mut header = [0; 8];
    match File::open(path)?.read_exact(&mut header) {
        Ok(()) => Ok(header == [0, 5, 0x16, 7, 0, 2, 0, 0]),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

fn verify_live(root: &Path, inventory: Option<&Inventory>) -> io::Result<()> {
    match inventory {
        Some(current) => {
            check_root_names(root, &[STATE, CONTENTS, current.layout.name()])?;
            let library = root.join(current.layout.name());
            let audio = root.join(CONTENTS);
            if read_tree(&library, false)?.as_ref() != Some(&current.library) {
                return Err(conflict(&library, "managed library files differ"));
            }
            if read_tree(&audio, false)?.as_ref() != Some(&current.audio) {
                return Err(conflict(&audio, "managed audio files differ"));
            }
        }
        None => check_root_names(root, &[STATE])?,
    }
    Ok(())
}

fn check_root_names(root: &Path, allowed: &[&str]) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if [STATE, CONTENTS, "PIONEER", ".PIONEER"]
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(OsStr::new(reserved)))
            && !allowed.iter().any(|allowed| name == *allowed)
        {
            return Err(conflict(entry.path(), "unowned or conflicting export path"));
        }
    }
    Ok(())
}

fn read_tree(path: &Path, flush: bool) -> io::Result<Option<Tree>> {
    let Some(kind) = file_type(path)? else {
        return Ok(None);
    };
    if !kind.is_dir() {
        return Err(conflict(path, "expected a directory"));
    }
    let mut tree = Tree::new();
    read_entries(path, Path::new(""), &mut tree, flush)?;
    Ok(Some(tree))
}

fn read_entries(directory: &Path, relative: &Path, tree: &mut Tree, flush: bool) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let relative = relative.join(entry.file_name());
        if kind.is_dir() {
            read_entries(&entry.path(), &relative, tree, flush)?;
            tree.insert(relative, None);
        } else if kind.is_file() {
            let mut file = File::open(entry.path())?;
            let mut hash = Sha256::new();
            io::copy(&mut file, &mut hash)?;
            if flush {
                file.sync_all()?;
            }
            tree.insert(relative, Some(hash.finalize().into()));
        } else {
            return Err(conflict(
                entry.path(),
                "unexpected file type in export tree",
            ));
        }
    }
    if flush {
        sync_dir(directory)?;
    }
    Ok(())
}

fn file_type(path: &Path) -> io::Result<Option<FileType>> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match file_type(path)? {
        None => Ok(None),
        Some(kind) if kind.is_file() => serde_json::from_reader(File::open(path)?)
            .map(Some)
            .map_err(|error| conflict(path, format!("invalid export state: {error}"))),
        Some(_) => Err(conflict(path, "unexpected export state file type")),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    write_record(path, &serde_json::to_vec(value)?)
}

fn write_record(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = parent(path)?;
    let pending = path.with_extension("pending");
    if let Some(kind) = file_type(&pending)? {
        if !kind.is_file() {
            return Err(conflict(&pending, "unexpected export state file type"));
        }
        fs::remove_file(&pending)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(pending, path)?;
    sync_dir(directory)
}

fn move_tree(from: &Path, to: &Path) -> io::Result<()> {
    if file_type(to)?.is_some() {
        return Err(conflict(to, "export move would replace an existing path"));
    }
    fs::rename(from, to)?;
    sync_dir(parent(to)?)?;
    sync_dir(parent(from)?)
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| conflict(path, "missing parent"))
}

fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn conflict(path: impl AsRef<Path>, reason: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}: {reason}", path.as_ref().display()))
}
