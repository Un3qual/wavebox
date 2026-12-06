mod catalog;
#[cfg(feature = "desktop")]
mod desktop;
mod export;
mod fixture;
mod harmonic;
#[cfg(any(feature = "desktop", test))]
mod link;
#[cfg(test)]
#[path = "../tests/support/audio.rs"]
mod test_audio;

pub use catalog::{AppleMusicImportReport, import_apple_music_xml};
pub use catalog::{
    ArtworkEdit, ArtworkFormat, ArtworkImage, catalog_track_artwork, edit_track_artwork,
};
pub use catalog::{
    CatalogDuplicateReview, DuplicateGroup, DuplicateMergeReport, DuplicateTrack,
    catalog_duplicate_tracks, merge_catalog_duplicates,
};
pub use catalog::{
    CatalogPlaylist, CatalogTrack, CensorEffect, CensorRegion, CueColor, GridAnchor, ImportReport,
    ImportWarning, LocalImportReport, MarkKind, PlaylistMove, PositionMark, PreparationEdit,
    TrackPreparation, add_local_audio, catalog_playlist_tracks, catalog_playlists,
    catalog_track_preparation, catalog_tracks, create_native_playlist, import_rekordbox_playlist,
    move_playlist_entry, rekordbox_playlist_paths, save_track_preparation,
};
pub use catalog::{
    CollectionImportReport, MissingMediaTrack, RekordboxMigrationAction, RekordboxMigrationItem,
    RekordboxMigrationReport, RelinkReport, catalog_missing_media, import_rekordbox_collection,
    import_rekordbox_database, relink_missing_media,
};
pub use catalog::{
    CueBank, CueBankEntry, CueBankPoint, catalog_cue_banks, create_cue_bank, save_cue_bank_slot,
};
pub use catalog::{RekordboxExportReport, export_rekordbox_collection};
pub use catalog::{backup_catalog_with_audio, copy_catalog, restore_catalog_with_audio};
#[cfg(feature = "desktop")]
pub use desktop::{run_catalog_deck, run_preview_deck};
pub use export::{
    CatalogSyncAudioChange, CatalogSyncChangeKind, CatalogSyncChanges, CatalogSyncPlan,
    CatalogSyncPlaylistChange, UsbMediaIssues, export_catalog_playlist,
    managed::recover_managed_export, preview_catalog_sync, sync_catalog_playlist,
};
pub use fixture::{
    FixtureRevision, export_fixture, export_fixture_for_hfs_plus, export_managed_fixture,
    prepare_rx3_test_catalog,
};

pub use catalog::{
    M3uExportReport, M3uImportReport, M3uIssue, M3uIssueKind, export_m3u_playlist,
    import_m3u_playlist, import_pls_playlist,
};
pub use catalog::{
    MyTag, MyTagCategory, MyTagEdit, MyTagLibrary, MyTagLibraryEdit, TrackColor, TrackMetadataEdit,
    catalog_my_tags, edit_catalog_metadata, edit_catalog_my_tags,
};
pub use harmonic::{MusicalKey, detect_audio_key};

pub use catalog::{
    PlaylistEntrySelection, append_catalog_tracks, catalog_native_folders, create_native_folder,
    create_native_playlist_in, move_playlist_entries, organize_native_playlist,
    remove_playlist_entries, save_detected_key,
};

pub use catalog::{
    DeviceCueReview, DeviceHistoryReview, DeviceImportReport, DevicePlay, DeviceReview,
    UsbPlaylistChoice, UsbPlaylistComparison, UsbPlaylistEntry, UsbPlaylistLink, UsbPlaylistReview,
    UsbPlaylists, browse_usb_playlists, import_usb_device, import_usb_playlist,
    import_usb_playlist_with_audio, inspect_usb_device, inspect_usb_device_format,
    preview_reconciled_usb_adoption, preview_usb_folder, preview_usb_playlist,
    preview_usb_reconciliation,
};

pub use export::{
    CatalogExportSelection, export_catalog_tree, preview_catalog_tree_sync,
    preview_catalog_tree_sync_with_settings,
};
pub use export::{
    UsbMySettingsProfile, UsbPlayerSetting, UsbTempoRange, export_catalog_tree_with_settings,
};

pub use catalog::{
    SmartCondition, SmartField, SmartMatchMode, SmartOperator, SmartPlaylistRules,
    create_smart_playlist, save_smart_playlist_rules,
};

pub use export::{
    BackedUpUsbAdoption, UsbAdoptionPreview, UsbLibraryFormat, UsbLibraryInventory,
    UsbPlaylistInventory, preview_usb_adoption,
};

pub use export::managed::adoption::restore_usb_backup;
pub use export::managed::cleanup::{
    UsbDuplicateCleanup, UsbDuplicateFormat, UsbDuplicatePlaylist, preview_usb_duplicate_cleanup,
};
