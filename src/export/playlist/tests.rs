use super::*;
use crate::{PreparationEdit, catalog_playlist_tracks, catalog_track_preparation};
use rbox::{DeviceLibrary, OneLibrary, anlz::Anlz};

#[test]
fn sync_check_lists_all_unavailable_or_unsupported_tracks_before_writing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let files = [
        dir.path().join("missing.wav"),
        dir.path().join("unsupported.ogg"),
        dir.path().join("damaged.wav"),
    ];
    fs::write(&files[1], b"unsupported")?;
    fs::write(&files[2], b"damaged waveform")?;
    let uri = |index| url::Url::from_file_path(&files[index]).map_err(|_| "Invalid fixture path");
    let xml = dir.path().join("collection.xml");
    fs::write(
        &xml,
        format!(
            r#"<DJ_PLAYLISTS><COLLECTION>
           <TRACK TrackID="1" Name="Missing audio" Location="{}"/>
           <TRACK TrackID="2" Name="Unsupported extension" Location="{}"/>
           <TRACK TrackID="3" Name="Damaged media" Location="{}"/>
           </COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT">
           <NODE Type="1" Name="Check" KeyType="0" Entries="3">
           <TRACK Key="1"/><TRACK Key="2"/><TRACK Key="3"/>
           </NODE></NODE></PLAYLISTS></DJ_PLAYLISTS>"#,
            uri(0)?,
            uri(1)?,
            uri(2)?
        ),
    )?;
    let catalog = dir.path().join("catalog.sqlite");
    let playlist = crate::import_rekordbox_playlist(&xml, &catalog, &["Check".into()])?.playlist_id;
    let usb = tempfile::tempdir()?;
    let error = preview_catalog_tree_sync(
        &catalog,
        &[CatalogExportSelection::Playlist(playlist)],
        usb.path(),
        false,
    )
    .err()
    .ok_or("Expected incompatible tracks to block sync")?
    .to_string();
    for title in ["Missing audio", "Unsupported extension", "Damaged media"] {
        assert!(error.contains(title), "{error}");
    }
    assert!(!usb.path().join(".wavebox").exists());
    assert!(!usb.path().join("PIONEER").exists());
    assert!(!usb.path().join("Contents").exists());
    Ok(())
}

#[test]
fn exported_catalog_uses_saved_preparation_and_preserves_repeated_entries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let audio = dir.path().join("Élan.wav");
    let fixture_dir = crate::export_fixture(dir.path()).map_err(|error| error.to_string())?;
    fs::copy(fixture_dir.join("Contents/02 Élan.wav"), &audio)?;
    let location = url::Url::from_file_path(&audio).map_err(|()| "Invalid audio location")?;
    let xml = dir.path().join("import.xml");
    fs::write(
        &xml,
        format!(
            r#"<DJ_PLAYLISTS Version="1.0.0"><COLLECTION Entries="1">
                <TRACK TrackID="1" Name="Élan" Artist="Fixture Artist" Album="Fixture Album" Location="{location}">
                    <TEMPO Inizio="0.125" Bpm="120.5" Metro="4/4" Battito="1"/>
                    <TEMPO Inizio="2.120" Bpm="124" Metro="4/4" Battito="3"/>
                    <POSITION_MARK Name="Start here" Type="0" Start="1.125" Num="2"/>
                    <POSITION_MARK Name="Break loop" Type="4" Start="2.125" End="3.250" Num="-1"/>
                </TRACK>
            </COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT" Count="1">
                <NODE Type="1" Name="Practice" KeyType="0" Entries="2">
                    <TRACK Key="1"/><TRACK Key="1"/>
                </NODE>
            </NODE></PLAYLISTS></DJ_PLAYLISTS>"#,
        ),
    )?;
    let catalog = dir.path().join("catalog.sqlite");
    let id = crate::import_rekordbox_playlist(&xml, &catalog, &["Practice".into()])?.playlist_id;
    let track_id = catalog_playlist_tracks(&catalog, id)?[0].id;
    let before = catalog_track_preparation(&catalog, track_id)?.marks;
    let mut after = before.clone();
    after[0].start_us = 1_500_000;
    crate::save_track_preparation(
        &catalog,
        track_id,
        PreparationEdit::Marks {
            before: &before,
            after: &after,
        },
    )?;

    let parent = dir.path().join("packages");
    fs::create_dir(&parent)?;
    let output = export_catalog_playlist(&catalog, id, &parent, true)?;
    let databases = output.join(".PIONEER/rekordbox");
    let mut legacy = DeviceLibrary::new(&databases)?;
    let modern = OneLibrary::from_path(databases.join("exportLibrary.db"))?;
    let legacy_playlist = &legacy.get_playlists()?[0];
    let modern_playlist = &modern.get_playlists()?[0];
    assert_eq!(legacy_playlist.name, "Practice");
    assert_eq!(modern_playlist.name, "Practice");
    let legacy_tracks = legacy.get_playlist_contents(legacy_playlist.id)?;
    let modern_tracks = modern.get_playlist_contents(modern_playlist.id)?;
    assert_eq!(legacy_tracks.len(), 2);
    assert_eq!(modern_tracks.len(), 2);
    assert_eq!(legacy_tracks[0].path, legacy_tracks[1].path);
    assert_eq!(modern_tracks[0].path, legacy_tracks[0].path);
    assert_eq!(modern_tracks[1].path, modern_tracks[0].path);
    assert_eq!(legacy.get_artists()?[0].name, "Fixture Artist");
    assert_eq!(legacy.get_albums()?[0].name, "Fixture Album");
    assert_eq!(modern.get_artists()?[0].name, "Fixture Artist");
    assert_eq!(modern.get_albums()?[0].name, "Fixture Album");
    let copied = output.join(legacy_tracks[0].path.trim_start_matches('/'));
    assert_eq!(fs::read(copied)?, fs::read(&audio)?);
    let dat_path = output.join(legacy_tracks[0].analysis_path.trim_start_matches('/'));
    let mut dat = Anlz::load(&dat_path)?;
    let mut ext = Anlz::load(dat_path.with_extension("EXT"))?;
    let mut three_band = Anlz::load(dat_path.with_extension("2EX"))?;
    let grid = &dat.get_beat_grid()?.unwrap().beats;
    assert_eq!(grid[0].tempo, 12_050);
    assert!(
        grid.iter()
            .any(|beat| beat.time == 2_120 && beat.beat_number == 3 && beat.tempo == 12_400)
    );
    let cue = &dat.get_hot_cues()?.unwrap().cues[0];
    assert_eq!((cue.hot_cue, cue.time), (3, 1_500));
    let saved_loop = &dat.get_memory_cues()?.unwrap().cues[0];
    assert_eq!((saved_loop.time, saved_loop.loop_time), (2_125, 3_250));
    let cue = &ext.get_extended_hot_cues()?.unwrap().cues[0];
    assert_eq!(cue.comment.to_string(), "Start here");
    assert!(dat.get_waveform_preview()?.is_some());
    assert!(ext.get_waveform_detail()?.is_some());
    assert!(three_band.get_waveform_3band_detail()?.is_some());

    fs::remove_file(audio)?;
    let error = export_catalog_playlist(&catalog, id, &parent, true).unwrap_err();
    assert!(error.to_string().contains("Élan"));
    assert_eq!(fs::read_dir(parent)?.count(), 1);
    Ok(())
}

fn sync_wave(path: &Path, sample: i16) -> Result<()> {
    let mut wave = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for index in 0..22_050 {
        wave.write_sample(if index % 100 < 50 { sample } else { -sample })?;
    }
    wave.finalize()?;
    Ok(())
}

#[test]
fn managed_catalog_sync_keeps_unchanged_file_and_updates_both_libraries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let volume = dir.path().join("volume");
    fs::create_dir(&volume)?;
    let unrelated = volume.join("outside.txt");
    fs::write(&unrelated, "keep")?;
    let catalog = dir.path().join("catalog.sqlite");
    let [keep, change, remove, add] =
        ["keep.wav", "change.wav", "remove.wav", "add.wav"].map(|name| dir.path().join(name));
    for (index, path) in [&keep, &change, &remove, &add].into_iter().enumerate() {
        sync_wave(path, 1_000 + index as i16)?;
    }
    let first = crate::create_native_playlist(&catalog, "Original")?;
    crate::add_local_audio(&catalog, first, &[keep.clone(), change.clone(), remove])?;
    let layout = true;
    let preview = preview_catalog_sync(&catalog, first, &volume, layout)?;
    assert_eq!(preview.playlist_name(), "Original");
    assert_eq!(preview.destination(), volume.canonicalize()?);
    assert_eq!(preview.changes().added, 3);
    assert_eq!(preview.audio_changes().len(), 3);
    assert_eq!(fs::read_dir(&volume)?.count(), 1);
    sync_catalog_playlist(preview)?;

    let databases = volume.join(".PIONEER/rekordbox");
    let first_legacy = open_legacy_tracks(&databases)?;
    let path_for = |index: usize| volume.join(first_legacy[index].trim_start_matches('/'));
    let keep_handle = same_file::Handle::from_path(path_for(0))?;
    let stale = preview_catalog_sync(&catalog, first, &volume, layout)?;
    assert_eq!(stale.changes().unchanged, 3);
    assert!(stale.playlist_changes().is_empty());
    assert_eq!(stale.changes().bytes_to_copy, 0);
    sync_wave(&change, 3_001)?;
    let second = crate::create_native_playlist(&catalog, "Edited")?;
    crate::add_local_audio(&catalog, second, &[change.clone(), keep, add])?;
    let update = preview_catalog_sync(&catalog, second, &volume, layout)?;
    use super::sync::CatalogSyncChangeKind::{Add, Remove, Update};
    assert_eq!(update.audio_changes().len(), 3);
    for (kind, title) in [(Add, "add"), (Update, "change"), (Remove, "remove")] {
        assert!(
            update
                .audio_changes()
                .iter()
                .any(|change| { change.kind == kind && change.title.as_deref() == Some(title) })
        );
    }
    assert_eq!(update.playlist_changes().len(), 2);
    for (kind, name) in [(Add, "Edited"), (Remove, "Original")] {
        assert!(
            update
                .playlist_changes()
                .iter()
                .any(|change| { change.kind == kind && change.playlist.path == [name] })
        );
    }
    assert_eq!(
        *update.changes(),
        CatalogSyncChanges {
            added: 1,
            changed: 1,
            removed: 1,
            unchanged: 1,
            bytes_to_copy: 2 * fs::metadata(&change)?.len()
        }
    );
    sync_catalog_playlist(update)?;

    let legacy = open_legacy_tracks(&databases)?;
    let modern = OneLibrary::from_path(databases.join("exportLibrary.db"))?;
    let playlists = modern.get_playlists()?;
    assert_eq!(playlists[0].name, "Edited");
    let rows = modern.get_playlist_contents(playlists[0].id)?;
    assert_eq!(
        rows.iter()
            .map(|row| row.title.as_deref())
            .collect::<Vec<_>>(),
        [Some("change"), Some("keep"), Some("add")]
    );
    assert_eq!(
        rows.iter().map(|row| row.path.as_str()).collect::<Vec<_>>(),
        legacy
    );
    assert!(keep_handle == same_file::Handle::from_path(path_for(0))?);
    assert_eq!(fs::read(path_for(1))?, fs::read(&change)?);
    assert!(!path_for(2).exists());
    assert_eq!(fs::read_to_string(&unrelated)?, "keep");
    assert!(
        sync_catalog_playlist(stale)
            .unwrap_err()
            .to_string()
            .contains("since preview")
    );
    Ok(())
}

#[test]
fn managed_sync_preview_detects_playlist_reorder_without_copying_audio() -> Result<()> {
    use super::sync::CatalogSyncChangeKind::Update;
    let dir = tempfile::tempdir()?;
    let volume = dir.path().join("drive");
    fs::create_dir(&volume)?;
    let catalog = dir.path().join("catalog.sqlite");
    let files = ["a.wav", "b.wav"].map(|name| dir.path().join(name));
    for path in &files {
        sync_wave(path, 1_000)?;
    }
    let playlist = crate::create_native_playlist(&catalog, "Set")?;
    crate::add_local_audio(&catalog, playlist, &files)?;
    sync_catalog_playlist(preview_catalog_sync(&catalog, playlist, &volume, false)?)?;
    crate::move_playlist_entry(&catalog, playlist, 0, crate::PlaylistMove::Down)?;
    let changes = preview_catalog_sync(&catalog, playlist, &volume, false)?;
    assert!(changes.audio_changes().is_empty());
    assert_eq!(changes.playlist_changes().len(), 1);
    assert_eq!(changes.playlist_changes()[0].kind, Update);
    assert_eq!(changes.playlist_changes()[0].playlist.path, ["Set"]);
    Ok(())
}

#[test]
fn managed_sync_rejects_changed_sources_and_refuses_unowned_libraries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let volume = dir.path().join("volume");
    let unmanaged = volume.join("PIONEER");
    fs::create_dir_all(&unmanaged)?;
    fs::write(unmanaged.join("outside.txt"), "keep")?;
    let catalog = dir.path().join("catalog.sqlite");
    let media = dir.path().join("track.wav");
    sync_wave(&media, 800)?;
    let id = crate::create_native_playlist(&catalog, "Practice")?;
    crate::add_local_audio(&catalog, id, std::slice::from_ref(&media))?;
    assert!(preview_catalog_sync(&catalog, id, &volume, false).is_err());
    assert!(!volume.join(".wavebox").exists());
    assert_eq!(fs::read_to_string(unmanaged.join("outside.txt"))?, "keep");

    let fresh = dir.path().join("fresh");
    fs::create_dir(&fresh)?;
    let plan = preview_catalog_sync(&catalog, id, &fresh, false)?;
    sync_wave(&media, 1600)?;
    let error = sync_catalog_playlist(plan).unwrap_err();
    assert!(
        error.to_string().contains("differs from the sync preview"),
        "{error}"
    );
    assert!(!fresh.join("PIONEER").exists());
    assert!(!fresh.join("Contents").exists());
    let replacement = preview_catalog_sync(&catalog, id, &fresh, false)?;
    sync_catalog_playlist(replacement)?;
    assert!(fresh.join("PIONEER/rekordbox/export.pdb").is_file());
    Ok(())
}

fn open_legacy_tracks(databases: &Path) -> Result<Vec<String>> {
    let mut library = DeviceLibrary::new(databases)?;
    let playlists = library.get_playlists()?;
    Ok(library
        .get_playlist_contents(playlists[0].id)?
        .into_iter()
        .map(|track| track.path)
        .collect())
}

#[test]
fn managed_tree_sync_round_trips_nested_playlists_with_shared_audio() -> Result<()> {
    use crate::export::{CatalogExportSelection, preview_catalog_tree_sync};

    let scratch = tempfile::tempdir()?;
    let volume = scratch.path().join("volume");
    fs::create_dir(&volume)?;
    let shared = scratch.path().join("shared.wav");
    let other = scratch.path().join("other.wav");
    sync_wave(&shared, 900)?;
    sync_wave(&other, 1200)?;
    let url = |file: &Path| url::Url::from_file_path(file).unwrap();
    let xml = scratch.path().join("sets.xml");
    fs::write(
        &xml,
        format!(
            r#"<DJ_PLAYLISTS Version="1.0.0"><COLLECTION Entries="2">
        <TRACK TrackID="1" Name="Shared" Location="{}" />
        <TRACK TrackID="2" Name="Other" Location="{}" />
        </COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT" Count="2">
          <NODE Type="0" Name="Weekend" Count="2">
            <NODE Type="1" Name="Warmup" KeyType="0" Entries="3">
              <TRACK Key="1"/><TRACK Key="2"/><TRACK Key="1"/>
            </NODE>
            <NODE Type="1" Name="Empty" KeyType="0" Entries="0" />
          </NODE>
          <NODE Type="1" Name="Afterparty" KeyType="0" Entries="1"><TRACK Key="1"/></NODE>
        </NODE></PLAYLISTS></DJ_PLAYLISTS>"#,
            url(&shared),
            url(&other)
        ),
    )?;
    let catalog = scratch.path().join("catalog.sqlite");
    crate::import_rekordbox_collection(&xml, &catalog)?;
    let playlists = crate::catalog_playlists(&catalog)?;
    let afterparty = playlists
        .iter()
        .find(|item| item.path == ["Afterparty"])
        .unwrap();
    let warmup = playlists
        .iter()
        .find(|item| item.path == ["Weekend", "Warmup"])
        .unwrap();
    let chosen = [
        CatalogExportSelection::Playlist(afterparty.id),
        CatalogExportSelection::Folder {
            source: afterparty.source.clone(),
            path: vec!["Weekend".into()],
        },
        CatalogExportSelection::Playlist(warmup.id),
    ];
    let preview = preview_catalog_tree_sync(&catalog, &chosen, &volume, true)?;
    assert_eq!(preview.playlist_count(), 3);
    assert_eq!(preview.changes().added, 2);
    sync_catalog_playlist(preview)?;
    let database_dir = volume.join(".PIONEER/rekordbox");
    let mut legacy = DeviceLibrary::new(&database_dir)?;
    let modern = OneLibrary::from_path(database_dir.join("exportLibrary.db"))?;
    let legacy_roots = legacy.get_playlist_children(0)?;
    let modern_roots = modern.get_playlist_children(0)?;
    assert_eq!(
        legacy_roots
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["Weekend", "Afterparty"]
    );
    assert_eq!(
        modern_roots
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["Weekend", "Afterparty"]
    );
    let legacy_nested = legacy.get_playlist_children(legacy_roots[0].id)?;
    let modern_nested = modern.get_playlist_children(modern_roots[0].id)?;
    assert_eq!(
        legacy_nested
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["Warmup", "Empty"]
    );
    assert_eq!(
        modern_nested
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["Warmup", "Empty"]
    );
    assert!(
        legacy
            .get_playlist_contents(legacy_nested[1].id)?
            .is_empty()
    );
    assert!(
        modern
            .get_playlist_contents(modern_nested[1].id)?
            .is_empty()
    );
    let legacy_warmup = legacy.get_playlist_contents(legacy_nested[0].id)?;
    let modern_warmup = modern.get_playlist_contents(modern_nested[0].id)?;
    let modern_afterparty = modern.get_playlist_contents(modern_roots[1].id)?;
    assert_eq!(
        legacy_warmup
            .iter()
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>(),
        ["Shared", "Other", "Shared"]
    );
    assert_eq!(
        modern_warmup
            .iter()
            .map(|t| t.title.as_deref())
            .collect::<Vec<_>>(),
        [Some("Shared"), Some("Other"), Some("Shared")]
    );
    assert_eq!(modern_warmup[0].id, modern_afterparty[0].id);
    assert_ne!(modern_warmup[0].id, modern_warmup[2].id);
    assert_eq!(modern_warmup[0].path, modern_warmup[2].path);
    assert_eq!(
        modern_warmup[0].analysis_data_file_path,
        modern_warmup[2].analysis_data_file_path
    );
    let next = preview_catalog_tree_sync(&catalog, &chosen, &volume, true)?;
    assert_eq!(next.changes().unchanged, 2);
    assert_eq!(next.changes().bytes_to_copy, 0);
    let retained_path = volume.join(modern_afterparty[0].path.trim_start_matches('/'));
    let retained = same_file::Handle::from_path(&retained_path)?;
    let reduced = preview_catalog_tree_sync(&catalog, &chosen[..1], &volume, true)?;
    assert_eq!(reduced.changes().removed, 1);
    assert_eq!(reduced.changes().unchanged, 1);
    sync_catalog_playlist(reduced)?;
    assert_eq!(same_file::Handle::from_path(retained_path)?, retained);
    let mut legacy = DeviceLibrary::new(&database_dir)?;
    let modern = OneLibrary::from_path(database_dir.join("exportLibrary.db"))?;
    assert_eq!(legacy.get_playlist_children(0)?[0].name, "Afterparty");
    assert_eq!(modern.get_playlist_children(0)?[0].name, "Afterparty");
    Ok(())
}

#[test]
fn tree_sync_rejects_colliding_folder_paths_from_different_collections() -> Result<()> {
    use crate::export::{CatalogExportSelection, preview_catalog_tree_sync};

    let scratch = tempfile::tempdir()?;
    let root = scratch.path();
    let catalog = root.join("catalog.sqlite");
    let volume = root.join("usb");
    fs::create_dir(&volume)?;
    let media = root.join("track.wav");
    sync_wave(&media, 800)?;
    let location = url::Url::from_file_path(&media).unwrap();
    let mut chosen = Vec::new();
    for (file, name, folder) in [
        ("first.xml", "Early", "Weekend"),
        ("second.xml", "Late", "weekend"),
    ] {
        let xml = root.join(file);
        fs::write(
            &xml,
            format!(
                r#"<DJ_PLAYLISTS Version="1.0.0"><COLLECTION Entries="1">
            <TRACK TrackID="1" Name="Track" Location="{location}" />
            </COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT" Count="1">
            <NODE Type="0" Name="{folder}" Count="1">
            <NODE Type="1" Name="{name}" KeyType="0" Entries="1"><TRACK Key="1"/></NODE>
            </NODE></NODE></PLAYLISTS></DJ_PLAYLISTS>"#
            ),
        )?;
        let row = crate::import_rekordbox_playlist(&xml, &catalog, &[folder.into(), name.into()])?;
        chosen.push(CatalogExportSelection::Playlist(row.playlist_id));
    }
    assert!(
        preview_catalog_tree_sync(&catalog, &chosen, &volume, false)
            .err()
            .unwrap()
            .to_string()
            .contains("Conflicting USB folder name")
    );
    assert_eq!(fs::read_dir(volume)?.count(), 0);
    Ok(())
}

#[test]
fn managed_resync_imports_player_history_and_cues_before_rebuilding() -> Result<()> {
    use crate::{
        add_local_audio, create_native_folder, create_native_playlist_in, import_usb_device,
        inspect_usb_device,
    };

    let scratch = tempfile::tempdir()?;
    let fixture = crate::export_fixture(scratch.path()).map_err(|error| error.to_string())?;
    let catalog = scratch.path().join("catalog.sqlite");
    let usb = scratch.path().join("usb");
    fs::create_dir(&usb)?;
    let folder = create_native_folder(&catalog, "Weekend", &[])?;
    let intro = create_native_playlist_in(&catalog, "Intro", &folder)?;
    let finale = create_native_playlist_in(&catalog, "Finale", &folder)?;
    add_local_audio(&catalog, intro, &[fixture.join("Contents/01 Intro.wav")])?;
    add_local_audio(&catalog, finale, &[fixture.join("Contents/03 Finale.wav")])?;
    let intro_id = catalog_playlist_tracks(&catalog, intro)?[0].id;
    let catalog_hot_cue = [crate::PositionMark::hot_cue(0, 1_250_000)];
    crate::save_track_preparation(
        &catalog,
        intro_id,
        PreparationEdit::Marks {
            before: &[],
            after: &catalog_hot_cue,
        },
    )?;
    let chosen = [CatalogExportSelection::Folder {
        source: crate::catalog_playlists(&catalog)?[0].source.clone(),
        path: folder,
    }];
    let preview = || preview_catalog_tree_sync(&catalog, &chosen, &usb, true);
    sync_catalog_playlist(preview()?)?;

    let library = usb.join(".PIONEER");
    let database = library.join("rekordbox/export.pdb");
    let mut player = DeviceLibrary::from_paths(&database, None)?;
    let track = player
        .get_tracks()?
        .into_iter()
        .find(|track| track.title.as_deref() == Some("01 Intro"))
        .ok_or("missing exported Intro")?;
    let track_id = track.id.as_deref().ok_or("missing track ID")?.parse()?;
    let history = player.create_history("Booth Test")?;
    player.create_history_content(history.id, track_id, 1)?;
    player.create_history_content(history.id, track_id, 2)?;
    player.save()?;

    let mut source = DeviceLibrary::new(fixture.join("PIONEER/rekordbox"))?;
    let source_track = source
        .get_tracks()?
        .into_iter()
        .find(|track| track.title.as_deref() == Some("Intro"))
        .ok_or("missing reference Intro")?;
    let analysis = |root: &Path, track: &rbox::Track| -> Result<PathBuf> {
        Ok(root.join(
            track
                .analysis_data_path
                .as_deref()
                .ok_or("missing analysis path")?
                .strip_prefix("/")?,
        ))
    };
    let original = analysis(&usb, &track)?;
    let mut recorded = Anlz::load(&original)?;
    let mut cues = Anlz::load(analysis(&fixture, &source_track)?)?;
    recorded.set_hot_cues(cues.get_hot_cues()?.cloned().ok_or("missing hot cues")?)?;
    recorded.set_memory_cues(cues.get_memory_cues()?.cloned().ok_or("missing cues")?)?;
    recorded.dump()?;
    let extended = library.join("rekordbox/exportExt.pdb");
    let mut bytes = fs::read(&extended)?;
    bytes[0x10] = 5;
    bytes[0x14] += 1;
    fs::write(&extended, bytes)?;
    let log = library.join("log/00112233445566778899aabbccddeeff-alog_1.json");
    fs::create_dir(log.parent().ok_or("missing log directory")?)?;
    fs::write(&log, "{}")?;
    let filter = library.join("rekordbox/RBFLTR.DAT");
    fs::write(&filter, "player filter")?;
    fs::write(library.join("USBANLZ/.DS_Store"), "Finder metadata")?;
    fs::write(usb.join("other.txt"), "keep")?;
    assert!(
        preview()
            .err()
            .ok_or("expected an import requirement")?
            .to_string()
            .contains("Inspect USB")
    );

    let review = inspect_usb_device(&usb, &catalog)?;
    assert_eq!(review.histories[0].plays.len(), 2);
    assert_eq!(review.cues[0].additions.len(), 2);
    let added = import_usb_device(&review, false)?;
    assert_eq!(added.added_marks, 2);
    assert_eq!(added.skipped_conflicts, 1);
    assert!(
        preview()
            .err()
            .ok_or("expected a cue conflict")?
            .to_string()
            .contains("1 slot conflicts")
    );
    let report = import_usb_device(&inspect_usb_device(&usb, &catalog)?, true)?;
    assert_eq!(report.replaced_marks, 1);
    let saved = catalog_track_preparation(&catalog, intro_id)?.marks;
    assert!(saved.iter().any(|mark| mark.kind == MarkKind::Cue));
    assert!(saved.iter().any(|mark| mark.kind == MarkKind::Loop));
    assert!(
        saved
            .iter()
            .any(|mark| mark.slot == Some(0) && mark.start_us == 1_000_000)
    );

    let stale = preview()?;
    fs::write(&log, "{ changed after preview }")?;
    assert!(sync_catalog_playlist(stale).is_err());
    assert_eq!(
        inspect_usb_device(&usb, &catalog)?.histories[0].plays.len(),
        2
    );

    let unknown = library.join("unrelated.txt");
    fs::write(&unknown, "untouched")?;
    assert!(preview().is_err());
    assert_eq!(fs::read_to_string(&unknown)?, "untouched");
    fs::remove_file(unknown)?;

    let one_library = library.join("rekordbox/exportLibrary.db");
    let previous_modern = fs::read(&one_library)?;
    fs::write(&one_library, "unexpected OneLibrary change")?;
    assert!(preview().is_err());
    assert_eq!(
        fs::read_to_string(&one_library)?,
        "unexpected OneLibrary change"
    );
    fs::write(&one_library, previous_modern)?;

    let next = preview()?;
    assert!(next.has_player_edits());
    assert_eq!(next.playlist_count(), 2);
    assert_eq!(next.changes().unchanged, 2);
    sync_catalog_playlist(next)?;
    assert_eq!(fs::read_to_string(&log)?, "{ changed after preview }");
    assert_eq!(fs::read_to_string(filter)?, "player filter");
    assert_eq!(fs::read_to_string(usb.join("other.txt"))?, "keep");
    assert_eq!(
        catalog_playlist_tracks(&catalog, report.playlist_ids[0])?
            .into_iter()
            .map(|track| track.id)
            .collect::<Vec<_>>(),
        [intro_id, intro_id]
    );
    let mut legacy = DeviceLibrary::from_paths(&database, None)?;
    let modern = OneLibrary::from_path(library.join("rekordbox/exportLibrary.db"))?;
    assert_eq!(legacy.get_playlists()?.len(), 3);
    assert_eq!(modern.get_playlists()?.len(), 3);
    let mut marks = Anlz::load(original)?;
    assert_eq!(
        marks
            .get_memory_cues()?
            .ok_or("missing resynced cues")?
            .cues
            .len(),
        2
    );
    assert!(legacy.get_histories()?.is_empty());
    let later = legacy.create_history("Booth Test")?;
    assert_eq!(later.id, history.id);
    let later_track = legacy
        .get_tracks()?
        .into_iter()
        .find(|track| track.title.as_deref() == Some("01 Intro"))
        .ok_or("missing resynced Intro")?;
    legacy.create_history_content(later.id, later_track.id.ok_or("missing ID")?.parse()?, 1)?;
    legacy.save()?;
    let later_import = import_usb_device(&inspect_usb_device(&usb, &catalog)?, false)?;
    assert_ne!(later_import.playlist_ids, report.playlist_ids);
    assert_eq!(
        catalog_playlist_tracks(&catalog, later_import.playlist_ids[0])?.len(),
        1
    );
    assert_eq!(
        catalog_playlist_tracks(&catalog, report.playlist_ids[0])?.len(),
        2
    );
    assert!(preview()?.has_player_edits());
    Ok(())
}

#[test]
fn adopted_usb_keeps_existing_audio_and_root_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let backup_dir = crate::export::managed::adoption::tests::backup_fixture_dir()?;
    let catalog = dir.path().join("adopt.sqlite");
    let source = dir.path().join("source.wav");
    sync_wave(&source, 1_333)?;
    let id = crate::create_native_playlist(&catalog, "Replacement")?;
    crate::add_local_audio(&catalog, id, &[source])?;
    let selection = [CatalogExportSelection::Playlist(id)];

    use crate::UsbLibraryFormat::{DeviceLibrary as Legacy, OneLibrary as Modern};

    for (hfs_plus, has_legacy, has_modern) in [
        (false, true, false),
        (true, true, true),
        (false, false, true),
    ] {
        let parent = tempfile::tempdir_in(dir.path())?;
        let (library, root) = if hfs_plus {
            (
                ".PIONEER",
                crate::export_fixture_for_hfs_plus(parent.path()),
            )
        } else {
            ("PIONEER", crate::export_fixture(parent.path()))
        };
        let root = root.map_err(|error| error.to_string())?;
        let database = Path::new(library).join("rekordbox");
        let legacy = database.join("export.pdb");
        let modern = database.join("exportLibrary.db");
        if !has_legacy {
            fs::remove_file(root.join(&legacy))?;
            fs::remove_file(root.join(database.join("exportExt.pdb")))?;
        }
        if !has_modern {
            fs::remove_file(root.join(&modern))?;
        }
        let original = root.join("Contents/01 Intro.wav");
        let original_handle = same_file::Handle::from_path(&original)?;
        let other = root.join("other.txt");
        fs::write(&other, b"keep")?;
        let companion = [0, 5, 0x16, 7, 0, 2, 0, 0, 17, 31];
        if !hfs_plus {
            fs::write(root.join("._PIONEER"), companion)?;
        }

        let adoption = crate::preview_usb_adoption(&catalog, &selection, &root)?;
        let formats: Vec<_> = adoption
            .libraries()
            .iter()
            .map(|library| library.format)
            .collect();
        let expected_formats: Vec<_> = [has_legacy.then_some(Legacy), has_modern.then_some(Modern)]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(formats, expected_formats);
        assert!(adoption.libraries().iter().all(|library| {
            library.track_count == 3
                && library.playlists.len() == 1
                && library.playlists[0].path == ["Wavebox USB Test"]
                && library.playlists[0].track_count == 3
        }));
        assert!(!root.join(".wavebox").exists());
        let backup = adoption.back_up(backup_dir.path())?;
        let backup_path = backup.backup_path().to_owned();
        assert_eq!(
            fs::read(backup_path.join("Contents/01 Intro.wav"))?,
            fs::read(&original)?
        );
        assert!(!backup_path.join("other.txt").exists());
        if !hfs_plus {
            assert_eq!(fs::read(backup_path.join("._PIONEER"))?, companion);
        }
        assert!(!root.join(".wavebox").exists());
        backup.apply()?;

        assert!(original_handle == same_file::Handle::from_path(&original)?);
        assert_eq!(fs::read(other)?, b"keep");
        let live_companion = root.join("._PIONEER");
        if live_companion.exists() {
            assert_ne!(fs::read(live_companion)?, companion);
        }
        assert_eq!(
            DeviceLibrary::new(root.join(&database))?.get_playlists()?[0].name,
            "Replacement"
        );
        assert_eq!(
            OneLibrary::from_path(root.join(&modern))?.get_playlists()?[0].name,
            "Replacement"
        );
        assert_eq!(backup_path.join(&legacy).exists(), has_legacy);
        assert_eq!(backup_path.join(&modern).exists(), has_modern);
        if has_legacy {
            assert_eq!(
                DeviceLibrary::new(backup_path.join(&database))?.get_playlists()?[0].name,
                "Wavebox USB Test"
            );
        }
        if has_modern {
            assert_eq!(
                OneLibrary::from_path(backup_path.join(&modern))?.get_playlists()?[0].name,
                "Wavebox USB Test"
            );
        }
        fs::write(root.join("Contents/Old notes.txt"), b"external addition")?;
        assert_eq!(
            preview_catalog_tree_sync(&catalog, &selection, &root, hfs_plus)?
                .changes()
                .unchanged,
            1
        );
    }
    Ok(())
}
