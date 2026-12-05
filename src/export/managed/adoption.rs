use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

use rbox::{
    DeviceLibrary, OneLibrary, Track, core::enums::PlaylistType, devlib::models::DevPlaylist,
    onelib::models::Playlist as OneLibraryPlaylist,
};

use super::{
    Boundary, CLEANUP, CONTENTS, CURRENT, Destination, Inventory, Layout, MANAGED_AUDIO, STATE,
    SyncTarget, TRANSACTION, Tree, check_root_names, conflict, file_type, move_tree, publish,
    read_appledouble, read_tree, sync_dir, verify_live, write_json,
};

mod restore;
pub use restore::restore_usb_backup;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const LEGACY: &str = "rekordbox/export.pdb";
const MODERN: &str = "rekordbox/exportLibrary.db";

/// A playlist in an existing USB export.
#[derive(Debug, PartialEq, Eq)]
pub struct UsbPlaylistInventory {
    pub path: Vec<String>,
    pub track_count: usize,
}

/// The library formats found on an unmanaged USB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbLibraryFormat {
    DeviceLibrary,
    OneLibrary,
}

impl UsbLibraryFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::DeviceLibrary => "Device Library",
            Self::OneLibrary => "OneLibrary",
        }
    }
}

/// The playlists and registered tracks that adoption will replace.
#[derive(Debug, PartialEq, Eq)]
pub struct UsbLibraryInventory {
    pub format: UsbLibraryFormat,
    pub track_count: usize,
    pub playlists: Vec<UsbPlaylistInventory>,
}

pub(in crate::export) struct OriginalUsb {
    root: PathBuf,
    handle: same_file::Handle,
    layout: Layout,
    library: Tree,
    library_sidecar: Option<[u8; 32]>,
    contents: Option<Tree>,
    pub libraries: Vec<UsbLibraryInventory>,
}

pub(in crate::export) struct VerifiedBackup {
    original: OriginalUsb,
    path: PathBuf,
    handle: same_file::Handle,
}

impl OriginalUsb {
    pub(in crate::export) fn inspect(root: &Path) -> Result<(Self, SyncTarget)> {
        let root = root.canonicalize()?;
        let handle = same_file::Handle::from_path(&root)?;
        let layout = match (
            file_type(&root.join(Layout::Visible.name()))?,
            file_type(&root.join(Layout::HfsPlus.name()))?,
        ) {
            (Some(visible), None) if visible.is_dir() => Layout::Visible,
            (None, Some(hidden)) if hidden.is_dir() => Layout::HfsPlus,
            _ => {
                return Err(
                    conflict(&root, "Choose a USB with one PIONEER or .PIONEER directory").into(),
                );
            }
        };
        check_root_names(&root, &[STATE, CONTENTS, layout.name()])?;
        check_unmanaged(&root)?;
        let library_sidecar = read_appledouble(&root.join(layout.sidecar_name()), false)?;
        let library_path = root.join(layout.name());
        let library = read_tree(&library_path, false)?
            .ok_or_else(|| conflict(&library_path, "Device library is missing"))?;
        let contents_path = root.join(CONTENTS);
        let contents = read_tree(&contents_path, false)?;
        if contents.as_ref().is_some_and(|audio| {
            audio.keys().any(|path| {
                path.components().next().is_some_and(|part| {
                    let name = part.as_os_str();
                    name.eq_ignore_ascii_case(OsStr::new(MANAGED_AUDIO))
                        || name.eq_ignore_ascii_case(OsStr::new("._Wavebox"))
                })
            })
        }) {
            return Err(conflict(&root, "Contents/Wavebox already contains unmanaged data").into());
        }
        let libraries = read_libraries(&library_path, &library, &contents_path)?;
        let target = SyncTarget {
            handle: same_file::Handle::from_path(&root)?,
            root: root.clone(),
            layout,
            previous: None,
            reviewed_library: None,
            player_edits: false,
            one_library_player_edits: false,
        };
        let original = Self {
            root,
            handle,
            layout,
            library,
            library_sidecar,
            contents,
            libraries,
        };
        original.verify_source()?;
        Ok((original, target))
    }

    fn verify_source(&self) -> io::Result<()> {
        check_root_names(&self.root, &[STATE, CONTENTS, self.layout.name()])?;
        if !file_type(&self.root)?.is_some_and(|kind| kind.is_dir())
            || same_file::Handle::from_path(&self.root)? != self.handle
        {
            return Err(conflict(
                &self.root,
                "USB changed since preview. Inspect it again",
            ));
        }
        self.check_copy(&self.root, false).map_err(|error| {
            conflict(
                &self.root,
                format!("USB changed since preview. Inspect it again. {error}"),
            )
        })
    }

    fn check_copy(&self, path: &Path, flush: bool) -> io::Result<()> {
        if read_tree(&path.join(self.layout.name()), flush)?.as_ref() != Some(&self.library)
            || read_tree(&path.join(CONTENTS), flush)? != self.contents
            || read_appledouble(&path.join(self.layout.sidecar_name()), flush)?
                != self.library_sidecar
        {
            return Err(conflict(
                path,
                "USB library or audio differs from the inspected files",
            ));
        }
        Ok(())
    }

    pub(in crate::export) fn back_up(self, parent: &Path) -> Result<VerifiedBackup> {
        let parent = parent.canonicalize()?;
        if parent.starts_with(&self.root) || on_usb_volume(&self.root, &parent)? {
            return Err(conflict(&parent, "Choose a backup folder on a different volume").into());
        }
        check_unmanaged(&self.root)?;
        self.verify_source()?;
        let stage = tempfile::Builder::new()
            .prefix(".wavebox-backup-")
            .rand_bytes(12)
            .tempdir_in(&parent)?;
        let library_dir = self.layout.name();
        copy_tree(
            &self.root.join(library_dir),
            &stage.path().join(library_dir),
            &self.library,
        )?;
        if self.library_sidecar.is_some() {
            let name = self.layout.sidecar_name();
            let mut input = fs::File::open(self.root.join(name))?;
            let mut output = fs::File::create_new(stage.path().join(name))?;
            io::copy(&mut input, &mut output)?;
        }
        if let Some(contents) = &self.contents {
            copy_tree(
                &self.root.join(CONTENTS),
                &stage.path().join(CONTENTS),
                contents,
            )?;
        }
        self.verify_source()?;
        // Verify every copied path and flush the files and nested directories.
        self.check_copy(stage.path(), true)?;
        restore::save_inventory(&self, stage.path())?;
        sync_dir(stage.path())?;
        let stage_name = stage
            .path()
            .file_name()
            .and_then(OsStr::to_str)
            .and_then(|name| name.strip_prefix(".wavebox-backup-"))
            .ok_or("Missing backup folder name")?;
        let path = parent.join(format!("Wavebox USB Backup {stage_name}"));
        let handle = same_file::Handle::from_path(stage.path())?;
        move_tree(stage.path(), &path)?;
        Ok(VerifiedBackup {
            original: self,
            path,
            handle,
        })
    }
}

impl VerifiedBackup {
    pub(in crate::export) fn path(&self) -> &Path {
        &self.path
    }

    pub(in crate::export) fn libraries(&self) -> &[UsbLibraryInventory] {
        &self.original.libraries
    }

    fn verify(&self) -> io::Result<()> {
        self.original.verify_source()?;
        if !file_type(&self.path)?.is_some_and(|kind| kind.is_dir())
            || same_file::Handle::from_path(&self.path)? != self.handle
            || self.original.check_copy(&self.path, false).is_err()
            || restore::verify_inventory(&self.original, &self.path).is_err()
        {
            return Err(conflict(
                &self.path,
                "The verified USB backup changed. Back up the USB again",
            ));
        }
        Ok(())
    }

    pub(in crate::export) fn publish(
        self,
        next_audio: Tree,
        build: impl FnOnce(&Path) -> std::result::Result<(), Box<dyn Error>>,
    ) -> std::result::Result<(), Box<dyn Error>> {
        self.publish_with_checkpoint(next_audio, build, |_| Ok(()))
    }

    fn publish_with_checkpoint(
        self,
        next_audio: Tree,
        build: impl FnOnce(&Path) -> std::result::Result<(), Box<dyn Error>>,
        checkpoint: impl FnMut(Boundary) -> io::Result<()>,
    ) -> std::result::Result<(), Box<dyn Error>> {
        self.verify()?;
        let root = &self.original.root;
        let previous = Inventory {
            layout: self.original.layout,
            audio: Tree::new(),
            library: self.original.library.clone(),
            audio_ignores_sidecars: true,
            player_edits: false,
            one_library_player_edits: false,
            one_library_v1: None,
            generation: None,
            scoped_audio: true,
            adoption_original_contents: Some(self.original.contents.is_some()),
            adoption_library_sidecar: self.original.library_sidecar,
        };
        let destination = Destination::open_with_initial(root.clone(), true, Some(&previous))?
            .ok_or_else(|| conflict(root, "Unable to initialize the adoption journal"))?;
        let current = require_unmanaged(&destination)?;
        verify_live(root, Some(&previous))?;
        if current.as_ref() != Some(&previous) {
            write_json(&destination.state.join(CURRENT), &previous)?;
        }
        publish(
            destination,
            Some(previous),
            self.original.layout,
            super::Publication::CatalogSync(next_audio),
            build,
            checkpoint,
            || self.verify(),
        )
    }
}

fn check_unmanaged(root: &Path) -> io::Result<()> {
    if let Some(destination) = Destination::open(root.to_owned(), false)? {
        require_unmanaged(&destination)?;
    }
    Ok(())
}

fn require_unmanaged(destination: &Destination) -> io::Result<Option<Inventory>> {
    for path in [TRANSACTION, CLEANUP] {
        if file_type(&destination.state.join(path))?.is_some() {
            return Err(conflict(
                &destination.root,
                "Use Recover USB before trying adoption again",
            ));
        }
    }
    let current = destination.current()?;
    if current
        .as_ref()
        .is_some_and(|current| !current.is_adoption())
    {
        return Err(conflict(
            &destination.root,
            "This USB is already managed by Wavebox. Use Sync",
        ));
    }
    Ok(current)
}

fn on_usb_volume(root: &Path, destination: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let device = fs::metadata(root)?.dev();
        if let Some(parent) = root.parent() {
            return Ok(
                fs::metadata(parent)?.dev() != device && fs::metadata(destination)?.dev() == device
            );
        }
    }
    Ok(false)
}

pub(super) fn copy_tree(from: &Path, to: &Path, tree: &Tree) -> io::Result<()> {
    fs::create_dir(to)?;
    for (path, digest) in tree {
        if digest.is_some() {
            let source = from.join(path);
            if !file_type(&source)?.is_some_and(|kind| kind.is_file()) {
                return Err(conflict(
                    &source,
                    "USB backup source is no longer a regular file",
                ));
            }
            fs::copy(source, to.join(path))?;
        } else {
            fs::create_dir(to.join(path))?;
        }
    }
    Ok(())
}

pub(crate) struct PlaylistNode {
    id: i64,
    parent: i64,
    name: String,
    folder: bool,
}

impl From<DevPlaylist> for PlaylistNode {
    fn from(node: DevPlaylist) -> Self {
        Self {
            id: node.id,
            parent: node.parent_id,
            name: node.name,
            folder: node.attribute == PlaylistType::Folder,
        }
    }
}

impl From<OneLibraryPlaylist> for PlaylistNode {
    fn from(node: OneLibraryPlaylist) -> Self {
        Self {
            id: node.id,
            parent: node.parent_id,
            name: node.name,
            folder: node.attribute == PlaylistType::Folder,
        }
    }
}

fn read_libraries(
    root: &Path,
    library: &Tree,
    contents: &Path,
) -> Result<Vec<UsbLibraryInventory>> {
    for path in library.keys().filter_map(|path| path.to_str()) {
        if [LEGACY, MODERN, "rekordbox/exportExt.pdb"]
            .into_iter()
            .any(|name| path.eq_ignore_ascii_case(name) && path != name)
        {
            return Err(conflict(
                root.join(path),
                "Unexpected Rekordbox database path spelling",
            )
            .into());
        }
        if path
            .strip_prefix(MODERN)
            .is_some_and(|suffix| matches!(suffix, "-journal" | "-wal" | "-shm"))
        {
            return Err(conflict(root.join(MODERN), "Close Rekordbox and safely eject the USB to finish database writes before adoption").into());
        }
    }
    let mut libraries = Vec::new();
    if let Some(digest) = library.get(Path::new(LEGACY)) {
        if digest.is_none() {
            return Err(
                conflict(root.join(LEGACY), "Expected a Device Library database file").into(),
            );
        }
        libraries.push(legacy_inventory(root, contents).map_err(|error| {
            conflict(
                root.join(LEGACY),
                format!("Cannot inspect Device Library: {error}"),
            )
        })?);
    }
    if let Some(digest) = library.get(Path::new(MODERN)) {
        if digest.is_none() {
            return Err(conflict(root.join(MODERN), "Expected a OneLibrary database file").into());
        }
        libraries.push(modern_inventory(root, contents).map_err(|error| {
            conflict(
                root.join(MODERN),
                format!("Cannot inspect OneLibrary: {error}"),
            )
        })?);
    }
    if libraries.is_empty() {
        return Err(conflict(root, "No Rekordbox export.pdb or exportLibrary.db found").into());
    }
    Ok(libraries)
}

fn legacy_inventory(root: &Path, contents: &Path) -> Result<UsbLibraryInventory> {
    let mut library = DeviceLibrary::new(root.join("rekordbox"))?;
    let tracks = library.get_tracks()?;
    check_track_files(&tracks, contents)?;
    let mut counts = BTreeMap::new();
    for entry in library.get_playlist_associations()? {
        *counts.entry(entry.playlist_id).or_insert(0) += 1;
    }
    let playlists = library.get_playlists()?.into_iter().map(PlaylistNode::from);
    Ok(UsbLibraryInventory {
        format: UsbLibraryFormat::DeviceLibrary,
        track_count: tracks.len(),
        playlists: playlist_inventory(playlists, counts)?,
    })
}

fn modern_inventory(root: &Path, contents: &Path) -> Result<UsbLibraryInventory> {
    // Inspect a scratch copy so SQLCipher can never create metadata on the USB.
    let scratch = tempfile::tempdir()?;
    let database = scratch.path().join("exportLibrary.db");
    fs::copy(root.join(MODERN), &database)?;
    let library = OneLibrary::from_path(&database)?;
    let tracks = library.get_tracks()?;
    check_track_files(&tracks, contents)?;
    let mut nodes = Vec::new();
    let mut counts = BTreeMap::new();
    for node in library.get_playlists()?.into_iter().map(PlaylistNode::from) {
        if !node.folder {
            counts.insert(node.id, library.get_playlist_contents(node.id)?.len());
        }
        nodes.push(node);
    }
    Ok(UsbLibraryInventory {
        format: UsbLibraryFormat::OneLibrary,
        track_count: tracks.len(),
        playlists: playlist_inventory(nodes, counts)?,
    })
}

fn check_track_files(tracks: &[Track], contents: &Path) -> Result<()> {
    if tracks.is_empty() {
        return Ok(());
    }
    let contents = contents.canonicalize()?;
    for track in tracks {
        let relative = track.path.strip_prefix("/").unwrap_or(&track.path);
        let audio = relative.strip_prefix(CONTENTS).map_err(|_| {
            conflict(
                relative,
                "Adoption requires the library audio to be inside Contents",
            )
        })?;
        if !audio
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(conflict(relative, "Invalid path in Contents").into());
        }
        // HFS+ can report decomposed names in directory listings even when the
        // database path uses precomposed text and resolves to the same file.
        let resolved = contents.join(audio).canonicalize()?;
        if !resolved.starts_with(&contents) || !resolved.is_file() {
            return Err(conflict(relative, "Library audio is missing from Contents").into());
        }
    }
    Ok(())
}

fn playlist_inventory(
    nodes: impl IntoIterator<Item = PlaylistNode>,
    counts: BTreeMap<i64, usize>,
) -> Result<Vec<UsbPlaylistInventory>> {
    let playlists = playlist_paths(nodes)?;
    let ids: BTreeSet<_> = playlists.iter().map(|(id, _)| *id).collect();
    if counts.keys().any(|id| !ids.contains(id)) {
        return Err("USB playlist entries have an invalid playlist".into());
    }
    Ok(playlists
        .into_iter()
        .map(|(id, path)| UsbPlaylistInventory {
            path,
            track_count: counts.get(&id).copied().unwrap_or_default(),
        })
        .collect())
}

pub(crate) fn playlist_paths(
    nodes: impl IntoIterator<Item = PlaylistNode>,
) -> Result<Vec<(i64, Vec<String>)>> {
    let mut by_id = BTreeMap::new();
    for node in nodes {
        if node.id == 0 || by_id.insert(node.id, node).is_some() {
            return Err("Invalid or duplicate USB playlist ID".into());
        }
    }
    let mut playlists = Vec::new();
    for (&id, node) in &by_id {
        let mut seen = BTreeSet::from([id]);
        let mut path = vec![node.name.clone()];
        let mut parent = node.parent;
        while parent != 0 {
            let node = by_id
                .get(&parent)
                .filter(|node| node.folder)
                .ok_or("USB playlist has an invalid parent folder")?;
            if !seen.insert(parent) {
                return Err("USB playlist folders contain a cycle".into());
            }
            path.push(node.name.clone());
            parent = node.parent;
        }
        if !node.folder {
            path.reverse();
            playlists.push((id, path));
        }
    }
    playlists.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(playlists)
}

#[cfg(test)]
pub(in crate::export) mod tests {
    use super::*;

    pub(in crate::export) fn backup_fixture_dir() -> io::Result<tempfile::TempDir> {
        // Mounted-filesystem checks leave the separate backup on the host filesystem.
        match std::env::var_os("WAVEBOX_TEST_USB_BACKUP_DIR") {
            Some(path) => tempfile::tempdir_in(path),
            None => tempfile::tempdir(),
        }
    }
    use crate::export::managed::{
        LIBRARY_SIDECAR_BACKUP, add_file, digest_bytes, recover_managed_export,
    };

    #[test]
    fn adoption_backup_keeps_the_verified_inventory_after_the_session() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let root = crate::export_fixture(parent.path()).map_err(|error| error.to_string())?;
        let (preview, _) = OriginalUsb::inspect(&root)?;
        let backup = preview.back_up(parent.path())?;
        let path = backup.path().to_owned();
        drop(backup);
        assert!(path.join("wavebox-usb-backup.json").is_file());
        Ok(())
    }

    #[test]
    fn adopted_legacy_usb_rejects_a_changed_backup() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let root = crate::export_fixture(parent.path()).map_err(|error| error.to_string())?;
        fs::remove_file(root.join("PIONEER/rekordbox/exportLibrary.db"))?;
        let (preview, _) = OriginalUsb::inspect(&root)?;
        assert_eq!(preview.libraries.len(), 1);
        assert_eq!(preview.libraries[0].format, UsbLibraryFormat::DeviceLibrary);
        assert_eq!(preview.libraries[0].playlists[0].path, ["Wavebox USB Test"]);
        assert!(preview.back_up(&root).is_err());
        let (preview, _) = OriginalUsb::inspect(&root)?;
        let backup = preview.back_up(parent.path())?;
        fs::write(
            backup.path().join("PIONEER").join(LEGACY),
            b"damaged backup",
        )?;
        assert!(
            backup
                .publish(Tree::new(), |_| panic!(
                    "backup must be verified before building"
                ))
                .is_err()
        );
        assert!(!root.join(STATE).exists());
        assert!(!root.join("PIONEER/rekordbox/exportLibrary.db").exists());

        let (preview, _) = OriginalUsb::inspect(&root)?;
        let backup = preview.back_up(parent.path())?;
        let offline = parent.path().join("removed-device");
        fs::rename(&root, &offline)?;
        fs::create_dir(&root)?;
        copy_tree(
            &offline.join("PIONEER"),
            &root.join("PIONEER"),
            &backup.original.library,
        )?;
        copy_tree(
            &offline.join(CONTENTS),
            &root.join(CONTENTS),
            backup
                .original
                .contents
                .as_ref()
                .ok_or("missing fixture Contents")?,
        )?;
        assert!(
            backup
                .publish(Tree::new(), |_| panic!("a different USB must be rejected"))
                .is_err()
        );
        assert!(!root.join(STATE).exists());
        assert!(!offline.join(STATE).exists());
        Ok(())
    }

    #[test]
    fn interrupted_adoption_recovers_complete_old_or_new_library()
    -> std::result::Result<(), Box<dyn Error>> {
        use Boundary::*;

        for boundary in [
            Staging,
            Journaled,
            LibrarySidecarMove,
            FirstMove,
            AudioMove,
            Installed,
            Committed,
            Recorded,
            Retired,
        ] {
            // Use a tiny journal fixture to interrupt each filesystem transition independently.
            let parent = tempfile::tempdir()?;
            let root = parent.path().join("volume");
            let previous_dir = root.join("PIONEER");
            fs::create_dir_all(&previous_dir)?;
            fs::write(previous_dir.join("old.db"), b"legacy")?;
            let sidecar = [0, 5, 0x16, 7, 0, 2, 0, 0, 77];
            fs::write(root.join("._PIONEER"), sidecar)?;
            // Some prepared but empty volumes have no Contents directory yet.
            let library = read_tree(&previous_dir, false)?.ok_or("missing fixture library")?;
            let backup_dir = backup_fixture_dir()?;
            let preview = OriginalUsb {
                root: root.clone(),
                handle: same_file::Handle::from_path(&root)?,
                layout: Layout::Visible,
                library,
                library_sidecar: Some(digest_bytes(&sidecar)),
                contents: None,
                libraries: Vec::new(),
            };
            let mut audio = Tree::new();
            add_file(
                &mut audio,
                Path::new("Wavebox/track.wav"),
                digest_bytes(b"new audio"),
            );
            let backup = preview
                .back_up(backup_dir.path())
                .map_err(|error| error.to_string())?;
            let backup_path = backup.path().to_owned();
            let error = backup
                .publish_with_checkpoint(
                    audio,
                    |path| {
                        fs::create_dir_all(path.join("Contents/Wavebox"))?;
                        fs::write(path.join("Contents/Wavebox/track.wav"), b"new audio")?;
                        fs::create_dir(path.join("PIONEER"))?;
                        fs::write(path.join("PIONEER/legacy.db"), b"new legacy")?;
                        fs::write(path.join("PIONEER/modern.db"), b"new modern")?;
                        Ok(())
                    },
                    |step| {
                        if step == boundary {
                            Err(io::Error::other("simulated interruption"))
                        } else {
                            Ok(())
                        }
                    },
                )
                .unwrap_err();
            assert_eq!(error.to_string(), "simulated interruption", "{boundary:?}");
            if boundary == LibrarySidecarMove {
                assert!(!root.join("._PIONEER").exists());
                assert_eq!(fs::read(previous_dir.join("old.db"))?, b"legacy");
            }
            if matches!(boundary, LibrarySidecarMove | Committed | Retired) {
                let state = if boundary == Retired {
                    CLEANUP
                } else {
                    TRANSACTION
                };
                let saved = root.join(STATE).join(state).join(LIBRARY_SIDECAR_BACKUP);
                let mut changed = sidecar;
                changed[8] = 123;
                fs::write(&saved, changed)?;
                assert!(recover_managed_export(&root).is_err(), "{boundary:?}");
                assert_eq!(fs::read(&saved)?, changed);
                fs::write(saved, sidecar)?;
            }
            recover_managed_export(&root)
                .map_err(|error| io::Error::other(format!("{boundary:?}: {error}")))?;
            recover_managed_export(&root)?;
            if matches!(boundary, Committed | Recorded | Retired) {
                let live_sidecar = read_appledouble(&root.join("._PIONEER"), false)?;
                assert_ne!(live_sidecar, Some(digest_bytes(&sidecar)));
                assert_eq!(fs::read(previous_dir.join("legacy.db"))?, b"new legacy");
                assert_eq!(fs::read(previous_dir.join("modern.db"))?, b"new modern");
                assert_eq!(
                    fs::read(root.join("Contents/Wavebox/track.wav"))?,
                    b"new audio"
                );
            } else {
                assert_eq!(fs::read(previous_dir.join("old.db"))?, b"legacy");
                assert_eq!(fs::read(root.join("._PIONEER"))?, sidecar);
                assert!(!root.join(CONTENTS).exists(), "{boundary:?}");
            }
            assert_eq!(fs::read(backup_path.join("PIONEER/old.db"))?, b"legacy");
            assert_eq!(fs::read(backup_path.join("._PIONEER"))?, sidecar);
        }
        Ok(())
    }
}
