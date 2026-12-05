use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use rbox::{
    DeviceLibrary, OneLibrary,
    devlib::binary::{DatabaseKind, PageType, TableKind},
};
use sha2::{Digest, Sha256};

use crate::{UsbLibraryFormat, UsbPlaylists, browse_usb_playlists};

use super::{
    Publication, SyncTarget, adoption::copy_tree, player::onelibrary, read_tree, verify_tree,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const LEGACY: &str = "rekordbox/export.pdb";

/// Copies of one playlist path whose ordered memberships were verified.
#[derive(Debug)]
pub struct UsbDuplicatePlaylist {
    pub path: Vec<String>,
    pub formats: Vec<UsbDuplicateFormat>,
}

#[derive(Debug)]
pub struct UsbDuplicateFormat {
    pub format: UsbLibraryFormat,
    pub keep: i64,
    pub remove: Vec<i64>,
    pub entries: usize,
}

/// A read-only review tied to the exact managed USB generation and library bytes.
pub struct UsbDuplicateCleanup {
    target: SyncTarget,
    groups: Vec<UsbDuplicatePlaylist>,
    unresolved: Vec<Vec<String>>,
}

impl UsbDuplicateCleanup {
    pub fn root(&self) -> &Path {
        self.target.path()
    }

    pub fn groups(&self) -> &[UsbDuplicatePlaylist] {
        &self.groups
    }

    pub fn unresolved(&self) -> &[Vec<String>] {
        &self.unresolved
    }

    /// Publish the reviewed playlist removals under the managed USB journal.
    pub fn apply(self) -> Result<usize> {
        let UsbDuplicateCleanup { target, groups, .. } = self;
        let legacy = removal_ids(&groups, UsbLibraryFormat::DeviceLibrary);
        let modern = removal_ids(&groups, UsbLibraryFormat::OneLibrary);
        let removed = legacy.len() + modern.len();
        if removed == 0 {
            return Ok(0);
        }
        let layout = target.library_dir();
        let source = target.path().join(layout);
        let library = target
            .managed_library()
            .ok_or("USB is no longer managed")?
            .clone();
        let previous = target.previous.as_ref().ok_or("USB is no longer managed")?;
        let audio = previous.audio.clone();
        let baseline = previous
            .one_library_v1
            .clone()
            .ok_or("USB has no OneLibrary baseline")?;
        target
            .publish_with_checkpoint(
                Publication::PlaylistCleanup(audio),
                |stage| {
                    fs::create_dir(stage.join("Contents"))?;
                    let staged = stage.join(layout);
                    copy_tree(&source, &staged, &library)?;
                    verify_tree(&staged, &library, "USB library changed during staging")?;
                    if !legacy.is_empty() {
                        remove_legacy(&staged.join(LEGACY), &legacy)?;
                    }
                    if !modern.is_empty() {
                        onelibrary::remove_playlists(&staged.join(onelibrary::DATABASE), &modern)?;
                    }
                    let current = read_tree(&staged, false)?.ok_or("Missing staged libraries")?;
                    for (path, digest) in &current {
                        if (path == Path::new(LEGACY) && !legacy.is_empty())
                            || (path == Path::new(onelibrary::DATABASE) && !modern.is_empty())
                        {
                            if digest.is_none() {
                                return Err("A staged database is missing".into());
                            }
                        } else if library.get(path) != Some(digest) {
                            return Err(
                                "Staging changed files outside the playlist databases".into()
                            );
                        }
                    }
                    if current.len() != library.len() {
                        return Err("Staging changed the number of library files".into());
                    }
                    let digest = current
                        .get(Path::new(onelibrary::DATABASE))
                        .and_then(Option::as_ref)
                        .ok_or("Missing staged OneLibrary database")?;
                    baseline.check(&staged, digest, &[])?;
                    Ok(())
                },
                |_| Ok(()),
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(removed)
    }
}

/// Review equivalent same-path copies on a Wavebox-managed dual-format USB.
/// A path must have a verified survivor in each library before cleanup can remove a copy.
pub fn preview_usb_duplicate_cleanup(root: &Path) -> Result<UsbDuplicateCleanup> {
    let browse = browse_usb_playlists(root)?;
    if !browse.has_both_formats() {
        return Err(
            "Duplicate cleanup requires a Wavebox-managed USB with both library formats".into(),
        );
    }
    let mut layout = None;
    for (path, _) in browse.fingerprints() {
        let hidden = path.starts_with(browse.root.join(".PIONEER"));
        if layout.replace(hidden).is_some_and(|first| first != hidden) {
            return Err("The library formats use different USB directories".into());
        }
    }
    let (groups, unresolved) = duplicates(&browse);
    let modern = removal_ids(&groups, UsbLibraryFormat::OneLibrary);
    let target = SyncTarget::inspect_with_cleanup(&browse.root, layout.unwrap_or(false), &modern)?;
    let library = target
        .managed_library()
        .ok_or("Duplicate cleanup requires a Wavebox-managed USB")?;
    let library_root = target.path().join(target.library_dir());
    if !browse.fingerprints().all(|(path, digest)| {
        path.strip_prefix(&library_root)
            .is_ok_and(|path| library.get(path) == Some(&Some(*digest)))
    }) {
        return Err("USB playlists changed during duplicate review".into());
    }
    verify_pairs(&library_root, &groups, &browse)?;
    target.verify_player_snapshot()?;
    Ok(UsbDuplicateCleanup {
        target,
        groups,
        unresolved,
    })
}

fn duplicates(browse: &UsbPlaylists) -> (Vec<UsbDuplicatePlaylist>, Vec<Vec<String>>) {
    let mut by_path = BTreeMap::<_, [_; 2]>::new();
    for choice in browse.playlists() {
        let index = usize::from(choice.format == UsbLibraryFormat::OneLibrary);
        by_path
            .entry(&choice.path)
            .or_insert_with(|| [Vec::new(), Vec::new()])[index]
            .push(choice);
    }
    let mut groups = Vec::new();
    let mut unresolved = Vec::new();
    for (path, formats) in by_path {
        if formats.iter().all(|copies| copies.len() <= 1) {
            continue;
        }
        let reference = browse.audio_paths(formats.iter().flatten().next().unwrap());
        if reference.iter().any(Option::is_none)
            || formats.iter().any(|copies| {
                copies.is_empty()
                    || copies
                        .iter()
                        .any(|choice| browse.audio_paths(choice) != reference)
            })
        {
            unresolved.push(path.clone());
            continue;
        }
        let formats = formats
            .into_iter()
            .map(|mut copies| {
                copies.sort_by_key(|choice| choice.id);
                UsbDuplicateFormat {
                    format: copies[0].format,
                    keep: copies[0].id,
                    remove: copies[1..].iter().map(|choice| choice.id).collect(),
                    entries: reference.len(),
                }
            })
            .collect();
        groups.push(UsbDuplicatePlaylist {
            path: path.clone(),
            formats,
        });
    }
    (groups, unresolved)
}

fn removal_ids(groups: &[UsbDuplicatePlaylist], format: UsbLibraryFormat) -> Vec<i64> {
    groups
        .iter()
        .flat_map(|group| &group.formats)
        .filter(|plan| plan.format == format)
        .flat_map(|plan| plan.remove.iter().copied())
        .collect()
}

fn verify_pairs(root: &Path, groups: &[UsbDuplicatePlaylist], browse: &UsbPlaylists) -> Result<()> {
    if groups.is_empty() {
        return Ok(());
    }
    let mut legacy = DeviceLibrary::from_paths(root.join(LEGACY), None)?;
    let legacy_nodes: BTreeMap<_, _> = legacy
        .get_playlists()?
        .into_iter()
        .map(|node| (node.id, node))
        .collect();
    let native = browse
        .fingerprints()
        .find(|(path, _)| path.ends_with(onelibrary::DATABASE))
        .map(|(_, digest)| digest)
        .ok_or("Missing OneLibrary fingerprint")?;
    onelibrary::with_verified_copy(root, native, |path| {
        let modern = OneLibrary::from_path(path)?;
        let modern_nodes: BTreeMap<_, _> = modern
            .get_playlists()?
            .into_iter()
            .map(|node| (node.id, node))
            .collect();
        for plan in groups.iter().flat_map(|group| &group.formats) {
            match plan.format {
                UsbLibraryFormat::DeviceLibrary => {
                    let keep = legacy_nodes
                        .get(&plan.keep)
                        .ok_or("Missing Device Library playlist")?;
                    let keep_entries = legacy
                        .get_playlist_entries(keep.id)?
                        .into_iter()
                        .map(|entry| entry.content_id)
                        .collect::<Vec<_>>();
                    for id in &plan.remove {
                        let other = legacy_nodes.get(id).ok_or("Missing Device Library copy")?;
                        if keep.parent_id != other.parent_id
                            || keep.attribute != other.attribute
                            || keep.name != other.name
                            || !legacy
                                .get_playlist_entries(other.id)?
                                .into_iter()
                                .map(|entry| entry.content_id)
                                .eq(keep_entries.iter().copied())
                        {
                            return Err("Device Library copies have different playlist data".into());
                        }
                    }
                }
                UsbLibraryFormat::OneLibrary => {
                    let keep = modern_nodes
                        .get(&plan.keep)
                        .ok_or("Missing OneLibrary playlist")?;
                    let keep_entries = modern
                        .get_playlist_contents(keep.id)?
                        .into_iter()
                        .map(|track| track.id)
                        .collect::<Vec<_>>();
                    for id in &plan.remove {
                        let other = modern_nodes.get(id).ok_or("Missing OneLibrary copy")?;
                        if keep.parent_id != other.parent_id
                            || keep.attribute != other.attribute
                            || keep.name != other.name
                            || keep.image_id != other.image_id
                            || !modern
                                .get_playlist_contents(other.id)?
                                .into_iter()
                                .map(|track| track.id)
                                .eq(keep_entries.iter().copied())
                        {
                            return Err("OneLibrary copies have different playlist data".into());
                        }
                    }
                }
            }
        }
        Ok(())
    })
    .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

fn remove_legacy(
    path: &Path,
    removed: &[i64],
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut database = DeviceLibrary::from_paths(path, None)?;
    let ids: BTreeSet<_> = removed.iter().copied().collect();
    let expected = legacy_scope(&mut database, &ids)?;
    let protected = legacy_protected_rows(&mut database)?;
    database.delete_playlists(removed)?;
    database.save()?;
    let mut reopened = DeviceLibrary::from_paths(path, None)?;
    if legacy_scope(&mut reopened, &BTreeSet::new())? != expected
        || legacy_protected_rows(&mut reopened)? != protected
    {
        return Err("Staged Device Library changed outside the reviewed playlist copies".into());
    }
    Ok(())
}

fn legacy_protected_rows(
    database: &mut DeviceLibrary,
) -> std::result::Result<[u8; 32], Box<dyn std::error::Error>> {
    let connection = database.standard_mut();
    let mut hash = Sha256::new();
    for pointer in connection.header().tables.clone() {
        let table = DatabaseKind::Standard.table_kind(pointer.table_type);
        if matches!(
            table,
            TableKind::Standard(PageType::PlaylistTree | PageType::PlaylistEntries)
        ) {
            continue;
        }
        hash.update(pointer.table_type.to_le_bytes());
        for row in connection.iter_raw(table)? {
            let row = row?;
            hash.update((row.as_bytes().len() as u64).to_le_bytes());
            hash.update(row.as_bytes());
        }
        hash.update(0_u64.to_le_bytes());
    }
    Ok(hash.finalize().into())
}

type LegacyScope = (Vec<(i64, i64, bool, String)>, Vec<(i64, u32, i64)>);

fn legacy_scope(
    database: &mut DeviceLibrary,
    ids: &BTreeSet<i64>,
) -> std::result::Result<LegacyScope, Box<dyn std::error::Error>> {
    let mut nodes = database.get_playlists()?;
    nodes.sort_by_key(|node| (node.parent_id, node.seq, node.id));
    let nodes = nodes
        .into_iter()
        .filter(|node| !ids.contains(&node.id))
        .map(|node| {
            (
                node.id,
                node.parent_id,
                node.attribute == rbox::core::enums::PlaylistType::Folder,
                node.name,
            )
        })
        .collect();
    let mut entries = database
        .get_playlist_associations()?
        .into_iter()
        .filter(|entry| !ids.contains(&entry.playlist_id))
        .map(|entry| (entry.playlist_id, entry.seq, entry.content_id))
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| (entry.0, entry.1));
    Ok((nodes, entries))
}
