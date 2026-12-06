use std::{collections::HashSet, path::Path};

use crate::{CatalogExportSelection, UsbAdoptionPreview, catalog_playlists, preview_usb_adoption};

use super::*;

/// Review the union of both USB libraries. The preferred version keeps the
/// original name when two playlists at the same path have different contents.
/// Distinct alternative versions retain their order under a unique name.
pub fn preview_usb_reconciliation(
    browse: &UsbPlaylists,
    preferred: UsbLibraryFormat,
    catalog: &Path,
) -> Result<UsbPlaylistReview> {
    if !browse.has_both_formats() || browse.databases[0].layout != browse.databases[1].layout {
        return Err(invalid("Choose a USB containing both library formats together").into());
    }
    let (choices, duplicates) = plan_playlists(browse, preferred)?;
    if choices.is_empty() {
        return Err("The USB libraries contain no playlists".into());
    }
    let choices: Vec<_> = choices.iter().collect();
    let mut review = preview_usb_playlists(
        browse,
        &choices,
        &["Reconcile USB playlists".into()],
        catalog,
        Some(preferred),
    )?;
    review.duplicate_playlists += duplicates;
    review.playlists.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(review)
}

/// Take a completed reconciliation import straight to the normal verified
/// backup and adoption preview. The original libraries must still match.
pub fn preview_reconciled_usb_adoption(
    review: &UsbPlaylistReview,
    report: &DeviceImportReport,
) -> Result<UsbAdoptionPreview> {
    if !review.is_reconciliation() || report.playlist_ids.len() != review.playlist_count() {
        return Err(
            invalid("Import the reconciled playlists before previewing USB adoption").into(),
        );
    }
    review.verify_reconciliation_sources()?;
    let rows: HashMap<_, _> = catalog_playlists(&review.catalog)?
        .into_iter()
        .map(|row| (row.id, row))
        .collect();
    for (playlist, id) in review.playlists.iter().zip(&report.playlist_ids) {
        if !rows.get(id).is_some_and(|row| {
            row.path == playlist.path && playlist.source == Path::new(&row.source)
        }) {
            return Err(invalid("The imported playlists changed. Review the USB again.").into());
        }
    }
    let selection: Vec<_> = report
        .playlist_ids
        .iter()
        .copied()
        .map(CatalogExportSelection::Playlist)
        .collect();
    let preview = preview_usb_adoption(&review.catalog, &selection, &review.root)?;
    review.verify_reconciliation_sources()?;
    Ok(preview)
}

fn path_key(path: &[String]) -> Vec<String> {
    path.iter().map(|name| name.to_lowercase()).collect()
}

fn plan_playlists(
    browse: &UsbPlaylists,
    preferred: UsbLibraryFormat,
) -> Result<(Vec<UsbPlaylistChoice>, usize)> {
    let originals: HashSet<_> = browse
        .choices
        .iter()
        .map(|choice| path_key(&choice.path))
        .collect();
    let folders: HashSet<_> = browse
        .choices
        .iter()
        .flat_map(|choice| (1..choice.path.len()).map(|depth| path_key(&choice.path[..depth])))
        .collect();
    let mut folder_spelling = HashMap::new();
    let mut assigned = HashSet::new();
    let mut seen_versions = HashMap::<_, Vec<&[Option<PathBuf>]>>::new();
    let mut reconciled = Vec::new();
    let choices = browse.choices.iter();
    for choice in choices
        .clone()
        .filter(|choice| choice.format == preferred)
        .chain(choices.filter(|choice| choice.format != preferred))
    {
        let key = path_key(&choice.path);
        let versions = seen_versions.entry(key.clone()).or_default();
        let entries = browse.contents[choice.source]
            .get(&choice.id)
            .map_or(&[][..], Vec::as_slice);
        if entries.iter().all(Option::is_some) && versions.contains(&entries) {
            continue;
        }
        versions.push(entries);
        let mut resolved = choice.clone();
        for depth in 1..resolved.path.len() {
            let spelling = folder_spelling
                .entry(key[..depth].to_vec())
                .or_insert_with(|| resolved.path[depth - 1].clone());
            resolved.path[depth - 1].clone_from(spelling);
        }
        if folders.contains(&key) || !assigned.insert(key) {
            let name = choice.path.last().ok_or("Missing USB playlist name")?;
            let format = choice.format.label();
            for index in 1.. {
                let suffix = if index == 1 {
                    format!("[{format}]")
                } else {
                    format!("[{format} {index}]")
                };
                *resolved
                    .path
                    .last_mut()
                    .ok_or("Missing USB playlist name")? = format!("{name} {suffix}");
                let name_key = path_key(&resolved.path);
                if !originals.contains(&name_key)
                    && !folders.contains(&name_key)
                    && assigned.insert(name_key)
                {
                    break;
                }
            }
        }
        reconciled.push(resolved);
    }
    let duplicates = browse.choices.len() - reconciled.len();
    Ok((reconciled, duplicates))
}
