mod apple_music;
mod artwork;
mod backup;
#[cfg(any(feature = "desktop", test))]
pub(crate) mod crossfader;
mod cue_bank;
mod cue_color;
mod database_snapshot;
mod device;
mod duplicates;
mod export_snapshot;
mod harmonic;
mod m3u;
#[cfg(any(feature = "desktop", test))]
pub(crate) mod matching;
mod metadata;
mod migration;
mod my_tags;
mod native;
#[cfg(any(feature = "desktop", test))]
pub(crate) mod palette;
#[cfg(any(feature = "desktop", test))]
pub(crate) mod performance_pads;
mod preparation;
#[cfg(any(feature = "desktop", test))]
pub(crate) mod rehearsal;
mod rekordbox_database;
mod rekordbox_export;
mod rekordbox_xml;
#[cfg(any(feature = "desktop", test))]
pub(crate) mod sampler;
mod smart;
mod sqlite;
#[cfg(feature = "desktop")]
pub(crate) mod structure;
mod track_color;
#[cfg(any(feature = "desktop", test))]
pub(crate) mod usb_preferences;

use std::collections::HashMap;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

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
    genre: Option<String>,
    comment: Option<String>,
    rating: Option<u8>,
    color: Option<TrackColor>,
    key: Option<crate::MusicalKey>,
    average_bpm: Option<f64>,
    location: String,
    local_path: Option<PathBuf>,
    position_marks: Vec<PositionMark>,
    grid_anchors: Vec<GridAnchor>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MarkKind {
    Cue,
    Loop,
}

impl MarkKind {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Cue => "cue",
            Self::Loop => "loop",
        }
    }
}

pub(crate) const HOT_CUE_COUNT: usize = 8;

pub use apple_music::{AppleMusicImportReport, import_apple_music_xml};
pub use artwork::{
    ArtworkEdit, ArtworkFormat, ArtworkImage, catalog_track_artwork, edit_track_artwork,
};
pub use backup::{backup_catalog_with_audio, copy_catalog, restore_catalog_with_audio};
pub use cue_bank::{
    CueBank, CueBankEntry, CueBankPoint, catalog_cue_banks, create_cue_bank, save_cue_bank_slot,
};
pub use cue_color::CueColor;
pub use my_tags::{
    MyTag, MyTagCategory, MyTagEdit, MyTagLibrary, MyTagLibraryEdit, catalog_my_tags,
    edit_catalog_my_tags,
};
pub use track_color::TrackColor;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PositionMark {
    pub name: String,
    pub kind: MarkKind,
    pub slot: Option<i64>,
    pub start_us: i64,
    pub end_us: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<CueColor>,
}

impl PositionMark {
    pub(crate) fn hot_cue(slot: usize, position_us: i64) -> Self {
        Self {
            name: String::new(),
            kind: MarkKind::Cue,
            slot: Some(slot as i64),
            start_us: position_us,
            end_us: None,
            color: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct GridAnchor {
    pub start_us: i64,
    pub bpm: f64,
    pub meter: String,
    pub beat: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CensorEffect {
    Mute,
    SlipReverse,
}

/// An effect applied over a half-open interval of track time.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CensorRegion {
    pub start_us: i64,
    pub end_us: i64,
    pub effect: CensorEffect,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackPreparation {
    pub marks: Vec<PositionMark>,
    pub grid: Vec<GridAnchor>,
    pub analysis_locked: bool,
    pub censor_regions: Vec<CensorRegion>,
}

#[derive(Debug, Serialize)]
pub struct ImportWarning {
    pub track_key: String,
    pub kind: &'static str,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct ImportReport {
    pub playlist_id: i64,
    pub path: Vec<String>,
    pub entries: usize,
    pub tracks: usize,
    pub warnings: Vec<ImportWarning>,
}

/// Import one playlist from a read-only Rekordbox XML export into a Wavebox catalog.
pub fn import_rekordbox_playlist(
    xml_path: &Path,
    catalog_path: &Path,
    playlist_path: &[String],
) -> Result<ImportReport> {
    let imported = rekordbox_xml::read_playlist(xml_path, playlist_path)?;
    let playlist_id = sqlite::write_playlist(catalog_path, &imported)?;
    Ok(ImportReport {
        playlist_id,
        path: imported.path,
        entries: imported.entry_keys.len(),
        tracks: imported.tracks.len(),
        warnings: imported.warnings,
    })
}

/// List the exact folder and playlist names in the Rekordbox export.
pub fn rekordbox_playlist_paths(xml: &Path) -> Result<Vec<Vec<String>>> {
    rekordbox_xml::playlist_paths(xml)
}

pub use duplicates::{
    CatalogDuplicateReview, DuplicateGroup, DuplicateMergeReport, DuplicateTrack,
    catalog_duplicate_tracks, merge_catalog_duplicates,
};

pub use migration::{
    CollectionImportReport, MissingMediaTrack, RekordboxMigrationAction, RekordboxMigrationItem,
    RekordboxMigrationReport, RelinkReport, catalog_missing_media, import_rekordbox_collection,
    import_rekordbox_database, relink_missing_media,
};
pub use native::{
    LocalImportReport, PlaylistEntrySelection, PlaylistMove, add_local_audio,
    append_catalog_tracks, catalog_native_folders, create_native_folder, create_native_playlist,
    create_native_playlist_in, move_playlist_entries, move_playlist_entry,
    organize_native_playlist, remove_playlist_entries,
};
#[cfg(feature = "desktop")]
pub(crate) use native::{add_local_audio_with_ids, import_audio_sources};
#[cfg(feature = "desktop")]
pub(crate) use preparation::{AnalysisLocked, ensure_analysis_unlocked as check_analysis_lock};
pub use preparation::{PreparationEdit, catalog_track_preparation, save_track_preparation};
pub use rekordbox_export::{RekordboxExportReport, export_rekordbox_collection};
pub use sqlite::{
    CatalogPlaylist, CatalogTrack, catalog_playlist_tracks, catalog_playlists, catalog_tracks,
};

pub(crate) use export_snapshot::export_snapshot;
#[cfg(feature = "desktop")]
pub(crate) use native::{has_audio_extension, reload_file_tags};
#[cfg(feature = "desktop")]
pub(crate) use native::{reorder_playlist_entries, save_setlist_playlist};

pub use harmonic::save_detected_key;
pub use m3u::{
    M3uExportReport, M3uImportReport, M3uIssue, M3uIssueKind, export_m3u_playlist,
    import_m3u_playlist, import_pls_playlist,
};
pub use metadata::{TrackMetadataEdit, edit_catalog_metadata};
#[cfg(feature = "desktop")]
pub(crate) use sqlite::{
    CatalogPage, catalog_metadata_rows, catalog_navigation, catalog_playlist_candidates,
    catalog_track_by_id,
};

pub(crate) use device::reader as usb_reader;
pub use device::{
    DeviceCueReview, DeviceHistoryReview, DeviceImportReport, DevicePlay, DeviceReview,
    UsbPlaylistChoice, UsbPlaylistComparison, UsbPlaylistEntry, UsbPlaylistLink, UsbPlaylistReview,
    UsbPlaylists, browse_usb_playlists, import_usb_device, import_usb_playlist,
    import_usb_playlist_with_audio, inspect_usb_device, inspect_usb_device_format,
    preview_reconciled_usb_adoption, preview_usb_folder, preview_usb_playlist,
    preview_usb_reconciliation,
};

#[cfg(feature = "desktop")]
pub(crate) use smart::TrackFilterValues;
pub use smart::{
    SmartCondition, SmartField, SmartMatchMode, SmartOperator, SmartPlaylistRules,
    create_smart_playlist, save_smart_playlist_rules,
};
