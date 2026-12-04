mod rekordbox_xml;

use std::collections::HashMap;
use std::io::{Error, ErrorKind};
use std::path::PathBuf;

use serde::Serialize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, message.into())
}

#[derive(Debug)]
struct PlaylistImport {
    source: PathBuf,
    path: Vec<String>,
    entry_keys: Vec<String>,
    tracks: HashMap<String, ImportedTrack>,
    warnings: Vec<ImportWarning>,
}

#[derive(Debug)]
struct ImportedTrack {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    location: String,
    local_path: Option<PathBuf>,
    position_marks: Vec<PositionMark>,
    grid_anchors: Vec<GridAnchor>,
}

#[derive(Debug)]
struct PositionMark {
    name: String,
    kind: &'static str,
    slot: Option<i64>,
    start_us: i64,
    end_us: Option<i64>,
}

#[derive(Debug)]
struct GridAnchor {
    start_us: i64,
    bpm: f64,
    meter: String,
    beat: i64,
}

#[derive(Debug, Serialize)]
pub struct ImportWarning {
    pub track_key: String,
    pub kind: &'static str,
    pub detail: String,
}
