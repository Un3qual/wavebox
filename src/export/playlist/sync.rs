use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{UsbLibraryFormat, UsbPlaylistComparison, UsbPlaylists, browse_usb_playlists};

use super::super::managed::{
    AudioChange, AudioDelta, SyncTarget, Tree, add_file,
    adoption::{OriginalUsb, UsbLibraryInventory, UsbPlaylistInventory, VerifiedBackup},
    existing_audio_path, is_appledouble_companion, recover_managed_export,
};
use super::{
    CatalogExportSelection, ExportTree, Result, SourceTrack, UsbMySettingsProfile, copy_media,
    fixture_path, invalid, read_media, transfer_path,
};

/// Audio changes for a managed sync. Both libraries are rebuilt from the selected playlist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogSyncChanges {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub bytes_to_copy: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogSyncChangeKind {
    Add,
    Update,
    Remove,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CatalogSyncAudioChange {
    pub kind: CatalogSyncChangeKind,
    pub path: PathBuf,
    pub title: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CatalogSyncPlaylistChange {
    pub kind: CatalogSyncChangeKind,
    pub playlist: UsbPlaylistInventory,
}

/// A read-only preview tied to the selected catalog snapshot and destination.
pub struct CatalogSyncPlan {
    target: SyncTarget,
    catalog: PathBuf,
    selection: Vec<CatalogExportSelection>,
    preserve_folders: bool,
    tree: ExportTree,
    inventory: Tree,
    changes: CatalogSyncChanges,
    audio_changes: Vec<CatalogSyncAudioChange>,
    playlist_changes: Vec<CatalogSyncPlaylistChange>,
    free_bytes: Option<u64>,
    settings: Option<UsbMySettingsProfile>,
}

/// The exact USB and selected playlists reviewed for adoption.
pub struct UsbAdoptionPreview {
    original: OriginalUsb,
    plan: CatalogSyncPlan,
    replacement: Vec<UsbPlaylistInventory>,
}

/// An adoption preview with the original USB data verified at a separate location.
pub struct BackedUpUsbAdoption {
    backup: VerifiedBackup,
    plan: CatalogSyncPlan,
    replacement: Vec<UsbPlaylistInventory>,
}

impl UsbAdoptionPreview {
    pub fn destination(&self) -> &Path {
        self.plan.destination()
    }

    pub fn libraries(&self) -> &[UsbLibraryInventory] {
        &self.original.libraries
    }

    pub fn replacement(&self) -> &[UsbPlaylistInventory] {
        &self.replacement
    }

    pub fn changes(&self) -> &CatalogSyncChanges {
        self.plan.changes()
    }

    /// Back up and verify the old library and Contents without writing to the USB.
    pub fn back_up(self, destination: &Path) -> Result<BackedUpUsbAdoption> {
        Ok(BackedUpUsbAdoption {
            backup: self.original.back_up(destination)?,
            plan: self.plan,
            replacement: self.replacement,
        })
    }
}

impl BackedUpUsbAdoption {
    pub fn destination(&self) -> &Path {
        self.plan.destination()
    }

    pub fn backup_path(&self) -> &Path {
        self.backup.path()
    }

    pub fn libraries(&self) -> &[UsbLibraryInventory] {
        self.backup.libraries()
    }

    pub fn replacement(&self) -> &[UsbPlaylistInventory] {
        &self.replacement
    }

    pub fn changes(&self) -> &CatalogSyncChanges {
        self.plan.changes()
    }

    /// Apply the approved Wavebox sync only if the USB and backup still match.
    pub fn apply(self) -> Result<()> {
        sync(self.plan, Some(self.backup))
    }
}

/// Inspect an unmanaged Rekordbox USB and preview replacing its active libraries.
pub fn preview_usb_adoption(
    catalog: &Path,
    selection: &[CatalogExportSelection],
    destination: &Path,
) -> Result<UsbAdoptionPreview> {
    let (original, target) = OriginalUsb::inspect(destination)?;
    let catalog = catalog.canonicalize()?;
    if catalog.starts_with(target.path()) {
        return Err("Open a Wavebox catalog outside the USB before adopting it".into());
    }
    let plan = preview(catalog, selection, target, true)?;
    if plan.tree.sources.iter().any(|source| {
        source
            .path
            .starts_with(plan.destination().join(plan.target.library_dir()))
    }) {
        return Err(
            "Selected catalog audio is inside the USB library that adoption will replace".into(),
        );
    }
    let replacement = plan.playlists();
    Ok(UsbAdoptionPreview {
        original,
        plan,
        replacement,
    })
}

impl CatalogSyncPlan {
    pub fn playlist_name(&self) -> &str {
        &self.tree.name
    }

    pub fn playlist_count(&self) -> usize {
        self.tree.playlist_count
    }

    pub fn destination(&self) -> &Path {
        self.target.path()
    }

    pub fn changes(&self) -> &CatalogSyncChanges {
        &self.changes
    }

    pub fn audio_changes(&self) -> &[CatalogSyncAudioChange] {
        &self.audio_changes
    }

    pub fn playlist_changes(&self) -> &[CatalogSyncPlaylistChange] {
        &self.playlist_changes
    }

    pub fn free_bytes(&self) -> Option<u64> {
        self.free_bytes
    }

    /// Number of files the selected My Settings profile will install.
    pub fn settings_file_count(&self) -> usize {
        self.settings
            .as_ref()
            .map_or(0, UsbMySettingsProfile::file_count)
    }

    /// Playlists whose tracks and preparation will be published to both formats.
    pub fn playlists(&self) -> Vec<UsbPlaylistInventory> {
        playlist_entries(&self.tree)
            .map(|(path, entries)| UsbPlaylistInventory {
                path,
                track_count: entries.len(),
            })
            .collect()
    }

    /// This sync will rebuild a USB library that has imported player edits.
    pub fn has_player_edits(&self) -> bool {
        self.target.has_player_edits()
    }
}

/// Inspect one playlist and a destination without changing either. Existing
/// device libraries can only be updated when their ownership inventory matches.
pub fn preview_catalog_sync(
    catalog: &Path,
    playlist_id: i64,
    destination: &Path,
    hfs_plus: bool,
) -> Result<CatalogSyncPlan> {
    preview(
        catalog.canonicalize()?,
        &[CatalogExportSelection::Playlist(playlist_id)],
        SyncTarget::inspect(destination, hfs_plus)?,
        false,
    )
}

/// Review a managed sync for the selected playlists and their folders without writing to either source or destination.
pub fn preview_catalog_tree_sync(
    catalog: &Path,
    selection: &[CatalogExportSelection],
    destination: &Path,
    hfs_plus: bool,
) -> Result<CatalogSyncPlan> {
    preview(
        catalog.canonicalize()?,
        selection,
        SyncTarget::inspect(destination, hfs_plus)?,
        true,
    )
}

/// Preview a managed sync with a captured My Settings profile. Settings files
/// outside the selected profile are kept from the destination.
pub fn preview_catalog_tree_sync_with_settings(
    catalog: &Path,
    selection: &[CatalogExportSelection],
    destination: &Path,
    hfs_plus: bool,
    settings: &UsbMySettingsProfile,
) -> Result<CatalogSyncPlan> {
    let mut plan = preview_catalog_tree_sync(catalog, selection, destination, hfs_plus)?;
    plan.settings = Some(settings.clone());
    Ok(plan)
}

pub(crate) fn sync_fixture_playlist(
    catalog: &Path,
    playlist_id: i64,
    destination: &Path,
    hfs_plus: bool,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    recover_managed_export(destination)?;
    let plan = preview(
        catalog.canonicalize()?,
        &[CatalogExportSelection::Playlist(playlist_id)],
        SyncTarget::inspect_fixture(destination, hfs_plus)?,
        false,
    )
    .map_err(|error| error as Box<dyn std::error::Error>)?;
    sync_catalog_playlist(plan).map_err(|error| error as Box<dyn std::error::Error>)
}

fn preview(
    catalog: PathBuf,
    selection: &[CatalogExportSelection],
    target: SyncTarget,
    preserve_folders: bool,
) -> Result<CatalogSyncPlan> {
    let tree = ExportTree::load(&catalog, selection, preserve_folders)?;
    verify_player_import(&target, &catalog)?;
    let previous_playlists = verified_playlists(&target)?;
    let source_paths = tree
        .sources
        .iter()
        .map(|source| managed_path(source, target.fixture))
        .collect::<Vec<_>>();
    let playlist_changes =
        playlist_changes(&target, &tree, &source_paths, previous_playlists.as_ref())?;
    let empty = Tree::new();
    let previous = target.previous_audio().unwrap_or(&empty);
    // Keep the existing directories so unchanged files can stay in place.
    let mut inventory = previous
        .iter()
        .filter(|(_, digest)| digest.is_none())
        .map(|(path, _)| (path.clone(), None))
        .collect::<Tree>();
    let contents = target.path().join("Contents");
    let mut sources = Vec::new();
    for (source, path) in tree.sources.iter().zip(&source_paths) {
        let mut relative = media_path(path)?;
        if target.fixture {
            relative = existing_audio_path(&contents, previous, relative)?;
        }
        if inventory.get(relative).is_some_and(Option::is_some) {
            continue;
        }
        let (digest, size) = digest_media(&source.path)?;
        add_file(&mut inventory, relative, digest);
        sources.push((source, relative, size));
    }
    if target.fixture {
        for (path, digest) in previous {
            if digest.is_some() && is_appledouble_companion(&contents.join(path))? {
                inventory.insert(path.clone(), *digest);
            }
        }
    }
    let delta = AudioDelta::new(previous, &inventory)?;
    let mut changes = CatalogSyncChanges::default();
    let mut audio_changes = Vec::new();
    for (source, relative, size) in sources {
        let kind = match delta.change(relative) {
            Some(AudioChange::Add(_)) => {
                changes.added += 1;
                CatalogSyncChangeKind::Add
            }
            Some(AudioChange::Update(..)) => {
                changes.changed += 1;
                CatalogSyncChangeKind::Update
            }
            Some(AudioChange::Unchanged(_)) => {
                changes.unchanged += 1;
                continue;
            }
            _ => return Err("Missing sync audio plan".into()),
        };
        changes.bytes_to_copy += size;
        audio_changes.push(CatalogSyncAudioChange {
            kind,
            path: Path::new("Contents").join(relative),
            title: Some(source.track.name.clone()),
        });
    }
    for relative in delta.removed() {
        changes.removed += 1;
        let path = Path::new("Contents").join(relative);
        audio_changes.push(CatalogSyncAudioChange {
            kind: CatalogSyncChangeKind::Remove,
            title: previous_playlists.as_ref().and_then(|playlists| {
                playlists
                    .audio_title(&target.path().join(&path))
                    .map(str::to_owned)
            }),
            path,
        });
    }
    if target.fixture && target.previous_audio().is_some() && !audio_changes.is_empty() {
        return Err(invalid("managed fixture audio differs").into());
    }
    let free_bytes = verify_transfer_space(target.path(), changes.bytes_to_copy)?;
    Ok(CatalogSyncPlan {
        target,
        catalog,
        selection: selection.to_vec(),
        preserve_folders,
        tree,
        inventory,
        changes,
        audio_changes,
        playlist_changes,
        free_bytes,
        settings: None,
    })
}

fn verified_playlists(target: &SyncTarget) -> Result<Option<UsbPlaylists>> {
    let Some(inventory) = target.managed_library() else {
        return Ok(None);
    };
    let playlists = browse_usb_playlists(target.path())?;
    let library = target.path().join(target.library_dir());
    if !playlists.has_both_formats()
        || !playlists.fingerprints().all(|(path, digest)| {
            path.strip_prefix(&library)
                .is_ok_and(|relative| inventory.get(relative) == Some(&Some(*digest)))
        })
    {
        return Err(invalid(
            "The USB databases changed while checking playlists. Preview the sync again.",
        )
        .into());
    }
    Ok(Some(playlists))
}

fn playlist_entries(tree: &ExportTree) -> impl Iterator<Item = (Vec<String>, &[usize])> {
    tree.playlists.iter().filter_map(|playlist| {
        let entries = playlist.entries.as_deref()?;
        let mut path = vec![playlist.name.clone()];
        let mut parent = playlist.parent;
        while let Some(index) = parent {
            let folder = &tree.playlists[index];
            path.push(folder.name.clone());
            parent = folder.parent;
        }
        path.reverse();
        Some((path, entries))
    })
}

fn playlist_changes(
    target: &SyncTarget,
    tree: &ExportTree,
    source_paths: &[String],
    previous: Option<&UsbPlaylists>,
) -> Result<Vec<CatalogSyncPlaylistChange>> {
    use CatalogSyncChangeKind::{Add, Remove, Update};
    let mut before = BTreeMap::new();
    if let Some(previous) = previous {
        for choice in previous
            .playlists()
            .iter()
            .filter(|playlist| playlist.format == UsbLibraryFormat::DeviceLibrary)
        {
            if choice.comparison != UsbPlaylistComparison::Same {
                return Err(
                    invalid("The managed USB libraries disagree on playlist contents").into(),
                );
            }
            before.insert(choice.path.as_slice(), previous.audio_paths(choice));
        }
        if before.len() * 2 != previous.playlists().len() {
            return Err(invalid("The managed USB libraries disagree on playlist names").into());
        }
    }
    let destination = source_paths
        .iter()
        .map(|path| transfer_path(path).map(|path| target.path().join(path)))
        .collect::<Result<Vec<_>>>()?;
    let mut changes = Vec::new();
    for (path, entries) in playlist_entries(tree) {
        let kind = match before.remove(path.as_slice()) {
            None => Add,
            Some(old)
                if old
                    .iter()
                    .map(Option::as_ref)
                    .eq(entries.iter().map(|&i| Some(&destination[i]))) =>
            {
                continue;
            }
            Some(_) => Update,
        };
        changes.push(CatalogSyncPlaylistChange {
            kind,
            playlist: UsbPlaylistInventory {
                path,
                track_count: entries.len(),
            },
        });
    }
    changes.extend(
        before
            .into_iter()
            .map(|(path, entries)| CatalogSyncPlaylistChange {
                kind: Remove,
                playlist: UsbPlaylistInventory {
                    path: path.to_owned(),
                    track_count: entries.len(),
                },
            }),
    );
    Ok(changes)
}

/// Publish the approved preview. A changed catalog, source file, or destination
/// requires a new preview. Unchanged audio is read for waveform analysis in place.
pub fn sync_catalog_playlist(plan: CatalogSyncPlan) -> Result<()> {
    sync(plan, None)
}

fn sync(plan: CatalogSyncPlan, backup: Option<VerifiedBackup>) -> Result<()> {
    let CatalogSyncPlan {
        target,
        catalog,
        selection,
        preserve_folders,
        tree,
        inventory,
        changes,
        settings,
        ..
    } = plan;
    verify_transfer_space(target.path(), changes.bytes_to_copy)?;
    if !tree.matches(&ExportTree::load(&catalog, &selection, preserve_folders)?) {
        return Err("The playlist changed since preview. Preview the sync again.".into());
    }
    verify_player_import(&target, &catalog)?;
    let destination = target.path().to_path_buf();
    let library_dir = target.library_dir();
    let fixture = target.fixture;
    let contents = destination.join("Contents");
    let build = |stage: &Path, delta: &AudioDelta<'_>| {
        fs::create_dir(stage.join("Contents"))?;
        let mut verified = BTreeMap::<String, PathBuf>::new();
        tree.build(stage, library_dir, Some(&destination), |source| {
            let path = managed_path(source, fixture);
            let file = match verified.entry(path.clone()) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => {
                    let relative = transfer_path(&path)?;
                    let mut inventory_path = media_path(&path)?;
                    if fixture {
                        inventory_path =
                            existing_audio_path(&contents, delta.previous_audio(), inventory_path)?;
                    }
                    let file = match delta.change(inventory_path) {
                        Some(AudioChange::Unchanged(digest)) => {
                            if digest_media(&source.path)?.0 != digest {
                                return Err(
                                    "Audio source changed since preview. Preview the sync again."
                                        .into(),
                                );
                            }
                            destination.join(relative)
                        }
                        Some(AudioChange::Add(_) | AudioChange::Update(..)) => {
                            let file = stage.join(relative);
                            // The publisher checks staged digests before moving any files.
                            copy_media(&source.path, &file)?;
                            file
                        }
                        _ => return Err("Missing sync audio plan".into()),
                    };
                    entry.insert(file).clone()
                }
            };
            Ok((path, file))
        })?;
        if let Some(settings) = settings {
            settings.stage(&stage.join(library_dir))?;
        }
        Ok(())
    };
    match backup {
        Some(backup) => backup.publish(inventory, build),
        None => target.publish(inventory, build),
    }
    .map_err(|error| std::io::Error::other(error.to_string()).into())
}

fn verify_transfer_space(destination: &Path, audio: u64) -> Result<Option<u64>> {
    #[cfg(unix)]
    let free = {
        let stats = rustix::fs::statvfs(destination)?;
        Some(stats.f_bavail.saturating_mul(stats.f_frsize))
    };
    #[cfg(not(unix))]
    let free: Option<u64> = None;

    if let Some(free) = free
        && free < audio
    {
        return Err(invalid(format!(
            "{} has {:.1} MiB available. The audio copy alone needs {:.1} MiB, plus library and analysis files.",
            destination.display(), free as f64 / 1_048_576.0, audio as f64 / 1_048_576.0
        )).into());
    }
    Ok(free)
}

fn verify_player_import(target: &SyncTarget, catalog: &Path) -> Result<()> {
    if target.has_player_edits() {
        for format in target.edited_formats() {
            crate::inspect_usb_device_format(target.path(), catalog, format)
                .and_then(|review| review.require_imported())
                .map_err(|error| invalid(format!("{}: {error}", format.label())))?;
        }
        target.verify_player_snapshot()?;
    }
    Ok(())
}

fn digest_media(path: &Path) -> Result<([u8; 32], u64)> {
    let mut hash = Sha256::new();
    let size = read_media(path, &mut hash)?;
    Ok((hash.finalize().into(), size))
}

fn media_path(path: &str) -> Result<&Path> {
    Ok(transfer_path(path)?.strip_prefix("Contents")?)
}

fn managed_path(source: &SourceTrack, fixture: bool) -> String {
    if fixture {
        return fixture_path(source);
    }
    // Stable device paths are independent of playlist order and tag edits.
    // Use 160 bits of the canonical path's digest and a short bucket directory
    // so even a large library stays within the legacy filename budget.
    let key = format!("{:x}", Sha256::digest(source.track.location.as_bytes()));
    let extension = source
        .path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    format!(
        "/Contents/Wavebox/{}/{}.{}",
        &key[..2],
        &key[2..40],
        extension.to_ascii_lowercase()
    )
}
