use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
};

use baken_export::{
    anlz::{generate, hash::AnlzSlots, rewrite},
    collection::{Cue, Tempo, Track},
    layout::Layout,
    pdb::rows::TrackRow,
};
use rbox::{anlz::Anlz, core::enums::FileType};
use symphonia::{
    core::{
        codecs::{
            CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC, CODEC_TYPE_MP3, CODEC_TYPE_PCM_S16BE,
            CODEC_TYPE_PCM_S16LE, CODEC_TYPE_PCM_S24BE, CODEC_TYPE_PCM_S24LE,
        },
        formats::FormatOptions,
        io::MediaSourceStream,
        meta::MetadataOptions,
        probe::Hint,
    },
    default::get_probe,
};

use crate::{CatalogTrack, MarkKind, TrackPreparation, catalog::export_snapshot};

use super::{
    CatalogExportSelection, LibraryPlaylist, LibraryTrack, UsbMySettingsProfile,
    track_analysis_path, write_device_libraries, write_fresh_export,
};

mod sync;
pub(crate) use sync::sync_fixture_playlist;
pub use sync::{BackedUpUsbAdoption, UsbAdoptionPreview, preview_usb_adoption};
pub use sync::{
    CatalogSyncAudioChange, CatalogSyncChangeKind, CatalogSyncChanges, CatalogSyncPlan,
    CatalogSyncPlaylistChange, preview_catalog_sync, preview_catalog_tree_sync,
    preview_catalog_tree_sync_with_settings, sync_catalog_playlist,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Track-specific problems that prevent a USB export.
#[derive(Debug)]
pub struct UsbMediaIssues(Vec<String>);

impl UsbMediaIssues {
    pub fn messages(&self) -> &[String] {
        &self.0
    }
}

impl std::fmt::Display for UsbMediaIssues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("\n"))
    }
}

impl std::error::Error for UsbMediaIssues {}

/// Stage and verify Device Library and OneLibrary for one saved playlist, then
/// publish a new transfer-ready directory under `output_parent`.
///
/// Set `hfs_plus` for a Mac OS Extended destination so the package uses `.PIONEER`.
/// No existing export or media file is changed.
pub fn export_catalog_playlist(
    catalog: &Path,
    playlist_id: i64,
    output_parent: &Path,
    hfs_plus: bool,
) -> Result<PathBuf> {
    let tree = ExportTree::load(
        catalog,
        &[CatalogExportSelection::Playlist(playlist_id)],
        false,
    )?;
    export_tree(tree, output_parent, hfs_plus, None)
}

/// Build a transfer-ready package for the selected playlist trees.
pub fn export_catalog_tree(
    catalog: &Path,
    selection: &[CatalogExportSelection],
    output_parent: &Path,
    hfs_plus: bool,
) -> Result<PathBuf> {
    let tree = ExportTree::load(catalog, selection, true)?;
    export_tree(tree, output_parent, hfs_plus, None)
}

/// Include a validated My Settings profile alongside the two libraries in a fresh transfer package.
pub fn export_catalog_tree_with_settings(
    catalog: &Path,
    selection: &[CatalogExportSelection],
    output_parent: &Path,
    hfs_plus: bool,
    settings: &UsbMySettingsProfile,
) -> Result<PathBuf> {
    let tree = ExportTree::load(catalog, selection, true)?;
    export_tree(tree, output_parent, hfs_plus, Some(settings))
}

fn export_tree(
    tree: ExportTree,
    output_parent: &Path,
    hfs_plus: bool,
    settings: Option<&UsbMySettingsProfile>,
) -> Result<PathBuf> {
    let library_dir = if hfs_plus { ".PIONEER" } else { "PIONEER" };
    write_fresh_export(output_parent, |root| {
        let mut layout = Layout::default();
        let mut audio_paths = HashMap::new();
        tree.build(root, library_dir, None, |source| {
            let path = copy_audio(root, source, &mut layout, &mut audio_paths)?;
            let file = root.join(transfer_path(&path)?);
            Ok((path, file))
        })?;
        if let Some(settings) = settings {
            settings.stage(&root.join(library_dir))?;
        }
        Ok(())
    })
    .map_err(|error| io::Error::other(error.to_string()).into())
}

pub(crate) fn stage_fixture_playlist(
    catalog: &Path,
    playlist_id: i64,
    root: &Path,
    library_dir: &str,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let tree = ExportTree::load(
        catalog,
        &[CatalogExportSelection::Playlist(playlist_id)],
        false,
    )
    .map_err(|error| error as Box<dyn std::error::Error>)?;
    tree.build(root, library_dir, None, |source| {
        let path = fixture_path(source);
        let staged = root.join(transfer_path(&path)?);
        copy_media(&source.path, &staged)?;
        Ok((path, staged))
    })
}

// Keep the fixture's flat paths stable across revisions and scratch catalogs.
fn fixture_path(source: &SourceTrack) -> String {
    format!("/Contents/{}", source.track.file_name())
}

struct ExportTree {
    name: String,
    playlist_count: usize,
    sources: Vec<SourceTrack>,
    playlists: Vec<LibraryPlaylist>,
}

impl ExportTree {
    fn load(
        catalog: &Path,
        selection: &[CatalogExportSelection],
        preserve_folders: bool,
    ) -> Result<Self> {
        let snapshot = export_snapshot(catalog, selection)?;
        if snapshot.tracks.is_empty() {
            return Err("Choose at least one playlist with tracks".into());
        }
        let playlist_count = snapshot.playlists.len();
        let mut playlists = Vec::<LibraryPlaylist>::new();
        let mut names = HashMap::<(Option<usize>, String), (String, usize)>::new();
        for playlist in snapshot.playlists {
            let mut parent = None;
            let (name, ancestors) = playlist.path.split_last().ok_or("Missing playlist name")?;
            if preserve_folders {
                for folder in ancestors {
                    validate_text(folder, "Playlist folder name")?;
                    let key = (parent, folder.to_lowercase());
                    let index = match names.get(&key) {
                        Some((source, index))
                            if *source == playlist.source
                                && playlists[*index].entries.is_none()
                                && playlists[*index].name == *folder =>
                        {
                            *index
                        }
                        Some(_) => {
                            return Err(
                                invalid(format!("Conflicting USB folder name: {folder}")).into()
                            );
                        }
                        None => {
                            let index = playlists.len();
                            names.insert(key, (playlist.source.clone(), index));
                            playlists.push(LibraryPlaylist {
                                name: folder.clone(),
                                parent,
                                entries: None,
                            });
                            index
                        }
                    };
                    parent = Some(index);
                }
            }
            validate_text(name, "Playlist name")?;
            let key = (parent, name.to_lowercase());
            if names
                .insert(key, (playlist.source, playlists.len()))
                .is_some()
            {
                return Err(invalid(format!("Conflicting USB playlist name: {name}")).into());
            }
            playlists.push(LibraryPlaylist {
                name: name.clone(),
                parent,
                entries: Some(playlist.entries),
            });
        }
        let name = if playlist_count == 1 {
            playlists
                .last()
                .ok_or("Missing export playlist")?
                .name
                .clone()
        } else {
            format!("{playlist_count} playlists")
        };
        let mut sources = Vec::with_capacity(snapshot.tracks.len());
        let mut issues = Vec::new();
        for (track, preparation) in snapshot.tracks {
            match SourceTrack::new(track, preparation) {
                Ok(source) => sources.push(source),
                Err(error) => issues.push(error.to_string()),
            }
        }
        if !issues.is_empty() {
            return Err(UsbMediaIssues(issues).into());
        }
        Ok(Self {
            name,
            playlist_count,
            sources,
            playlists,
        })
    }

    fn build(
        self,
        root: &Path,
        library_dir: &str,
        reused_audio_root: Option<&Path>,
        mut locate_audio: impl FnMut(&SourceTrack) -> Result<(String, PathBuf)>,
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let date = baken_export::build::today();
        let mut slots = AnlzSlots::default();
        let mut tracks = Vec::<LibraryTrack>::with_capacity(self.sources.len());
        let mut generated = HashMap::<String, Vec<usize>>::new();
        for (index, source) in self.sources.iter().enumerate() {
            let row = (|| {
                let (audio_path, audio_file) = locate_audio(source)?;
                let device_id = u32::try_from(index + 1)?;
                let prior = generated.entry(audio_path.clone()).or_default();
                // Separate preparations of one file may require distinct cue or grid data.
                if let Some(&shared) = prior.iter().find(|&&other| {
                    let prepared = &self.sources[other].preparation;
                    prepared.grid == source.preparation.grid
                        && prepared.marks == source.preparation.marks
                }) {
                    let mut row = tracks[shared].row.clone();
                    row.id = device_id;
                    return Ok(source.library_track(row));
                }
                let analysis_path = track_analysis_path(library_dir, &audio_path, &mut slots)?;
                let track = source.stage(
                    root,
                    &audio_file,
                    audio_path,
                    analysis_path,
                    &date,
                    device_id,
                )?;
                prior.push(index);
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(track)
            })()
            .map_err(|error| invalid(format!("{}: {error}", source.title())))?;
            tracks.push(row);
        }
        write_device_libraries(
            root,
            library_dir,
            &date,
            tracks,
            &self.playlists,
            reused_audio_root,
        )
    }

    fn matches(&self, other: &Self) -> bool {
        self.playlists == other.playlists
            && self.sources.len() == other.sources.len()
            && self
                .sources
                .iter()
                .zip(&other.sources)
                .all(|(left, right)| {
                    left.id == right.id
                        && left.path == right.path
                        && left.format == right.format
                        && left.track.name == right.track.name
                        && left.track.artist == right.track.artist
                        && left.track.album == right.track.album
                        && left.track.genre == right.track.genre
                        && left.track.rating == right.track.rating
                        && left.track.colour == right.track.colour
                        && left.track.comments == right.track.comments
                        && left.preparation == right.preparation
                })
    }
}

struct SourceTrack {
    id: i64,
    path: PathBuf,
    format: FileType,
    track: Track,
    preparation: TrackPreparation,
}

impl SourceTrack {
    fn new(row: CatalogTrack, preparation: TrackPreparation) -> Result<Self> {
        let title = row.title.as_deref().filter(|title| !title.is_empty());
        let label = title.unwrap_or(&row.location);
        let local = row
            .local_path
            .as_deref()
            .ok_or_else(|| invalid(format!("{label}: no local audio file")))?;
        let path = Path::new(local);
        let path = path.canonicalize().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("{label}: could not open {local}: {error}"),
            )
        })?;
        if !path.is_file() {
            return Err(invalid(format!("{label}: audio path is not a file")).into());
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        let format = FileType::try_from_extension(extension)
            .ok()
            .filter(|format| {
                matches!(
                    format,
                    FileType::WAV
                        | FileType::AIFF
                        | FileType::FLAC
                        | FileType::MP3
                        | FileType::M4A
                        | FileType::ALAC
                )
            })
            .ok_or_else(|| {
                invalid(format!(
                    "{label}: unsupported audio extension {extension:?}"
                ))
            })?;
        let colour = row.color().map(crate::TrackColor::device_rgb);
        let track = Track {
            name: title
                .unwrap_or_else(|| {
                    path.file_stem()
                        .and_then(|value| value.to_str())
                        .unwrap_or("Untitled")
                })
                .to_owned(),
            artist: row.artist.unwrap_or_default(),
            album: row.album.unwrap_or_default(),
            genre: row.genre.unwrap_or_default(),
            comments: row.comment.unwrap_or_default(),
            rating: u32::try_from(row.rating.unwrap_or_default())?.min(5) * 51,
            colour,
            location: path
                .to_str()
                .ok_or("Audio filename must be UTF-8")?
                .to_owned(),
            ..Track::default()
        };
        for (value, field) in [
            (&track.name, "Title"),
            (&track.artist, "Artist"),
            (&track.album, "Album"),
            (&track.genre, "Genre"),
            (&track.comments, "Comments"),
        ] {
            validate_text(value, field).map_err(|error| invalid(format!("{label}: {error}")))?;
        }
        if u32::try_from(fs::metadata(&path)?.len()).is_err() {
            return Err(invalid(format!(
                "{label}: audio exceeds the Device Library size limit"
            ))
            .into());
        }
        probe_audio(&path, format).map_err(|error| invalid(format!("{label}: {error}")))?;
        Ok(Self {
            id: row.id,
            path,
            format,
            track,
            preparation,
        })
    }

    fn title(&self) -> &str {
        &self.track.name
    }

    fn library_track(&self, mut row: TrackRow) -> LibraryTrack {
        row.title.clone_from(&self.track.name);
        row.comment.clone_from(&self.track.comments);
        row.rating = self.track.stars();
        row.color_id = self
            .track
            .colour
            .and_then(crate::TrackColor::from_device_rgb)
            .map_or(0, crate::TrackColor::device_id);
        LibraryTrack {
            master_id: self.id,
            artist: (!self.track.artist.is_empty()).then(|| self.track.artist.clone()),
            album: (!self.track.album.is_empty()).then(|| self.track.album.clone()),
            genre: (!self.track.genre.is_empty()).then(|| self.track.genre.clone()),
            row,
        }
    }

    fn stage(
        &self,
        root: &Path,
        staged_audio: &Path,
        audio_path: String,
        analysis_path: String,
        date: &str,
        device_id: u32,
    ) -> Result<LibraryTrack> {
        let (format, bit_depth) = probe_audio(staged_audio, self.format)?;
        let measured = generate::measure(staged_audio)?;
        let duration = measured.duration_ms();
        let file_size = u32::try_from(fs::metadata(staged_audio)?.len())?;
        if duration <= 0.0 || duration.round() > f64::from(u16::MAX) * 1_000.0 {
            return Err("Audio duration is outside the Device Library range".into());
        }
        if !(1..=2).contains(&measured.channels) {
            return Err("USB export requires mono or stereo audio".into());
        }
        let mut track = self.track.clone();
        track.tempos = export_tempos(&self.preparation, duration)?;
        track.average_bpm = track.tempos.first().map_or(0.0, |anchor| anchor.bpm);
        track.cues = export_cues(&self.preparation, duration)?;
        let mpeg = if format == FileType::MP3 {
            let mpeg = rewrite::mp3_audio(staged_audio)?;
            (mpeg.frames != 0).then_some(mpeg)
        } else {
            None
        };
        let dat = root.join(analysis_path.trim_start_matches('/'));
        fs::create_dir_all(dat.parent().ok_or("Missing analysis directory")?)?;
        let analysis = generate::build_files(
            &track,
            &audio_path,
            &measured,
            mpeg.map(|audio| audio.frames),
        );
        for (ext, file) in ["DAT", "EXT", "2EX"].into_iter().zip(analysis) {
            fs::write(dat.with_extension(ext), file.to_bytes())?;
        }
        write_memory_cue_colors(&dat.with_extension("EXT"), &self.preparation)?;
        let bitrate = mpeg
            .and_then(|audio| audio.kbps())
            .unwrap_or_else(|| (f64::from(file_size) * 8.0 / duration).round() as u32);
        Ok(self.library_track(TrackRow {
            id: device_id,
            filename: audio_path
                .rsplit('/')
                .next()
                .ok_or("Missing exported filename")?
                .into(),
            file_path: audio_path,
            file_type: format as u16,
            file_size,
            duration_seconds: (duration / 1_000.0).round() as u16,
            sample_rate: measured.sample_rate,
            sample_depth: bit_depth,
            bitrate,
            tempo: (track.average_bpm * 100.0).round() as u32,
            analyze_path: analysis_path,
            date_added: date.into(),
            analyze_date: date.into(),
            ..TrackRow::default()
        }))
    }
}

fn copy_audio(
    root: &Path,
    source: &SourceTrack,
    layout: &mut Layout,
    paths: &mut HashMap<PathBuf, String>,
) -> Result<String> {
    if let Some(path) = paths.get(&source.path) {
        return Ok(path.clone());
    }
    let path = layout.assign(&source.track);
    let destination = root.join(transfer_path(&path)?);
    copy_media(&source.path, &destination)?;
    paths.insert(source.path.clone(), path.clone());
    Ok(path)
}

fn copy_media(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination.parent().ok_or("Missing audio directory")?)?;
    let mut output = File::create_new(destination)?;
    read_media(source, &mut output)?;
    Ok(())
}

fn read_media(source: &Path, output: &mut impl io::Write) -> Result<u64> {
    let mut input = File::open(source)?;
    let metadata = input.metadata()?;
    if !metadata.is_file() || u32::try_from(metadata.len()).is_err() {
        return Err(
            "Audio source is not a regular file within the Device Library size limit".into(),
        );
    }
    let copied = io::copy(&mut input, output)?;
    let after = input.metadata()?;
    if copied != metadata.len()
        || after.len() != copied
        || after.modified()? != metadata.modified()?
    {
        return Err("The audio source changed while it was being read".into());
    }
    Ok(copied)
}

fn probe_audio(path: &Path, format: FileType) -> Result<(FileType, u16)> {
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
        hint.with_extension(extension);
    }
    let stream = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    let probe = get_probe().format(
        &hint,
        stream,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    )?;
    let track = probe
        .format
        .default_track()
        .ok_or("No audio codec in the file")?;
    let codec = track.codec_params.codec;
    let correct_format = match (format, codec) {
        (FileType::WAV, CODEC_TYPE_PCM_S16LE | CODEC_TYPE_PCM_S24LE)
        | (
            FileType::AIFF,
            CODEC_TYPE_PCM_S16BE | CODEC_TYPE_PCM_S24BE | CODEC_TYPE_PCM_S16LE
            | CODEC_TYPE_PCM_S24LE,
        )
        | (FileType::FLAC, CODEC_TYPE_FLAC)
        | (FileType::MP3, CODEC_TYPE_MP3)
        | (FileType::M4A, CODEC_TYPE_AAC) => format,
        (FileType::ALAC | FileType::M4A, CODEC_TYPE_ALAC) => FileType::ALAC,
        _ => return Err("The file's audio codec is incompatible with this export format".into()),
    };
    let bit_depth = match correct_format {
        FileType::MP3 | FileType::M4A => 16,
        _ => track
            .codec_params
            .bits_per_sample
            .or(track.codec_params.bits_per_coded_sample)
            .unwrap_or(16),
    };
    Ok((correct_format, u16::try_from(bit_depth)?))
}

fn transfer_path(path: &str) -> Result<&Path> {
    let relative = Path::new(path.trim_start_matches('/'));
    let mut parts = relative.components();
    if parts.next() != Some(Component::Normal("Contents".as_ref()))
        || parts.any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Invalid track destination path".into());
    }
    Ok(relative)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

fn validate_text(value: &str, field: &str) -> Result<()> {
    // Keep exported strings within the legacy writer's fixed 4 KiB row size.
    if value.encode_utf16().count() > 512 || value.contains('\0') {
        return Err(invalid(format!("{field} cannot fit in Device Library")).into());
    }
    Ok(())
}

fn export_tempos(preparation: &TrackPreparation, duration_ms: f64) -> Result<Vec<Tempo>> {
    let mut anchors: Vec<_> = preparation.grid.iter().collect();
    anchors.sort_by_key(|anchor| anchor.start_us);
    let mut tempos = Vec::with_capacity(anchors.len());
    let mut last_ms = None;
    for anchor in anchors {
        let start_ms = anchor.start_us as f64 / 1_000.0;
        let quantized_ms = start_ms.round();
        let centi_bpm = (anchor.bpm * 100.0).round();
        let four_four = anchor.meter.split_once('/').is_some_and(|(beats, unit)| {
            beats.trim().parse::<u32>() == Ok(4) && unit.trim().parse::<u32>() == Ok(4)
        });
        if !four_four || !(1..=4).contains(&anchor.beat) {
            return Err(
                "Device Library beatgrids require 4/4 meter and beat numbers 1 through 4".into(),
            );
        }
        if start_ms < 0.0 || quantized_ms >= duration_ms || last_ms == Some(quantized_ms) {
            return Err("A beatgrid anchor is outside the track or overlaps another anchor".into());
        }
        if !(1.0..=f64::from(u16::MAX)).contains(&centi_bpm) {
            return Err("A beatgrid tempo cannot be represented in Device Library".into());
        }
        last_ms = Some(quantized_ms);
        tempos.push(Tempo {
            inizio: anchor.start_us as f64 / 1_000_000.0,
            bpm: anchor.bpm,
            metro: "4/4".into(),
            battito: u32::try_from(anchor.beat)?,
        });
    }
    Ok(tempos)
}

fn export_cues(preparation: &TrackPreparation, duration_ms: f64) -> Result<Vec<Cue>> {
    if preparation.marks.len() > usize::from(u16::MAX) {
        return Err("Too many cue and loop marks for Device Library".into());
    }
    let mut hot_slots = HashSet::new();
    preparation
        .marks
        .iter()
        .map(|mark| {
            let start_ms = (mark.start_us as f64 / 1_000.0).round();
            if mark.start_us < 0 || start_ms >= duration_ms {
                return Err("A cue falls outside the track".into());
            }
            let end = match (mark.kind, mark.end_us) {
                (MarkKind::Cue, None) => None,
                (MarkKind::Loop, Some(end))
                    if (end as f64 / 1_000.0).round() > start_ms
                        && end as f64 / 1_000.0 <= duration_ms =>
                {
                    Some(end as f64 / 1_000_000.0)
                }
                _ => return Err("A saved loop has an invalid or unrepresentable range".into()),
            };
            if let Some(slot) = mark.slot
                && (!(0..crate::catalog::HOT_CUE_COUNT as i64).contains(&slot)
                    || !hot_slots.insert(slot))
            {
                return Err("An invalid or duplicate hot cue slot cannot be exported".into());
            }
            validate_text(&mark.name, "Cue name")?;
            Ok(Cue {
                name: mark.name.clone(),
                kind: if mark.kind == MarkKind::Loop { 4 } else { 0 },
                start: mark.start_us as f64 / 1_000_000.0,
                end,
                num: mark.slot.map_or(-1, |slot| slot as i32),
                rgb: mark
                    .slot
                    .map(|_| mark.color.map_or((40, 226, 20), crate::CueColor::rgb)),
            })
        })
        .collect()
}

fn write_memory_cue_colors(path: &Path, preparation: &TrackPreparation) -> Result<()> {
    let memory = preparation
        .marks
        .iter()
        .rev()
        .filter(|mark| mark.slot.is_none());
    if !memory.clone().any(|mark| mark.color.is_some()) {
        return Ok(());
    }
    let mut analysis = Anlz::load(path)?;
    let cues = &mut analysis
        .get_mut_extended_memory_cues()?
        .ok_or("Missing exported memory cue list")?
        .cues;
    if cues.len() != memory.clone().count() {
        return Err("Unexpected exported memory cue count".into());
    }
    // The ANLZ generator writes memory cues in reverse mark order.
    for (cue, mark) in cues.iter_mut().zip(memory) {
        cue.color = mark.color.map_or(0, crate::CueColor::memory_index).into();
    }
    analysis.dump()?;
    Ok(())
}

#[cfg(test)]
mod tests;
