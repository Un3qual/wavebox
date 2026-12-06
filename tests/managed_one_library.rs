#[path = "support/audio.rs"]
mod test_audio;

use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};

use diesel::{RunQueryDsl, sql_query};
use rbox::{DeviceLibrary, OneLibrary, core::enums::HistoryType, db::ConnectionOptions};
use wavebox::{
    UsbLibraryFormat, add_local_audio, append_catalog_tracks, browse_usb_playlists,
    catalog_playlist_tracks, catalog_track_preparation, create_native_playlist, import_usb_device,
    inspect_usb_device_format, preview_catalog_sync, preview_usb_duplicate_cleanup,
    sync_catalog_playlist,
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct Fixture {
    _scratch: tempfile::TempDir,
    _usb_directory: Option<tempfile::TempDir>,
    catalog: PathBuf,
    usb: PathBuf,
    playlist: i64,
    hfs_plus: bool,
}

#[test]
fn managed_duplicate_cleanup_preserves_survivors_and_rejects_a_stale_preview() -> Result<()> {
    let image = std::env::var_os("WAVEBOX_DUPLICATE_CLEANUP_TEST_IMAGE").map(PathBuf::from);
    let hfs_plus = std::env::var_os("WAVEBOX_DUPLICATE_CLEANUP_TEST_HFS_PLUS").is_some();
    let fixture = Fixture::with_usb_directory(image.as_deref(), hfs_plus)?;
    let legacy = fixture.library().join("rekordbox/export.pdb");
    let mut db = DeviceLibrary::from_paths(&legacy, None)?;
    let original = db.get_playlists()?.remove(0);
    let duplicate = db.create_playlist("Set", None, None)?;
    for entry in db.get_playlist_entries(original.id)? {
        db.create_playlist_content(duplicate.id, entry.content_id, None)?;
    }
    let legacy_history = db.create_history("Keep legacy history")?;
    let played = db.get_playlist_entries(original.id)?.remove(0).content_id;
    db.create_history_content(legacy_history.id, played, 1)?;
    db.create_history_content(legacy_history.id, played, 2)?;
    db.save()?;
    drop(db);
    let modern = OneLibrary::from_path(fixture.database())?;
    let original_modern = modern.get_playlists()?.remove(0);
    let duplicate_modern = modern.create_playlist("Set", None, None)?;
    for track in modern.get_playlist_contents(original_modern.id)? {
        modern.create_playlist_content(duplicate_modern.id, track.id, None)?;
    }
    let history = modern.create_history("Keep history", HistoryType::List)?;
    let track = modern.get_playlist_contents(original_modern.id)?.remove(0);
    modern.create_history_content(history.id, track.id)?;
    drop(modern);
    let outside = fixture.usb.join("Outside.txt");
    fs::write(&outside, "untouched")?;
    let native = fs::read(fixture.database())?;
    let legacy_before = fs::read(&legacy)?;
    let manifest = fs::read(fixture.manifest())?;
    let analysis = fixture.library().join("USBANLZ");
    let companion = fixture.library().join("rekordbox/exportExt.pdb");
    let unchanged = [analysis, companion, fixture.usb.join("Contents")]
        .into_iter()
        .map(|path| Ok((path.clone(), snapshot_path(&path)?)))
        .collect::<Result<Vec<_>>>()?;
    let review = preview_usb_duplicate_cleanup(&fixture.usb)?;
    assert_eq!(review.groups().len(), 1);
    assert_eq!(review.groups()[0].path, ["Set"]);
    assert_eq!(fs::read(fixture.database())?, native);
    assert_eq!(fs::read(&legacy)?, legacy_before);
    assert_eq!(fs::read(fixture.manifest())?, manifest);
    fixture.modify("UPDATE property SET deviceName = 'Another writer'")?;
    let changed = fs::read(fixture.database())?;
    assert!(review.apply().is_err());
    assert_eq!(fs::read(fixture.database())?, changed);
    assert_eq!(fs::read(&legacy)?, legacy_before);
    assert_eq!(fs::read(fixture.manifest())?, manifest);
    assert!(preview_usb_duplicate_cleanup(&fixture.usb).is_err());
    fs::write(fixture.database(), native)?;
    assert_eq!(preview_usb_duplicate_cleanup(&fixture.usb)?.apply()?, 2);
    let result = browse_usb_playlists(&fixture.usb)?;
    assert_eq!(result.playlists().len(), 2);
    assert_eq!(result.playlists()[0].id, original.id);
    assert_eq!(result.playlists()[1].id, original_modern.id);
    let mut cleaned_legacy = DeviceLibrary::from_paths(&legacy, None)?;
    let legacy_plays: Vec<_> = cleaned_legacy
        .get_history_entries(legacy_history.id)?
        .into_iter()
        .map(|entry| entry.content_id)
        .collect();
    assert_eq!(legacy_plays, [played, played]);
    let modern = OneLibrary::from_path(fixture.database())?;
    assert_eq!(modern.get_playlist_contents(original_modern.id)?.len(), 2);
    assert_eq!(modern.get_histories()?.len(), 1);
    assert_eq!(modern.get_history_contents(history.id)?.len(), 1);
    assert_eq!(fs::read_to_string(&outside)?, "untouched");
    for (path, before) in unchanged {
        assert_eq!(snapshot_path(&path)?, before);
    }
    assert!(
        preview_catalog_sync(&fixture.catalog, fixture.playlist, &fixture.usb, hfs_plus).is_err()
    );
    Ok(())
}

fn snapshot_path(path: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let mut files = Vec::new();
    let mut pending = vec![path.to_owned()];
    while let Some(entry) = pending.pop() {
        if entry.is_dir() {
            for child in fs::read_dir(entry)? {
                pending.push(child?.path());
            }
        } else {
            files.push((entry.clone(), fs::read(entry)?));
        }
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

#[test]
fn duplicate_cleanup_leaves_different_track_orders_for_reconciliation() -> Result<()> {
    let fixture = Fixture::new()?;
    let legacy = fixture.library().join("rekordbox/export.pdb");
    let mut db = DeviceLibrary::from_paths(&legacy, None)?;
    let original = db.get_playlists()?.remove(0);
    let duplicate = db.create_playlist("Set", None, None)?;
    for entry in db.get_playlist_entries(original.id)?.into_iter().rev() {
        db.create_playlist_content(duplicate.id, entry.content_id, None)?;
    }
    db.save()?;
    let original_legacy = fs::read(&legacy)?;
    let review = preview_usb_duplicate_cleanup(&fixture.usb)?;
    assert!(review.groups().is_empty());
    assert_eq!(review.unresolved(), &[vec!["Set".to_owned()]]);
    assert_eq!(review.apply()?, 0);
    assert_eq!(fs::read(legacy)?, original_legacy);
    Ok(())
}

#[test]
fn duplicate_cleanup_requires_identical_content_ids_even_for_shared_audio() -> Result<()> {
    let fixture = Fixture::new()?;
    let first = catalog_playlist_tracks(&fixture.catalog, fixture.playlist)?[0].id;
    append_catalog_tracks(&fixture.catalog, fixture.playlist, &[first])?;
    sync_catalog_playlist(preview_catalog_sync(
        &fixture.catalog,
        fixture.playlist,
        &fixture.usb,
        false,
    )?)?;
    let database = OneLibrary::from_path(fixture.database())?;
    let original = database.get_playlists()?.remove(0);
    let duplicate = database.create_playlist("Set", None, None)?;
    for entry in database
        .get_playlist_contents(original.id)?
        .into_iter()
        .rev()
    {
        database.create_playlist_content(duplicate.id, entry.id, None)?;
    }
    drop(database);

    let error = preview_usb_duplicate_cleanup(&fixture.usb)
        .err()
        .ok_or("expected duplicate cleanup to reject a different content ID order")?;
    assert!(
        error
            .to_string()
            .contains("copies have different playlist data")
    );
    Ok(())
}

impl Fixture {
    fn new() -> Result<Self> {
        Self::with_usb_directory(None, false)
    }

    fn with_usb_directory(parent: Option<&Path>, hfs_plus: bool) -> Result<Self> {
        let scratch = tempfile::tempdir()?;
        let catalog = scratch.path().join("catalog.sqlite");
        let usb_directory = parent.map(tempfile::tempdir_in).transpose()?;
        let usb = usb_directory
            .as_ref()
            .unwrap_or(&scratch)
            .path()
            .join("usb");
        fs::create_dir(&usb)?;
        let playlist = create_native_playlist(&catalog, "Set")?;
        let files = [
            scratch.path().join("First.wav"),
            scratch.path().join("Second.wav"),
        ];
        for (path, frequency) in files.iter().zip([220.0, 440.0]) {
            write_audio(path, frequency)?;
        }
        add_local_audio(&catalog, playlist, &files)?;
        sync_catalog_playlist(preview_catalog_sync(&catalog, playlist, &usb, hfs_plus)?)?;
        Ok(Self {
            _scratch: scratch,
            _usb_directory: usb_directory,
            catalog,
            usb,
            playlist,
            hfs_plus,
        })
    }

    fn library(&self) -> PathBuf {
        self.usb
            .join(if self.hfs_plus { ".PIONEER" } else { "PIONEER" })
    }

    fn database(&self) -> PathBuf {
        self.library().join("rekordbox/exportLibrary.db")
    }

    fn manifest(&self) -> PathBuf {
        self.usb.join(".wavebox/current.json")
    }

    fn modify(&self, statement: &str) -> Result<()> {
        let mut conn =
            rbox::onelib::establish_connection(self.database(), &ConnectionOptions::default())?;
        sql_query(statement).execute(&mut conn)?;
        Ok(())
    }

    fn require_rejected_preview(&self) -> Result<String> {
        let manifest = fs::read(self.manifest())?;
        let database = fs::read(self.database())?;
        let error = preview_catalog_sync(&self.catalog, self.playlist, &self.usb, false)
            .err()
            .ok_or("expected preview to refuse these edits")?;
        assert_eq!(fs::read(self.manifest())?, manifest);
        assert_eq!(fs::read(self.database())?, database);
        assert!(!self.usb.join(".wavebox/transaction").exists());
        Ok(error.to_string())
    }
}

fn write_audio(path: &Path, frequency: f64) -> Result<()> {
    let samples = (0..44_100).map(|frame| {
        let phase = frame as f64 * std::f64::consts::TAU * frequency / 44_100.0;
        (phase.sin() * 4_000.0) as i16
    });
    test_audio::write_wav(path, 1, 44_100, samples)?;
    Ok(())
}

#[test]
fn managed_one_library_requires_readback_then_rebuilds_both_formats() -> Result<()> {
    let fixture = Fixture::new()?;
    let database = OneLibrary::from_path(fixture.database())?;
    let tracks = database.get_tracks()?;
    let reversed = tracks.iter().rev().collect::<Vec<_>>();
    let played = database.create_history("Booth", HistoryType::List)?;
    for track in &reversed {
        database.create_history_content(
            played.id,
            track.id.as_deref().ok_or("device id missing")?.parse()?,
        )?;
    }
    drop(database);
    fixture.modify("INSERT INTO cue (content_id, kind, inUsec, outUsec) SELECT content_id, 1, 400000, 700000 FROM content WHERE title = 'First'")?;
    let error = fixture.require_rejected_preview()?;
    assert!(error.contains("Inspect USB"), "{error}");

    let review =
        inspect_usb_device_format(&fixture.usb, &fixture.catalog, UsbLibraryFormat::OneLibrary)?;
    assert_eq!(review.histories.len(), 1);
    assert_eq!(review.cues.len(), 1);
    let imported = import_usb_device(&review, false)?;
    assert_eq!((imported.plays, imported.added_marks), (2, 1));
    let saved = catalog_playlist_tracks(&fixture.catalog, imported.playlist_ids[0])?;
    assert_eq!(
        saved
            .iter()
            .map(|track| track.title.as_ref())
            .collect::<Vec<_>>(),
        reversed
            .iter()
            .map(|track| track.title.as_ref())
            .collect::<Vec<_>>()
    );
    let catalog_track = catalog_playlist_tracks(&fixture.catalog, fixture.playlist)?.remove(0);
    let preparation = catalog_track_preparation(&fixture.catalog, catalog_track.id)?;
    assert!(preparation.marks.iter().any(|mark| mark.slot == Some(0)
        && mark.start_us == 400_000
        && mark.end_us == Some(700_000)));
    let plan = preview_catalog_sync(&fixture.catalog, fixture.playlist, &fixture.usb, false)?;
    assert!(plan.has_player_edits());
    let manifest = fs::read(fixture.manifest())?;
    let approved = fs::read(fixture.database())?;
    fixture.modify("UPDATE property SET deviceName = 'Changed after preview'")?;
    let changed = fs::read(fixture.database())?;
    assert!(sync_catalog_playlist(plan).is_err());
    assert_eq!(fs::read(fixture.manifest())?, manifest);
    assert_eq!(fs::read(fixture.database())?, changed);
    fs::write(fixture.database(), approved)?;
    let plan = preview_catalog_sync(&fixture.catalog, fixture.playlist, &fixture.usb, false)?;
    sync_catalog_playlist(plan)?;
    assert!(fixture.usb.join("PIONEER/rekordbox/export.pdb").exists());
    assert!(fixture.database().exists());
    let next = preview_catalog_sync(&fixture.catalog, fixture.playlist, &fixture.usb, false)?;
    assert!(!next.has_player_edits());
    Ok(())
}

#[test]
fn managed_one_library_rejects_unrelated_tables_and_invalid_player_rows() -> Result<()> {
    let fixture = Fixture::new()?;
    let pristine = fs::read(fixture.database())?;
    for statement in [
        "UPDATE content SET path = '/Contents/other.wav' WHERE content_id = (SELECT MIN(content_id) FROM content)",
        "UPDATE playlist_content SET sequenceNo = sequenceNo + 10 WHERE content_id = (SELECT MIN(content_id) FROM content)",
        "UPDATE playlist SET name = 'Edited name'",
        "UPDATE property SET deviceName = 'A different device'",
        "UPDATE property SET rowid = rowid + 1",
        "CREATE TABLE unrelated (name TEXT)",
        "INSERT INTO cue (content_id, kind, inUsec) SELECT content_id, 40, 400000 FROM content LIMIT 1",
        "INSERT INTO cue (content_id, kind, inUsec) VALUES (999999, 1, 400000)",
        "INSERT INTO cue (content_id, kind, inUsec, cueComment) SELECT content_id, 1, 400000, 'Name cannot round-trip' FROM content LIMIT 1",
    ] {
        fs::write(fixture.database(), &pristine)?;
        fixture.modify(statement)?;
        let error = fixture.require_rejected_preview()?;
        assert!(
            error.contains("OneLibrary") && !error.contains("Inspect USB"),
            "{statement}: {error}"
        );
    }
    Ok(())
}

#[test]
fn older_manifest_requires_a_clean_sync_to_record_a_one_library_baseline() -> Result<()> {
    let fixture = Fixture::new()?;
    let pristine = fs::read(fixture.database())?;
    let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(fixture.manifest())?)?;
    manifest
        .as_object_mut()
        .ok_or("invalid manifest")?
        .remove("one_library_v1")
        .ok_or("test needs a new-style manifest")?;
    fs::write(fixture.manifest(), serde_json::to_vec(&manifest)?)?;
    fixture.modify("INSERT INTO cue (content_id, kind, inUsec) SELECT content_id, 1, 400000 FROM content LIMIT 1")?;
    let error = fixture.require_rejected_preview()?;
    assert!(
        error.contains("without a recorded playback baseline"),
        "{error}"
    );
    fs::write(fixture.database(), pristine)?;
    sync_catalog_playlist(preview_catalog_sync(
        &fixture.catalog,
        fixture.playlist,
        &fixture.usb,
        false,
    )?)?;
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(fixture.manifest())?)?;
    assert!(manifest.get("one_library_v1").is_some());
    Ok(())
}
