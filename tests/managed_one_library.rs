use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};

use diesel::{RunQueryDsl, sql_query};
use rbox::{OneLibrary, core::enums::HistoryType, db::ConnectionOptions};
use wavebox::{
    UsbLibraryFormat, add_local_audio, catalog_playlist_tracks, catalog_track_preparation,
    create_native_playlist, import_usb_device, inspect_usb_device_format, preview_catalog_sync,
    sync_catalog_playlist,
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct Fixture {
    _scratch: tempfile::TempDir,
    catalog: PathBuf,
    usb: PathBuf,
    playlist: i64,
}

impl Fixture {
    fn new() -> Result<Self> {
        let scratch = tempfile::tempdir()?;
        let catalog = scratch.path().join("catalog.sqlite");
        let usb = scratch.path().join("usb");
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
        sync_catalog_playlist(preview_catalog_sync(&catalog, playlist, &usb, false)?)?;
        Ok(Self {
            _scratch: scratch,
            catalog,
            usb,
            playlist,
        })
    }

    fn database(&self) -> PathBuf {
        self.usb.join("PIONEER/rekordbox/exportLibrary.db")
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
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for frame in 0..44_100 {
        let phase = frame as f64 * std::f64::consts::TAU * frequency / 44_100.0;
        writer.write_sample((phase.sin() * 4_000.0) as i16)?;
    }
    writer.finalize()?;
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
