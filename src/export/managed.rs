use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, File, FileType, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

pub(crate) mod adoption;
pub(crate) mod cleanup;
mod delta;
mod player;
pub(super) use delta::{AudioChange, AudioDelta, add_file, existing_audio_path};

#[cfg(test)]
mod tests;

const CONTENTS: &str = "Contents";
const MANAGED_AUDIO: &str = "Wavebox";
const STATE: &str = ".wavebox";
const RESTORE: &str = ".wavebox-restore";
const LOCK: &str = "lock-v1";
const SIGNATURE: &[u8] = b"Wavebox managed export v1\n";
const CURRENT: &str = "current.json";
const TRANSACTION: &str = "transaction";
const CLEANUP: &str = "cleanup";
const CANDIDATE: &str = "candidate";
const BACKUP: &str = "previous-library";
const LIBRARY_SIDECAR_BACKUP: &str = "previous-library-appledouble";
const AUDIO_BACKUP: &str = "previous-audio";
const INTENT: &str = "intent.json";
const COMMITTED: &str = "committed";
const COMMIT_RECORD: &[u8] = b"committed\n";
const NEXT: &str = "next.json";
const TRANSACTION_OWNER: &str = "transaction-v1";
const APPLEDOUBLE_HEADER: [u8; 8] = [0, 5, 0x16, 7, 0, 2, 0, 0];
const TRANSACTION_FILES: &[&str] = &[
    LIBRARY_SIDECAR_BACKUP,
    TRANSACTION_OWNER,
    "transaction-v1.pending",
    INTENT,
    "intent.pending",
    NEXT,
    "next.pending",
    COMMITTED,
    "committed.pending",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Staging,
    Journaled,
    LibrarySidecarMove,
    FirstMove,
    AudioMove,
    Installed,
    Committed,
    Recorded,
    Retired,
}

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

    fn sidecar_name(self) -> &'static str {
        match self {
            Self::Visible => "._PIONEER",
            Self::HfsPlus => "._.PIONEER",
        }
    }
}

// Directories have no digest. Recording them also catches extra empty directories.
pub(super) type Tree = BTreeMap<PathBuf, Option<[u8; 32]>>;

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    layout: Layout,
    audio: Tree,
    library: Tree,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    audio_ignores_sidecars: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    player_edits: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    one_library_player_edits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    one_library_v1: Option<player::onelibrary::Baseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    scoped_audio: bool,
    // The first sync journals the original library without claiming it as a Wavebox export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adoption_original_contents: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adoption_library_sidecar: Option<[u8; 32]>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    previous: Option<Inventory>,
    next: Inventory,
    #[serde(default)]
    incremental_audio: bool,
}

struct Destination {
    root: PathBuf,
    state: PathBuf,
    _lock: File,
}

/// Read-only record of the destination that was open when a sync was previewed.
pub(super) struct SyncTarget {
    root: PathBuf,
    handle: same_file::Handle,
    layout: Layout,
    previous: Option<Inventory>,
    reviewed_library: Option<Tree>,
    player_edits: bool,
    one_library_player_edits: bool,
    pub(super) fixture: bool,
}

impl SyncTarget {
    pub(super) fn inspect(path: &Path, hfs_plus: bool) -> io::Result<Self> {
        Self::inspect_with_cleanup(path, hfs_plus, &[], false)
    }

    pub(super) fn inspect_fixture(path: &Path, hfs_plus: bool) -> io::Result<Self> {
        Self::inspect_with_cleanup(path, hfs_plus, &[], true)
    }

    fn inspect_with_cleanup(
        path: &Path,
        hfs_plus: bool,
        remove_modern: &[i64],
        fixture: bool,
    ) -> io::Result<Self> {
        let root = path.canonicalize()?;
        let handle = same_file::Handle::from_path(&root)?;
        let layout = if hfs_plus {
            Layout::HfsPlus
        } else {
            Layout::Visible
        };
        let previous = if let Some(destination) = Destination::open(root.clone(), false)? {
            for name in [TRANSACTION, CLEANUP] {
                if file_type(&destination.state.join(name))?.is_some() {
                    return Err(conflict(
                        &root,
                        "recover the unfinished Wavebox sync before previewing another",
                    ));
                }
            }
            destination.current()?
        } else {
            None
        };
        verify_layout(&root, previous.as_ref(), layout)?;
        let mut reviewed_library = None;
        let mut player_edits = false;
        let mut one_library_player_edits = false;
        if let Some(previous) = &previous {
            if previous.is_adoption() {
                return Err(conflict(
                    &root,
                    "Use Adopt Rekordbox USB to preview this device",
                ));
            }
            check_root_names(&root, &[STATE, CONTENTS, layout.name()])?;
            let library = root.join(layout.name());
            let audio = root.join(CONTENTS);
            if fixture && previous.audio_ignores_sidecars {
                return Err(conflict(&root, "Use catalog Sync for this USB"));
            }
            verify_audio(&audio, previous)?;
            let live = read_tree(&library, false)?
                .ok_or_else(|| conflict(&library, "managed library is missing"))?;
            player_edits = previous.player_edits;
            one_library_player_edits = previous.one_library_player_edits;
            if live != previous.library {
                if fixture {
                    return Err(conflict(&library, "managed library files differ"));
                }
                let changes = player::changed(
                    &library,
                    &previous.library,
                    &live,
                    previous.one_library_v1.as_ref(),
                    remove_modern,
                )?;
                player_edits |= changes.legacy;
                one_library_player_edits |= changes.one_library;
                reviewed_library = Some(live);
            }
            if !fixture
                && !previous.audio_ignores_sidecars
                && read_audio_tree(&audio, false, true)?.as_ref() != Some(&previous.audio)
            {
                return Err(conflict(
                    &root,
                    "this older fixture export cannot be converted to managed catalog sync; choose a fresh destination",
                ));
            }
        } else {
            verify_live(&root, None)?;
        }
        Ok(Self {
            root,
            handle,
            layout,
            previous,
            reviewed_library,
            player_edits,
            one_library_player_edits,
            fixture,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.root
    }

    pub(super) fn library_dir(&self) -> &'static str {
        self.layout.name()
    }

    pub(super) fn has_player_edits(&self) -> bool {
        self.player_edits || self.one_library_player_edits
    }

    pub(super) fn edited_formats(&self) -> impl Iterator<Item = crate::UsbLibraryFormat> {
        self.player_edits
            .then_some(crate::UsbLibraryFormat::DeviceLibrary)
            .into_iter()
            .chain(
                self.one_library_player_edits
                    .then_some(crate::UsbLibraryFormat::OneLibrary),
            )
    }

    pub(super) fn verify_player_snapshot(&self) -> io::Result<()> {
        if let Some(previous) = &self.previous {
            let library = self.root.join(self.layout.name());
            verify_tree(
                &library,
                self.reviewed_library.as_ref().unwrap_or(&previous.library),
                "the device library changed since preview",
            )?;
        }
        Ok(())
    }

    pub(super) fn previous_audio(&self) -> Option<&Tree> {
        self.previous.as_ref().map(|inventory| &inventory.audio)
    }

    pub(super) fn managed_library(&self) -> Option<&Tree> {
        let previous = self
            .previous
            .as_ref()
            .filter(|inventory| !inventory.is_adoption())?;
        Some(self.reviewed_library.as_ref().unwrap_or(&previous.library))
    }

    pub(super) fn publish(
        self,
        next_audio: Tree,
        build: impl FnOnce(&Path, &AudioDelta<'_>) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        let publication = if self.fixture {
            Publication::Fixture(next_audio)
        } else {
            Publication::CatalogSync(next_audio)
        };
        self.publish_with_checkpoint(publication, build, |_| Ok(()))
    }

    fn publish_with_checkpoint(
        mut self,
        publication: Publication,
        build: impl FnOnce(&Path, &AudioDelta<'_>) -> Result<(), Box<dyn Error>>,
        checkpoint: impl FnMut(Boundary) -> io::Result<()>,
    ) -> Result<(), Box<dyn Error>> {
        if same_file::Handle::from_path(&self.root)? != self.handle {
            return Err(conflict(&self.root, "the sync destination changed since preview").into());
        }
        let destination = Destination::open(self.root.clone(), self.previous.is_none())?
            .ok_or_else(|| conflict(&self.root, "the Wavebox sync changed since preview"))?;
        if same_file::Handle::from_path(&self.root)? != self.handle
            || destination.current()? != self.previous
            || file_type(&destination.state.join(TRANSACTION))?.is_some()
            || file_type(&destination.state.join(CLEANUP))?.is_some()
        {
            return Err(conflict(&self.root, "the Wavebox sync changed since preview").into());
        }
        if let (Some(previous), Some(library)) = (&mut self.previous, self.reviewed_library.take())
        {
            previous.library = library;
            previous.player_edits = self.player_edits;
            previous.one_library_player_edits = self.one_library_player_edits;
            // Adopt only the exact approved snapshot under the writer lock. It
            // becomes the complete previous generation if publication rolls back.
            verify_live(&self.root, Some(previous))?;
            write_json(&destination.state.join(CURRENT), previous)?;
        }
        publish(
            destination,
            self.previous,
            self.layout,
            publication,
            build,
            checkpoint,
            || Ok(()),
        )
    }
}

enum Publication {
    Fixture(Tree),
    CatalogSync(Tree),
    PlaylistCleanup(Tree),
}

impl Inventory {
    fn is_adoption(&self) -> bool {
        self.adoption_original_contents.is_some()
    }
}

fn verify_layout(root: &Path, previous: Option<&Inventory>, layout: Layout) -> io::Result<()> {
    if previous.is_some_and(|current| current.layout != layout) {
        return Err(conflict(root.join(layout.name()), "managed layout differs"));
    }
    Ok(())
}

fn publish(
    destination: Destination,
    previous: Option<Inventory>,
    layout: Layout,
    publication: Publication,
    build: impl FnOnce(&Path, &AudioDelta<'_>) -> Result<(), Box<dyn Error>>,
    mut checkpoint: impl FnMut(Boundary) -> io::Result<()>,
    verify_approval: impl FnOnce() -> io::Result<()>,
) -> Result<(), Box<dyn Error>> {
    let library_dir = layout.name();
    let playlist_cleanup = matches!(&publication, Publication::PlaylistCleanup(_));
    let audio_ignores_sidecars = !matches!(&publication, Publication::Fixture(_));
    let audio = match publication {
        Publication::Fixture(audio)
        | Publication::CatalogSync(audio)
        | Publication::PlaylistCleanup(audio) => audio,
    };
    verify_layout(&destination.root, previous.as_ref(), layout)?;
    verify_live(&destination.root, previous.as_ref())?;
    let transaction = destination.state.join(TRANSACTION);
    fs::create_dir(&transaction)?;
    sync_dir(&destination.state)?;
    write_record(&transaction.join(TRANSACTION_OWNER), SIGNATURE)?;
    let candidate = transaction.join(CANDIDATE);
    fs::create_dir(&candidate)?;
    let stage = (|| {
        let empty = Tree::new();
        let previous_audio = previous.as_ref().map_or(&empty, |record| &record.audio);
        let delta = AudioDelta::new(previous_audio, &audio)?;
        build(&candidate, &delta)?;
        let scoped_audio = previous
            .as_ref()
            .is_some_and(|inventory| inventory.scoped_audio);
        let adoption = previous.as_ref().is_some_and(Inventory::is_adoption);
        let staged_contents = candidate.join(CONTENTS);
        let staged_audio = read_audio_tree(&staged_contents, true, audio_ignores_sidecars)?
            .ok_or_else(|| conflict(&candidate, "missing staged audio"))?;
        let incremental_audio = previous.is_some();
        let staged_delta = incremental_audio.then(|| delta.staged());
        let expected_audio = staged_delta.as_ref().unwrap_or(&audio);
        if expected_audio != &staged_audio {
            if audio_ignores_sidecars || incremental_audio {
                return Err(
                    conflict(&candidate, "staged audio differs from the sync preview").into(),
                );
            }
            // Native FAT metadata belongs to the exact fixture inventory, but
            // only primary files were supplied by the catalog preview.
            let mut primary_audio = staged_audio.clone();
            for (path, digest) in &staged_audio {
                if digest.is_some() && is_appledouble_companion(&staged_contents.join(path))? {
                    primary_audio.remove(path);
                }
            }
            if &primary_audio != expected_audio {
                verify_tree_aliases(&staged_contents, &primary_audio, expected_audio)?;
            }
        }
        let audio = if incremental_audio {
            audio
        } else {
            staged_audio
        };
        let stage_library = candidate.join(library_dir);
        if !playlist_cleanup
            && audio_ignores_sidecars
            && !adoption
            && let Some(previous) = &previous
        {
            player::preserve(
                &destination.root.join(library_dir),
                &stage_library,
                &previous.library,
            )?;
        }
        let retained_settings = if let Some(previous) = &previous {
            player::preserve_settings(
                &destination.root.join(library_dir),
                &stage_library,
                &previous.library,
            )?
        } else {
            Tree::new()
        };
        let library = read_tree(&stage_library, true)?
            .ok_or_else(|| conflict(&candidate, "missing staged library"))?;
        if retained_settings
            .iter()
            .any(|(path, digest)| library.get(path) != Some(digest))
        {
            return Err(conflict(&stage_library, "My Settings changed during staging").into());
        }
        if audio_ignores_sidecars
            && !adoption
            && let Some(previous) = &previous
            && !player::verify_sidecars(&previous.library, &library)
        {
            return Err(conflict(&stage_library, "player files changed during staging").into());
        }
        let one_library_v1 = if audio_ignores_sidecars {
            library
                .get(Path::new(player::onelibrary::DATABASE))
                .and_then(Option::as_ref)
                .map(|digest| {
                    player::onelibrary::Baseline::record(&stage_library, digest, playlist_cleanup)
                })
                .transpose()?
        } else {
            None
        };
        let generation = tempfile::Builder::new()
            .rand_bytes(16)
            .tempdir_in(&candidate)?;
        let generation_id = generation
            .path()
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or("missing export generation ID")?
            .to_owned();
        generation.close()?;
        sync_dir(&candidate)?;
        Ok::<_, Box<dyn Error>>((
            Inventory {
                layout,
                audio,
                library,
                audio_ignores_sidecars,
                player_edits: playlist_cleanup
                    && previous.as_ref().is_some_and(|old| old.player_edits),
                one_library_player_edits: playlist_cleanup
                    && previous
                        .as_ref()
                        .is_some_and(|old| old.one_library_player_edits),
                one_library_v1,
                generation: Some(generation_id),
                scoped_audio,
                adoption_original_contents: None,
                adoption_library_sidecar: None,
            },
            incremental_audio,
        ))
    })();
    let (next, incremental_audio) = match stage {
        Ok(staged) => staged,
        Err(error) => {
            destination.retire(&transaction)?;
            return Err(error);
        }
    };
    checkpoint(Boundary::Staging)?;
    if let Err(error) =
        verify_live(&destination.root, previous.as_ref()).and_then(|()| verify_approval())
    {
        destination.retire(&transaction)?;
        return Err(error.into());
    }
    let intent = Intent {
        previous,
        next,
        incremental_audio,
    };
    let delta = intent.audio_delta()?;
    write_json(&transaction.join(NEXT), &intent.next)?;
    write_json(&transaction.join(INTENT), &intent)?;
    checkpoint(Boundary::Journaled)?;
    let live_audio = destination.root.join(CONTENTS);
    if intent.previous.is_some() {
        if let Some(expected) = intent.adoption_sidecar() {
            let sidecar = destination.root.join(layout.sidecar_name());
            if read_appledouble(&sidecar, false)? != Some(expected) {
                return Err(conflict(sidecar, "previous library AppleDouble file changed").into());
            }
            // Move the companion explicitly so a filesystem's primary-directory
            // rename cannot orphan it or move it outside the journal's inventory.
            move_tree(&sidecar, &transaction.join(LIBRARY_SIDECAR_BACKUP))?;
            checkpoint(Boundary::LibrarySidecarMove)?;
        }
        move_tree(
            &destination.root.join(library_dir),
            &transaction.join(BACKUP),
        )?;
    } else {
        move_tree(&candidate.join(CONTENTS), &live_audio)?;
    }
    checkpoint(Boundary::FirstMove)?;
    if let Some(delta) = delta {
        if intent.original_contents_missing() && file_type(&live_audio)?.is_none() {
            fs::create_dir(&live_audio)?;
            sync_dir(&destination.root)?;
        }
        delta.apply(
            &live_audio,
            &candidate.join(CONTENTS),
            &transaction.join(AUDIO_BACKUP),
            || checkpoint(Boundary::AudioMove),
        )?;
    }
    verify_audio(&live_audio, &intent.next)?;
    move_tree(
        &candidate.join(library_dir),
        &destination.root.join(library_dir),
    )?;
    checkpoint(Boundary::Installed)?;
    verify_live(&destination.root, Some(&intent.next))?;
    verify_backup(&transaction, &intent)?;
    write_record(&transaction.join(COMMITTED), COMMIT_RECORD)?;
    checkpoint(Boundary::Committed)?;
    destination.finish_commit(&transaction, &intent, checkpoint)?;
    Ok(())
}

impl Intent {
    fn adoption_sidecar(&self) -> Option<[u8; 32]> {
        self.previous
            .as_ref()
            .and_then(|before| before.adoption_library_sidecar)
    }

    fn original_contents_missing(&self) -> bool {
        self.previous
            .as_ref()
            .and_then(|before| before.adoption_original_contents)
            == Some(false)
    }

    fn audio_delta(&self) -> io::Result<Option<AudioDelta<'_>>> {
        if !self.incremental_audio {
            return Ok(None);
        }
        let previous = self
            .previous
            .as_ref()
            .ok_or_else(|| io::Error::other("incremental sync has no previous audio record"))?;
        if self.next.scoped_audio
            && previous
                .audio
                .keys()
                .chain(self.next.audio.keys())
                .any(|path| !path.starts_with(MANAGED_AUDIO))
        {
            return Err(io::Error::other(
                "adoption journal contains audio outside Contents/Wavebox",
            ));
        }
        AudioDelta::new(&previous.audio, &self.next.audio).map(Some)
    }
}

/// Restore a complete export if a managed USB update was interrupted.
pub fn recover_managed_export(destination: &Path) -> Result<(), Box<dyn Error>> {
    let root = destination.canonicalize()?;
    if let Some(destination) = Destination::open(root, false)? {
        destination.recover()?;
    }
    Ok(())
}

/// Read the current generation without opening the destination for writing.
pub(crate) fn history_generation(root: &Path, library: &str) -> io::Result<Option<String>> {
    let state = root.join(STATE);
    let lock = state.join(LOCK);
    if !file_type(&state)?.is_some_and(|kind| kind.is_dir())
        || !file_type(&lock)?.is_some_and(|kind| kind.is_file())
        || fs::read(lock)? != SIGNATURE
    {
        return Ok(None);
    }
    Ok(read_json::<Inventory>(&state.join(CURRENT))?
        .filter(|current| current.layout.name() == library && !current.is_adoption())
        .and_then(|current| current.generation))
}

impl Destination {
    fn open(root: PathBuf, create: bool) -> io::Result<Option<Self>> {
        Self::open_with_initial(root, create, None)
    }

    fn open_with_initial(
        root: PathBuf,
        create: bool,
        initial_inventory: Option<&Inventory>,
    ) -> io::Result<Option<Self>> {
        check_root_names(&root, &[".wavebox", CONTENTS, "PIONEER", ".PIONEER"])?;
        let state = root.join(STATE);
        if file_type(&state)?.is_none() {
            if !create {
                return Ok(None);
            }
            verify_live(&root, initial_inventory)?;
            let initial = tempfile::Builder::new()
                .prefix(".wavebox-init-")
                .tempdir_in(&root)?;
            write_record(&initial.path().join(LOCK), SIGNATURE)?;
            if let Some(inventory) = initial_inventory {
                write_json(&initial.path().join(CURRENT), inventory)?;
            }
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
            &[LOCK, CURRENT, "current.pending"],
            &[TRANSACTION, CLEANUP],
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

    fn finish_commit(
        &self,
        transaction: &Path,
        intent: &Intent,
        mut checkpoint: impl FnMut(Boundary) -> io::Result<()>,
    ) -> io::Result<()> {
        verify_live(&self.root, Some(&intent.next))?;
        verify_backup(transaction, intent)?;
        let staged = transaction.join(NEXT);
        match read_json::<Inventory>(&staged)? {
            Some(next) if next == intent.next => {
                fs::rename(&staged, self.state.join(CURRENT))?;
                sync_dir(&self.state)?;
                sync_dir(transaction)?;
            }
            None if self.current()?.as_ref() == Some(&intent.next) => {}
            _ => {
                return Err(conflict(
                    staged,
                    "missing or mismatched next ownership record",
                ));
            }
        }
        checkpoint(Boundary::Recorded)?;
        self.archive(transaction)?;
        checkpoint(Boundary::Retired)?;
        self.clean_archive()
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
            return self.clean_archive();
        }
        let Some(kind) = active else {
            return verify_live(&self.root, current.as_ref());
        };
        if !kind.is_dir() {
            return Err(conflict(&transaction, "unexpected export transaction type"));
        }
        check_state_names(
            &transaction,
            TRANSACTION_FILES,
            &[CANDIDATE, BACKUP, AUDIO_BACKUP],
        )?;
        if !has_transaction_owner(&transaction)? {
            verify_live(&self.root, current.as_ref())?;
            check_state_names(&transaction, &["transaction-v1.pending"], &[])?;
            fs::remove_dir_all(&transaction)?;
            return sync_dir(&self.state);
        }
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
            if committed
                || file_type(&transaction.join(BACKUP))?.is_some()
                || file_type(&transaction.join(AUDIO_BACKUP))?.is_some()
                || file_type(&transaction.join(LIBRARY_SIDECAR_BACKUP))?.is_some()
            {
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
        let consistent = !intent.next.is_adoption()
            && intent.next.adoption_library_sidecar.is_none()
            && intent.previous.as_ref().is_none_or(|previous| {
                previous.layout == intent.next.layout
                    && previous.scoped_audio == intent.next.scoped_audio
                    && (previous.is_adoption() || previous.adoption_library_sidecar.is_none())
                    && (intent.incremental_audio || previous.audio == intent.next.audio)
            });
        if !current_matches || !consistent {
            return Err(conflict(
                &transaction,
                "export journal contradicts the ownership record",
            ));
        }
        if committed {
            return self.finish_commit(&transaction, &intent, |_| Ok(()));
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
        let delta = intent.audio_delta()?;
        let live_audio = if delta.is_none() {
            read_audio_tree(&audio, false, intent.next.audio_ignores_sidecars)?
        } else {
            None
        };
        let live_library = read_tree(&library, false)?;
        let backup_inventory = read_tree(&backup, false)?;
        let sidecar = self.root.join(intent.next.layout.sidecar_name());
        let saved_sidecar = transaction.join(LIBRARY_SIDECAR_BACKUP);
        let saved_digest = read_appledouble(&saved_sidecar, false)?;
        let restore_sidecar = if let Some(expected) = intent.adoption_sidecar() {
            // FAT can attach its own companion to the newly installed library.
            // Moving that verified library back to staging moves its companion too.
            match (read_appledouble(&sidecar, false)?, saved_digest) {
                (Some(found), None) if found == expected && backup_inventory.is_none() => false,
                (live, Some(found))
                    if found == expected
                        && (live.is_none()
                            || (backup_inventory.is_some()
                                && live_library.as_ref() == Some(&intent.next.library))) =>
                {
                    true
                }
                _ => {
                    return Err(conflict(
                        &sidecar,
                        "cannot locate the previous library AppleDouble file",
                    ));
                }
            }
        } else {
            if saved_digest.is_some() {
                return Err(conflict(
                    &saved_sidecar,
                    "unexpected library AppleDouble backup",
                ));
            }
            false
        };

        if let Some(previous) = &intent.previous {
            if delta.is_none() && live_audio.as_ref() != Some(&previous.audio) {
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
            if restore_sidecar {
                move_tree(&saved_sidecar, &sidecar)?;
            }
            if let Some(delta) = delta {
                let live = read_live_audio(&audio, previous)?
                    .ok_or_else(|| conflict(&audio, "missing live audio"))?;
                delta.rollback(
                    &audio,
                    &live,
                    &candidate.join(CONTENTS),
                    &transaction.join(AUDIO_BACKUP),
                )?;
                if intent.original_contents_missing() && file_type(&audio)?.is_some() {
                    match fs::remove_dir(&audio) {
                        Ok(()) => sync_dir(&self.root)?,
                        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                        Err(error) => return Err(error),
                    }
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
        self.archive(transaction)?;
        self.clean_archive()
    }

    fn archive(&self, transaction: &Path) -> io::Result<()> {
        // Remove the journal from the active name before deleting its contents.
        move_tree(transaction, &self.state.join(CLEANUP))
    }

    fn clean_archive(&self) -> io::Result<()> {
        let cleanup = self.state.join(CLEANUP);
        if has_transaction_owner(&cleanup)? {
            check_state_names(
                &cleanup,
                TRANSACTION_FILES,
                &[CANDIDATE, BACKUP, AUDIO_BACKUP],
            )?;
            let backup = cleanup.join(BACKUP);
            if let Some(remaining) = read_tree(&backup, false)? {
                let previous = read_json::<Intent>(&cleanup.join(INTENT))?
                    .and_then(|intent| intent.previous)
                    .ok_or_else(|| {
                        conflict(&backup, "missing ownership record for cleanup backup")
                    })?;
                if remaining
                    .iter()
                    .any(|(path, digest)| previous.library.get(path) != Some(digest))
                {
                    return Err(conflict(&backup, "previous export library changed"));
                }
            }
            let saved_sidecar = cleanup.join(LIBRARY_SIDECAR_BACKUP);
            if let Some(found) = read_appledouble(&saved_sidecar, false)? {
                let expected = read_json::<Intent>(&cleanup.join(INTENT))?
                    .and_then(|intent| intent.adoption_sidecar());
                if expected != Some(found) {
                    return Err(conflict(
                        &saved_sidecar,
                        "previous library AppleDouble file changed",
                    ));
                }
            }
            let audio_backup = cleanup.join(AUDIO_BACKUP);
            if let Some(remaining) = read_audio_tree(&audio_backup, false, true)? {
                let intent = read_json::<Intent>(&cleanup.join(INTENT))?.ok_or_else(|| {
                    conflict(&audio_backup, "missing ownership record for cleanup audio")
                })?;
                let delta = intent
                    .audio_delta()?
                    .ok_or_else(|| conflict(&audio_backup, "unexpected cleanup audio"))?;
                delta.verify_cleanup(&audio_backup, &remaining)?;
            }
            let entries = fs::read_dir(&cleanup)?.collect::<io::Result<Vec<_>>>()?;
            for entry in entries {
                let name = entry.file_name();
                if [
                    TRANSACTION_OWNER,
                    "._transaction-v1",
                    INTENT,
                    "._intent.json",
                ]
                .iter()
                .any(|record| name == *record)
                {
                    continue;
                }
                let path = entry.path();
                // Removing a primary file can also remove its AppleDouble sidecar.
                match file_type(&path)? {
                    Some(kind) if kind.is_dir() => fs::remove_dir_all(path)?,
                    Some(_) => fs::remove_file(path)?,
                    None => {}
                }
            }
            sync_dir(&cleanup)?;
            let intent = cleanup.join(INTENT);
            if file_type(&intent)?.is_some() {
                fs::remove_file(intent)?;
            }
            let intent_sidecar = cleanup.join("._intent.json");
            if file_type(&intent_sidecar)?.is_some() {
                fs::remove_file(intent_sidecar)?;
            }
            sync_dir(&cleanup)?;
        } else {
            // The marker is removed last. Only its sidecar can remain after that.
            check_state_names(&cleanup, &[TRANSACTION_OWNER], &[])?;
        }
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

fn has_transaction_owner(directory: &Path) -> io::Result<bool> {
    let path = directory.join(TRANSACTION_OWNER);
    match file_type(&path)? {
        None => Ok(false),
        Some(kind) if kind.is_file() && fs::read(&path)? == SIGNATURE => Ok(true),
        Some(_) => Err(conflict(path, "unrecognized export transaction owner")),
    }
}

fn verify_backup(transaction: &Path, intent: &Intent) -> io::Result<()> {
    let path = transaction.join(BACKUP);
    let expected = intent.previous.as_ref().map(|previous| &previous.library);
    if read_tree(&path, false)?.as_ref() != expected {
        return Err(conflict(path, "previous export library changed"));
    }
    let saved_sidecar = transaction.join(LIBRARY_SIDECAR_BACKUP);
    if read_appledouble(&saved_sidecar, false)? != intent.adoption_sidecar() {
        return Err(conflict(
            saved_sidecar,
            "previous library AppleDouble file changed",
        ));
    }
    let audio = transaction.join(AUDIO_BACKUP);
    match intent.audio_delta()? {
        Some(delta) => delta.verify_backup(&audio)?,
        None if file_type(&audio)?.is_some() => {
            return Err(conflict(audio, "unexpected audio backup"));
        }
        None => {}
    }
    Ok(())
}

fn check_state_names(directory: &Path, files: &[&str], directories: &[&str]) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let kind = entry.file_type()?;
        if (kind.is_file() && files.iter().any(|allowed| name == *allowed))
            || (kind.is_dir() && directories.iter().any(|allowed| name == *allowed))
        {
            continue;
        }
        // macOS can store filesystem metadata beside our state files on FAT.
        let sidecar_for = name.to_str().and_then(|name| name.strip_prefix("._"));
        if sidecar_for.is_some_and(|name| files.contains(&name) || directories.contains(&name))
            && kind.is_file()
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
        Ok(()) => Ok(header == APPLEDOUBLE_HEADER),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn is_appledouble_companion(path: &Path) -> io::Result<bool> {
    let Some(primary) = path
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(|name| name.strip_prefix("._"))
    else {
        return Ok(false);
    };
    Ok(!matches!(primary, "" | "." | "..")
        && file_type(path)?.is_some_and(|kind| kind.is_file())
        && file_type(&path.with_file_name(primary))?
            .is_some_and(|kind| kind.is_dir() || kind.is_file())
        && has_appledouble_header(path)?)
}

fn read_appledouble(path: &Path, flush: bool) -> io::Result<Option<[u8; 32]>> {
    let mut file = match file_type(path)? {
        None => return Ok(None),
        Some(kind) if kind.is_file() => File::open(path)?,
        Some(_) => return Err(conflict(path, "expected a regular AppleDouble file")),
    };
    let mut header = [0; APPLEDOUBLE_HEADER.len()];
    file.read_exact(&mut header)?;
    if header != APPLEDOUBLE_HEADER {
        return Err(conflict(path, "invalid AppleDouble header"));
    }
    let mut hash = Sha256::new();
    hash.update(header);
    io::copy(&mut file, &mut hash)?;
    if flush {
        file.sync_all()?;
    }
    Ok(Some(hash.finalize().into()))
}

fn verify_live(root: &Path, inventory: Option<&Inventory>) -> io::Result<()> {
    match inventory {
        Some(current) => {
            check_root_names(root, &[STATE, CONTENTS, current.layout.name()])?;
            let library = root.join(current.layout.name());
            let audio = root.join(CONTENTS);
            verify_tree(&library, &current.library, "managed library files differ")?;
            if current.is_adoption() {
                let sidecar = root.join(current.layout.sidecar_name());
                if read_appledouble(&sidecar, false)? != current.adoption_library_sidecar {
                    return Err(conflict(
                        sidecar,
                        "original library AppleDouble file changed",
                    ));
                }
            }
            verify_audio(&audio, current)?;
        }
        None => check_root_names(root, &[STATE])?,
    }
    Ok(())
}

fn verify_audio(path: &Path, inventory: &Inventory) -> io::Result<()> {
    if read_live_audio(path, inventory)?.as_ref() != Some(&inventory.audio) {
        return Err(conflict(path, "managed audio files differ"));
    }
    Ok(())
}

fn read_live_audio(path: &Path, inventory: &Inventory) -> io::Result<Option<Tree>> {
    if !inventory.scoped_audio {
        return read_audio_tree(path, false, inventory.audio_ignores_sidecars);
    }
    let mut tree = Tree::new();
    if let Some(kind) = file_type(path)? {
        if !kind.is_dir() {
            return Err(conflict(path, "expected an audio directory"));
        }
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.eq_ignore_ascii_case(OsStr::new(MANAGED_AUDIO)) {
                if name != MANAGED_AUDIO || !entry.file_type()?.is_dir() {
                    return Err(conflict(entry.path(), "conflicting Wavebox audio path"));
                }
                let relative = Path::new(MANAGED_AUDIO);
                read_entries(&entry.path(), relative, &mut tree, false, true)?;
                tree.insert(relative.into(), None);
            }
        }
    }
    Ok(Some(tree))
}

fn verify_tree(path: &Path, expected: &Tree, message: &str) -> io::Result<()> {
    if read_tree(path, false)?.as_ref() != Some(expected) {
        return Err(conflict(path, message));
    }
    Ok(())
}

// FAT and HFS+ can report different spellings for the same directory entry.
fn verify_tree_aliases(path: &Path, actual: &Tree, expected: &Tree) -> io::Result<()> {
    if actual.len() == expected.len() {
        let mut remaining = actual
            .iter()
            .map(|(relative, digest)| {
                entry_identity(&path.join(relative)).map(|identity| (identity, digest))
            })
            .collect::<io::Result<HashMap<_, _>>>()?;
        for (relative, digest) in expected {
            if remaining.remove(&entry_identity(&path.join(relative))?) != Some(digest) {
                return Err(conflict(
                    path.join(relative),
                    "entry differs from its verified inventory",
                ));
            }
        }
        if remaining.is_empty() {
            return Ok(());
        }
    }
    Err(conflict(path, "files differ from their verified inventory"))
}

#[cfg(unix)]
fn entry_identity(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    // Keep identities rather than open file descriptors for large libraries.
    let metadata = path.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn entry_identity(path: &Path) -> io::Result<same_file::Handle> {
    same_file::Handle::from_path(path)
}

fn check_root_names(root: &Path, allowed: &[&str]) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let sidecar_for = name.to_str().and_then(|name| name.strip_prefix("._"));
        let primary = sidecar_for.map_or(name.as_os_str(), OsStr::new);
        let reserved = [STATE, RESTORE, CONTENTS, "PIONEER", ".PIONEER"]
            .iter()
            .any(|reserved| primary.eq_ignore_ascii_case(OsStr::new(reserved)));
        if !reserved {
            continue;
        }
        if !allowed.iter().any(|allowed| primary == *allowed) {
            return Err(conflict(entry.path(), "unowned or conflicting export path"));
        }
        if sidecar_for.is_some()
            && (!file_type(&root.join(primary))?.is_some_and(|kind| kind.is_dir())
                || !entry.file_type()?.is_file()
                || !has_appledouble_header(&entry.path())?)
        {
            return Err(conflict(
                entry.path(),
                "unowned or conflicting AppleDouble sidecar",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
fn digest_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn read_tree(path: &Path, flush: bool) -> io::Result<Option<Tree>> {
    read_audio_tree(path, flush, false)
}

fn read_audio_tree(path: &Path, flush: bool, ignore_sidecars: bool) -> io::Result<Option<Tree>> {
    let Some(kind) = file_type(path)? else {
        return Ok(None);
    };
    if !kind.is_dir() {
        return Err(conflict(path, "expected a directory"));
    }
    let mut tree = Tree::new();
    read_entries(path, Path::new(""), &mut tree, flush, ignore_sidecars)?;
    Ok(Some(tree))
}

fn read_entries(
    directory: &Path,
    relative: &Path,
    tree: &mut Tree,
    flush: bool,
    ignore_sidecars: bool,
) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if ignore_sidecars && is_appledouble_companion(&path)? {
            continue;
        }
        let relative = relative.join(entry.file_name());
        if kind.is_dir() {
            read_entries(&path, &relative, tree, flush, ignore_sidecars)?;
            tree.insert(relative, None);
        } else if kind.is_file() {
            let mut file = File::open(&path)?;
            let mut hash = Sha256::new();
            io::copy(&mut file, &mut hash)?;
            if flush {
                file.sync_all()?;
            }
            tree.insert(relative, Some(hash.finalize().into()));
        } else {
            return Err(conflict(path, "unexpected file type in export tree"));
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
    let mut sidecar = std::ffi::OsString::from("._");
    sidecar.push(
        to.file_name()
            .ok_or_else(|| conflict(to, "missing file name"))?,
    );
    let sidecar = parent(to)?.join(sidecar);
    if file_type(&sidecar)?.is_some() {
        return Err(conflict(
            sidecar,
            "export move would replace an AppleDouble sidecar",
        ));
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
