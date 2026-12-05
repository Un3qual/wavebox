use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use diesel::{Connection, RunQueryDsl, sql_query, sql_types::BigInt};

use super::{
    Result, invalid,
    native::{LocalTrack, create_local_playlist_from_audio},
    rekordbox_xml::local_file_path,
    sqlite::{Id, check_catalog, open_read_only, playlist_tracks_in},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum M3uIssueKind {
    Missing,
    Unsupported,
    NonLocal,
    Unreadable,
}

#[derive(Debug, Eq, PartialEq)]
pub struct M3uIssue {
    /// One-based playlist entry, excluding comments and headers.
    pub entry: usize,
    pub location: String,
    pub kind: M3uIssueKind,
}

#[derive(Debug, Eq, PartialEq)]
pub struct M3uImportReport {
    /// The created playlist, or no playlist if every entry was rejected.
    pub playlist_id: Option<i64>,
    pub entries: usize,
    pub issues: Vec<M3uIssue>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct M3uExportReport {
    pub written: bool,
    /// Total entries considered, including entries listed in `issues` if publication failed.
    pub entries: usize,
    pub issues: Vec<M3uIssue>,
}

fn playlist_extension(path: &Path) -> Result<String> {
    path.extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|value| matches!(value.as_str(), "m3u" | "m3u8"))
        .ok_or_else(|| invalid("Choose an .m3u or .m3u8 playlist file").into())
}

fn resolve_entry(value: &str, base: &Path) -> std::result::Result<PathBuf, M3uIssueKind> {
    if value.is_empty() || value.contains('\0') {
        return Err(M3uIssueKind::Unsupported);
    }
    if value.contains("://") {
        return local_file_path(value).ok_or(M3uIssueKind::NonLocal);
    }
    Ok(base.join(value))
}

fn check_file(path: &Path) -> std::result::Result<(), M3uIssueKind> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(()),
        Ok(_) => Err(M3uIssueKind::Unsupported),
        Err(error) if error.kind() == ErrorKind::NotFound => Err(M3uIssueKind::Missing),
        Err(_) => Err(M3uIssueKind::Unreadable),
    }
}

fn load_audio(path: PathBuf) -> std::result::Result<LocalTrack, M3uIssueKind> {
    check_file(&path)?;
    LocalTrack::probe(path).ok_or(M3uIssueKind::Unsupported)
}

/// Create a native playlist from an M3U file, reusing catalog tracks and retaining repeats.
/// Collect invalid entries individually and import the playable local entries in file order.
pub fn import_m3u_playlist(
    source: &Path,
    catalog: &Path,
    folder: &[String],
) -> Result<M3uImportReport> {
    let extension = playlist_extension(source)?;
    let text = read_playlist_text(source, extension == "m3u")?;
    let entries = text
        .split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .enumerate()
        .map(|(index, line)| (index + 1, line));
    import_local_entries(source, catalog, folder, entries)
}

/// Read numbered PLS file entries into a native playlist in index order.
/// Relative paths are resolved beside the source PLS file. Stream URLs are reported.
pub fn import_pls_playlist(
    source: &Path,
    catalog: &Path,
    folder: &[String],
) -> Result<M3uImportReport> {
    if !source
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pls"))
    {
        return Err(invalid("Choose a .pls playlist file").into());
    }
    let text = read_playlist_text(source, true)?;
    let mut lines = text.split(['\r', '\n']).filter(|line| {
        let line = line.trim_start();
        !line.is_empty() && !line.starts_with([';', '#'])
    });
    if !lines
        .next()
        .is_some_and(|line| line.trim().eq_ignore_ascii_case("[playlist]"))
    {
        return Err(invalid("The PLS file is missing its [playlist] header").into());
    }
    let mut files = BTreeMap::new();
    for line in lines {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !key
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file"))
        {
            continue;
        }
        let number = key[4..]
            .parse::<usize>()
            .ok()
            .filter(|number| *number != 0)
            .ok_or_else(|| invalid(format!("Invalid PLS entry number in {key}")))?;
        if files.insert(number, value).is_some() {
            return Err(invalid(format!("Duplicate PLS entry File{number}")).into());
        }
    }
    import_local_entries(source, catalog, folder, files)
}

fn read_playlist_text(source: &Path, allow_legacy: bool) -> Result<String> {
    let mut bytes = fs::read(source)?;
    if bytes.starts_with(b"\xef\xbb\xbf") {
        bytes.drain(..3);
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) if allow_legacy => Ok(encoding_rs::WINDOWS_1252
            .decode_without_bom_handling(error.as_bytes())
            .0
            .into_owned()),
        Err(_) => Err(invalid("M3U8 playlists must use UTF-8 encoding").into()),
    }
}

fn import_local_entries<'a>(
    source: &Path,
    catalog: &Path,
    folder: &[String],
    entries: impl IntoIterator<Item = (usize, &'a str)>,
) -> Result<M3uImportReport> {
    let name = source
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("The playlist filename is not valid UTF-8"))?;
    let source = std::path::absolute(source)?;
    let base = source
        .parent()
        .ok_or_else(|| invalid("The playlist file has no parent directory"))?;

    let mut cache = HashMap::new();
    let mut tracks = Vec::new();
    let mut order = Vec::new();
    let mut issues = Vec::new();
    for (entry, value) in entries {
        let result = resolve_entry(value, base).and_then(|path| {
            *cache.entry(path.clone()).or_insert_with(|| {
                let track = load_audio(path)?;
                let index = tracks.len();
                tracks.push(track);
                Ok(index)
            })
        });
        match result {
            Ok(index) => order.push(index),
            Err(kind) => issues.push(M3uIssue {
                entry,
                location: value.to_owned(),
                kind,
            }),
        }
    }

    let playlist_id = if order.is_empty() && !issues.is_empty() {
        None
    } else {
        Some(create_local_playlist_from_audio(
            catalog, name, folder, &tracks, &order,
        )?)
    };
    Ok(M3uImportReport {
        playlist_id,
        entries: order.len(),
        issues,
    })
}

fn check_export_path(value: &str) -> std::result::Result<(), M3uIssueKind> {
    let path = Path::new(value);
    if !path.is_absolute() || value.contains(['\0', '\r', '\n']) || value.trim_end() != value {
        return Err(M3uIssueKind::Unsupported);
    }
    load_audio(path.to_owned()).map(|_| ())
}

/// Write a playlist as UTF-8 M3U, with absolute local media paths in catalog order.
/// All entries must be representable before publication. Existing files are preserved.
pub fn export_m3u_playlist(
    catalog: &Path,
    playlist: i64,
    destination: &Path,
) -> Result<M3uExportReport> {
    playlist_extension(destination)?;
    let mut connection = open_read_only(catalog)?;
    let tracks = connection.transaction(|connection| {
        let version = check_catalog(connection)?;
        let exists = sql_query("SELECT EXISTS(SELECT 1 FROM playlists WHERE id = ?) AS id")
            .bind::<BigInt, _>(playlist)
            .get_result::<Id>(connection)?;
        if exists.id == 0 {
            return Err(invalid("The playlist no longer exists").into());
        }
        playlist_tracks_in(connection, playlist, version)
    })?;

    let entries = tracks.len();
    let mut issues = Vec::new();
    let mut paths = Vec::with_capacity(entries);
    let mut cache = HashMap::new();
    for (index, track) in tracks.iter().enumerate() {
        let (location, checked) = match track.local_path.as_deref() {
            Some(path) => (
                path,
                *cache.entry(path).or_insert_with(|| check_export_path(path)),
            ),
            None => (track.location.as_str(), Err(M3uIssueKind::NonLocal)),
        };
        match checked {
            Ok(()) => paths.push(location),
            Err(kind) => issues.push(M3uIssue {
                entry: index + 1,
                location: location.to_owned(),
                kind,
            }),
        }
    }
    if !issues.is_empty() {
        return Ok(M3uExportReport {
            written: false,
            entries,
            issues,
        });
    }

    let destination = std::path::absolute(destination)?;
    let folder = destination
        .parent()
        .ok_or_else(|| invalid("The destination has no parent directory"))?;
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    writeln!(staged, "#EXTM3U")?;
    for path in paths {
        writeln!(staged, "{path}")?;
    }
    staged.as_file().sync_all()?;
    staged
        .persist_noclobber(destination)
        .map_err(|error| error.error)?;
    Ok(M3uExportReport {
        written: true,
        entries,
        issues,
    })
}
