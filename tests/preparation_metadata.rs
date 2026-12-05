use std::{fs, path::Path};

use rbox::{
    DeviceLibrary, OneLibrary,
    anlz::{Anlz, ColorIndex},
};
use wavebox::{
    CensorEffect, CensorRegion, CueColor, GridAnchor, MarkKind, MusicalKey, PositionMark,
    PreparationEdit, UsbLibraryFormat, add_local_audio, browse_usb_playlists,
    catalog_playlist_tracks, catalog_track_preparation, create_native_playlist,
    export_catalog_playlist, export_rekordbox_collection, import_usb_playlist_with_audio,
    preview_usb_playlist, save_detected_key, save_track_preparation,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn audio_fixture(audio: &Path) -> Result {
    let mut writer = hound::WavWriter::create(
        audio,
        hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for sample in 0..44_100 {
        writer.write_sample(if sample % 80 < 40 { 1_000_i16 } else { -1_000 })?;
    }
    writer.finalize()?;
    Ok(())
}

#[test]
fn active_censor_persists_and_guards_exports() -> Result {
    let dir = tempfile::tempdir()?;
    let audio = dir.path().join("Pulse.wav");
    audio_fixture(&audio)?;
    let catalog = dir.path().join("library.sqlite");
    let playlist = create_native_playlist(&catalog, "Practice")?;
    add_local_audio(&catalog, playlist, &[audio])?;
    let id = catalog_playlist_tracks(&catalog, playlist)?[0].id;
    let save = |before: &[CensorRegion], after: &[CensorRegion]| {
        save_track_preparation(&catalog, id, PreparationEdit::Censor { before, after })
    };
    let mute = CensorRegion {
        start_us: 100_000,
        end_us: 200_000,
        effect: CensorEffect::Mute,
    };
    let reverse = CensorRegion {
        start_us: 200_000,
        end_us: 400_000,
        effect: CensorEffect::SlipReverse,
    };
    assert!(
        catalog_track_preparation(&catalog, id)?
            .censor_regions
            .is_empty()
    );
    let saved = [mute, reverse];
    save(&[], &[reverse, mute])?;
    assert_eq!(
        catalog_track_preparation(&catalog, id)?.censor_regions,
        saved
    );
    assert!(save(&[], &[]).is_err());
    assert!(
        save(
            &saved,
            &[
                mute,
                CensorRegion {
                    start_us: 199_999,
                    ..reverse
                }
            ]
        )
        .is_err()
    );
    assert!(
        save(
            &saved,
            &[CensorRegion {
                start_us: -1,
                ..mute
            }]
        )
        .is_err()
    );
    assert_eq!(
        catalog_track_preparation(&catalog, id)?.censor_regions,
        saved
    );

    let usb_root = dir.path().join("USB");
    let xml = dir.path().join("collection.xml");
    let error = export_catalog_playlist(&catalog, playlist, &usb_root, false).unwrap_err();
    assert!(error.to_string().contains("Active Censor"), "{error}");
    assert!(!usb_root.exists());
    assert_eq!(
        export_rekordbox_collection(&catalog, &xml)?.omitted_censor_regions,
        2
    );

    save(&saved, &[])?;
    assert!(
        catalog_track_preparation(&catalog, id)?
            .censor_regions
            .is_empty()
    );
    Ok(())
}

#[test]
fn analysis_lock_survives_catalog_reopen_and_guards_both_analysis_writers() -> Result {
    let dir = tempfile::tempdir()?;
    let audio = dir.path().join("Pulse.wav");
    audio_fixture(&audio)?;
    let catalog = dir.path().join("library.sqlite");
    let playlist = create_native_playlist(&catalog, "Practice")?;
    add_local_audio(&catalog, playlist, std::slice::from_ref(&audio))?;
    let track = &catalog_playlist_tracks(&catalog, playlist)?[0];
    let id = track.id;
    let media = Path::new(
        track
            .local_path
            .as_deref()
            .ok_or("Missing local audio path")?,
    );
    assert!(!track.analysis_locked);
    assert!(!catalog_track_preparation(&catalog, id)?.analysis_locked);
    let set_lock = |before, after| {
        save_track_preparation(
            &catalog,
            id,
            PreparationEdit::AnalysisLock { before, after },
        )
    };
    assert!(set_lock(false, true)?.analysis_locked);
    assert!(catalog_playlist_tracks(&catalog, playlist)?[0].analysis_locked);
    assert!(catalog_track_preparation(&catalog, id)?.analysis_locked);
    assert!(set_lock(false, false).is_err());

    let anchor = GridAnchor {
        start_us: 125_000,
        bpm: 120.0,
        meter: "4/4".into(),
        beat: 1,
    };
    let detect = || {
        save_track_preparation(
            &catalog,
            id,
            PreparationEdit::DetectedGrid {
                media,
                anchor: &anchor,
            },
        )
    };
    let manual = || {
        save_track_preparation(
            &catalog,
            id,
            PreparationEdit::Grid {
                before: &[],
                after: std::slice::from_ref(&anchor),
            },
        )
    };
    let key = MusicalKey::from_code(7).ok_or("Invalid fixture key")?;
    for error in [
        detect().unwrap_err(),
        manual().unwrap_err(),
        save_detected_key(&catalog, id, media, key).unwrap_err(),
    ] {
        assert!(error.to_string().contains("Analysis Lock"), "{error}");
    }
    let cue = PositionMark {
        name: "First phrase".into(),
        kind: MarkKind::Cue,
        slot: Some(0),
        start_us: 200_000,
        end_us: None,
        color: Some(CueColor::Purple),
    };
    save_track_preparation(
        &catalog,
        id,
        PreparationEdit::Marks {
            before: &[],
            after: std::slice::from_ref(&cue),
        },
    )?;
    assert!(catalog_track_preparation(&catalog, id)?.grid.is_empty());
    assert_eq!(
        catalog_playlist_tracks(&catalog, playlist)?[0].key_code,
        None
    );
    assert!(!set_lock(true, false)?.analysis_locked);
    assert_eq!(detect()?.grid, [anchor]);
    assert_eq!(save_detected_key(&catalog, id, media, key)?, key);
    assert_eq!(catalog_track_preparation(&catalog, id)?.marks, [cue]);
    Ok(())
}

#[test]
fn cue_labels_and_colors_are_exported_and_restored_through_both_usb_libraries() -> Result {
    let dir = tempfile::tempdir()?;
    let audio = dir.path().join("Practice.wav");
    audio_fixture(&audio)?;
    let catalog = dir.path().join("library.sqlite");
    let playlist = create_native_playlist(&catalog, "Color practice")?;
    add_local_audio(&catalog, playlist, &[audio])?;
    let id = catalog_playlist_tracks(&catalog, playlist)?[0].id;
    let hot = PositionMark {
        name: "Intro 🎵".into(),
        kind: MarkKind::Cue,
        slot: Some(0),
        start_us: 125_000,
        end_us: None,
        color: Some(CueColor::Pink),
    };
    let memory = PositionMark {
        name: "Break".into(),
        kind: MarkKind::Cue,
        slot: None,
        start_us: 250_000,
        end_us: None,
        color: Some(CueColor::Blue),
    };
    let mut marks = [hot.clone(), memory.clone()];
    marks[0].name.clear();
    marks[0].color = None;
    save_track_preparation(
        &catalog,
        id,
        PreparationEdit::Marks {
            before: &[],
            after: &marks,
        },
    )?;
    let saved = [hot.clone(), memory.clone()];
    save_track_preparation(
        &catalog,
        id,
        PreparationEdit::Marks {
            before: &marks,
            after: &saved,
        },
    )?;
    assert_eq!(catalog_track_preparation(&catalog, id)?.marks, saved);
    assert!(
        save_track_preparation(
            &catalog,
            id,
            PreparationEdit::Marks {
                before: &marks,
                after: &marks,
            }
        )
        .is_err()
    );

    let root = export_catalog_playlist(&catalog, playlist, dir.path(), false)
        .map_err(|error| error.to_string())?;
    let databases = root.join("PIONEER/rekordbox");
    let mut legacy = DeviceLibrary::new(&databases)?;
    let modern = OneLibrary::from_path(databases.join("exportLibrary.db"))?;
    let legacy_playlist = legacy.get_playlists()?[0].id;
    let legacy_track = &legacy.get_playlist_contents(legacy_playlist)?[0];
    let modern_track = &modern.get_playlist_contents(modern.get_playlists()?[0].id)?[0];
    assert_eq!(
        modern_track.analysis_data_file_path.as_deref(),
        Some(legacy_track.analysis_path.as_str())
    );
    let mut ext = Anlz::load(
        root.join(legacy_track.analysis_path.trim_start_matches('/'))
            .with_extension("EXT"),
    )?;
    let hot_cue = &ext
        .get_extended_hot_cues()?
        .ok_or("Missing hot cue list")?
        .cues[0];
    assert_eq!(hot_cue.hot_cue_color_rgb, CueColor::Pink.rgb());
    assert_eq!(hot_cue.comment.as_str(), hot.name);
    let memory_cue = &ext
        .get_extended_memory_cues()?
        .ok_or("Missing memory cue list")?
        .cues[0];
    assert_eq!(memory_cue.color, ColorIndex::Blue);
    assert_eq!(memory_cue.comment.as_str(), memory.name);

    let browse = browse_usb_playlists(&root)?;
    for format in [
        UsbLibraryFormat::DeviceLibrary,
        UsbLibraryFormat::OneLibrary,
    ] {
        let index = browse
            .playlists()
            .iter()
            .position(|choice| choice.format == format)
            .ok_or("Missing USB playlist")?;
        let destination = tempfile::tempdir_in(dir.path())?;
        let copy_folder = destination.path().join("Music");
        fs::create_dir(&copy_folder)?;
        let catalog = destination.path().join("import.sqlite");
        let review = preview_usb_playlist(&browse, index, &catalog)?;
        let report = import_usb_playlist_with_audio(&review, false, &copy_folder)?;
        let track = &catalog_playlist_tracks(&catalog, report.playlist_ids[0])?[0];
        assert_eq!(
            catalog_track_preparation(&catalog, track.id)?.marks,
            [memory.clone(), hot.clone()],
            "{format:?}"
        );
    }
    Ok(())
}
