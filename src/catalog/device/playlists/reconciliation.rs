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
    let preferred_choices: Vec<_> = choices
        .iter()
        .filter(|choice| choice.format == preferred)
        .collect();
    let other_choices: Vec<_> = choices
        .iter()
        .filter(|choice| choice.format != preferred)
        .collect();
    let heading = ["Reconcile USB playlists".to_owned()];
    let mut reviews = [preferred_choices, other_choices]
        .into_iter()
        .filter(|choices| !choices.is_empty())
        .map(|choices| preview_usb_playlists(browse, &choices, &heading, catalog));
    let mut review = reviews
        .next()
        .ok_or("The USB libraries contain no playlists")??;
    for other in reviews {
        combine_reviews(&mut review, other?)?;
    }
    review.format = preferred;
    review.duplicate_playlists += duplicates;
    review.is_folder = true;
    review.reconciliation_sources.clone_from(&browse.databases);
    let source = PathBuf::from(format!(
        "wavebox-usb-reconciliation:{}",
        browse.root.display()
    ));
    for playlist in &mut review.playlists {
        playlist.source.clone_from(&source);
    }
    review.playlists.sort_by(|a, b| a.path.cmp(&b.path));
    review.verify_reconciliation_sources()?;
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

fn combine_reviews(review: &mut UsbPlaylistReview, other: UsbPlaylistReview) -> Result<()> {
    let offset = review.entries.len();
    review.entries.extend(other.entries);
    review
        .playlists
        .extend(other.playlists.into_iter().map(|mut playlist| {
            playlist.rows = (playlist.rows.start + offset)..(playlist.rows.end + offset);
            playlist
        }));
    review.analysis_issues += other.analysis_issues;
    review.duplicate_playlists += other.duplicate_playlists;
    for (digest, copy) in other.copies {
        match review.copies.entry(digest) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(copy);
            }
            std::collections::btree_map::Entry::Occupied(entry) => {
                if !entry.get().matches(&copy.metadata, &copy.marks, &copy.grid) {
                    review.analysis_issues += 1;
                }
            }
        }
    }
    for (id, matched) in other.matched {
        match review.matched.entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(matched);
            }
            Entry::Occupied(entry) if entry.get().1 == matched.1 => {}
            Entry::Occupied(_) => {
                return Err(invalid("Catalog audio changed during USB review").into());
            }
        }
    }
    for incoming in other.cues {
        let Some(existing) = review
            .cues
            .iter_mut()
            .find(|item| item.catalog_id == incoming.catalog_id)
        else {
            review.cues.push(incoming);
            continue;
        };
        if existing.before != incoming.before {
            return Err(invalid("Catalog preparation changed during USB review").into());
        }
        for (marks, additions) in [
            (&mut existing.additions, incoming.additions),
            (&mut existing.conflicts, incoming.conflicts),
        ] {
            for mark in additions {
                if marks.contains(&mark) {
                    continue;
                }
                if mark.slot.is_some() && marks.iter().any(|item| item.slot == mark.slot) {
                    review.analysis_issues += 1;
                } else {
                    marks.push(mark);
                }
            }
        }
    }
    Ok(())
}
