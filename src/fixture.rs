use std::error::Error;
use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

use hound::{SampleFormat, WavSpec, WavWriter};

use crate::{
    CueColor, GridAnchor, MarkKind, PlaylistMove, PositionMark, PreparationEdit, TrackMetadataEdit,
    add_local_audio, append_catalog_tracks, catalog_playlist_tracks, create_native_folder,
    create_native_playlist, create_native_playlist_in, edit_catalog_metadata,
    export::{stage_fixture_playlist, sync_fixture_playlist, write_fresh_export},
    move_playlist_entry, save_track_preparation,
};

pub(crate) const SAMPLE_RATE: u32 = 44_100;
const CHANNELS: u16 = 2;
const BIT_DEPTH: u16 = 16;
const DURATION_SECS: u32 = 8;

#[derive(Clone, Copy)]
pub(crate) struct FixtureTrack {
    pub id: i64,
    pub title: &'static str,
    pub file_name: &'static str,
    pub tone_hz: u16,
}

pub(crate) const FIXTURE_TRACKS: [FixtureTrack; 3] = [
    FixtureTrack {
        id: 103,
        title: "Finale",
        file_name: "03 Finale.wav",
        tone_hz: 330,
    },
    FixtureTrack {
        id: 101,
        title: "Intro",
        file_name: "01 Intro.wav",
        tone_hz: 220,
    },
    FixtureTrack {
        id: 102,
        title: "Élan",
        file_name: "02 Élan.wav",
        tone_hz: 110,
    },
];

/// Which playlist order and cue position to export for the USB fixture.
#[derive(Clone, Copy)]
pub enum FixtureRevision {
    Original,
    Edited,
}

/// Generate a USB test export with a visible `PIONEER` directory for FAT or exFAT.
pub fn export_fixture(parent: &Path) -> Result<PathBuf, Box<dyn Error>> {
    export_fixture_with_library_dir(parent, "PIONEER")
}

/// Generate a USB test export with the hidden `.PIONEER` directory used on HFS+.
pub fn export_fixture_for_hfs_plus(parent: &Path) -> Result<PathBuf, Box<dyn Error>> {
    export_fixture_with_library_dir(parent, ".PIONEER")
}

/// Publish a fixture revision to an existing, dedicated export destination.
pub fn export_managed_fixture(
    destination: &Path,
    hfs_plus: bool,
    revision: FixtureRevision,
) -> Result<(), Box<dyn Error>> {
    with_fixture_catalog(revision, |catalog, playlist| {
        sync_fixture_playlist(catalog, playlist, destination, hfs_plus)
    })
}

fn export_fixture_with_library_dir(
    parent: &Path,
    library_dir: &str,
) -> Result<PathBuf, Box<dyn Error>> {
    write_fresh_export(parent, |root| {
        with_fixture_catalog(FixtureRevision::Original, |catalog, playlist| {
            stage_fixture_playlist(catalog, playlist, root, library_dir)
        })
    })
}

fn with_fixture_catalog(
    revision: FixtureRevision,
    action: impl FnOnce(&Path, i64) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let (catalog, playlist) =
        fixture_catalog(directory.path(), revision).map_err(|error| error as Box<dyn Error>)?;
    action(&catalog, playlist)
}

fn fixture_catalog(
    directory: &Path,
    revision: FixtureRevision,
) -> crate::catalog::Result<(PathBuf, i64)> {
    let catalog = directory.join("catalog.sqlite");
    let playlist = create_native_playlist(&catalog, "Wavebox USB Test")?;
    let paths = FIXTURE_TRACKS.map(|track| directory.join(track.file_name));
    for (path, track) in paths.iter().zip(FIXTURE_TRACKS) {
        write_wav_for(path, track.tone_hz, DURATION_SECS)?;
    }
    add_local_audio(&catalog, playlist, &paths)?;
    let tracks = catalog_playlist_tracks(&catalog, playlist)?;
    if tracks.len() != FIXTURE_TRACKS.len() {
        return Err("All fixture WAVs must be available in the catalog".into());
    }
    let edited = matches!(revision, FixtureRevision::Edited);
    for (track, source) in tracks.iter().zip(FIXTURE_TRACKS) {
        edit_catalog_metadata(
            &catalog,
            &[track.id],
            &TrackMetadataEdit {
                title: Some(source.title.into()),
                ..Default::default()
            },
        )?;
        let hot_time = if edited && source.id == 101 {
            1_250_000
        } else {
            1_000_000
        };
        let mut hot = PositionMark::hot_cue(0, hot_time);
        hot.name = "Hot A".into();
        save_fixture_preparation(&catalog, track.id, hot, "Memory")?;
    }
    if edited {
        // Seed the same track IDs for both revisions before changing playlist order.
        let moved = move_playlist_entry(&catalog, playlist, 0, PlaylistMove::Down)?;
        move_playlist_entry(&catalog, playlist, moved, PlaylistMove::Down)?;
    }
    Ok((catalog, playlist))
}

/// Create a disposable catalog and local audio for the XDJ-RX3 managed USB check.
pub fn prepare_rx3_test_catalog(parent: &Path) -> crate::catalog::Result<PathBuf> {
    let directory = tempfile::Builder::new()
        .prefix("wavebox-rx3-test-")
        .tempdir_in(parent.canonicalize()?)?;
    let catalog = directory.path().join("catalog.sqlite");
    let paths = [
        directory.path().join("RX3 Intro.wav"),
        directory.path().join("RX3 Finale.wav"),
    ];
    for (path, tone) in paths.iter().zip([220, 330]) {
        write_wav_for(path, tone, 75)?;
    }
    let folder = create_native_folder(&catalog, "RX3 Test", &[])?;
    let a = create_native_playlist_in(&catalog, "Set A", &folder)?;
    let b = create_native_playlist_in(&catalog, "Set B", &folder)?;
    add_local_audio(&catalog, a, &paths)?;
    let tracks = catalog_playlist_tracks(&catalog, a)?;
    let [intro, finale] = tracks.as_slice() else {
        return Err("Both test WAVs must be available in the catalog".into());
    };
    append_catalog_tracks(&catalog, b, &[finale.id, intro.id])?;
    edit_catalog_metadata(
        &catalog,
        &[intro.id, finale.id],
        &TrackMetadataEdit {
            artist: Some("Wavebox".into()),
            album: Some("RX3 Test".into()),
            ..Default::default()
        },
    )?;
    let mut hot_cue = PositionMark::hot_cue(0, 1_000_000);
    hot_cue.name = "Hot Cue A".into();
    hot_cue.color = Some(CueColor::Blue);
    for track in [intro, finale] {
        save_fixture_preparation(&catalog, track.id, hot_cue.clone(), "Memory cue")?;
    }
    Ok(directory.keep().join("catalog.sqlite"))
}

fn save_fixture_preparation(
    catalog: &Path,
    track_id: i64,
    hot_cue: PositionMark,
    memory_name: &str,
) -> crate::catalog::Result<()> {
    let marks = [
        hot_cue,
        PositionMark {
            name: memory_name.into(),
            kind: MarkKind::Cue,
            slot: None,
            start_us: 1_500_000,
            end_us: None,
            color: None,
        },
        PositionMark {
            name: "Four-beat loop".into(),
            kind: MarkKind::Loop,
            slot: None,
            start_us: 2_000_000,
            end_us: Some(4_000_000),
            color: None,
        },
    ];
    let grid = [GridAnchor {
        start_us: 500_000,
        bpm: 120.0,
        meter: "4/4".into(),
        beat: 1,
    }];
    save_track_preparation(
        catalog,
        track_id,
        PreparationEdit::Marks {
            before: &[],
            after: &marks,
        },
    )?;
    save_track_preparation(
        catalog,
        track_id,
        PreparationEdit::Grid {
            before: &[],
            after: &grid,
        },
    )?;
    Ok(())
}

fn write_wav_for(path: &Path, tone_hz: u16, seconds: u32) -> Result<(), hound::Error> {
    let spec = WavSpec {
        channels: CHANNELS,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: BIT_DEPTH,
        sample_format: SampleFormat::Int,
    };
    let mut wav = WavWriter::create(path, spec)?;
    for sample in fixture_samples_for(tone_hz, seconds) {
        wav.write_sample(sample)?;
        wav.write_sample(sample)?;
    }
    wav.finalize()
}

#[cfg(all(feature = "desktop", test))]
pub(crate) fn fixture_samples(tone_hz: u16) -> impl Iterator<Item = i16> {
    fixture_samples_for(tone_hz, DURATION_SECS)
}

fn fixture_samples_for(tone_hz: u16, seconds: u32) -> impl Iterator<Item = i16> {
    (0..SAMPLE_RATE * seconds).map(move |frame| {
        let pulse_time = (frame % (SAMPLE_RATE / 2)) as f32 / SAMPLE_RATE as f32;
        let envelope = (-25.0 * pulse_time).exp();
        ((TAU * f32::from(tone_hz) * pulse_time).sin() * envelope * 16_000.0) as i16
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbox::{DeviceLibrary, OneLibrary, anlz::Anlz};
    use std::fs;

    #[test]
    fn rx3_catalog_has_long_shared_tracks_and_round_trips_to_both_usb_libraries() {
        let parent = tempfile::tempdir().unwrap();
        let catalog = prepare_rx3_test_catalog(parent.path()).unwrap();
        let playlists = crate::catalog_playlists(&catalog).unwrap();
        let tracks = |playlist| crate::catalog_playlist_tracks(&catalog, playlist).unwrap();
        let [a, b] = playlists.as_slice() else {
            panic!("expected two playlists")
        };
        assert_eq!(a.path, ["RX3 Test", "Set A"]);
        assert_eq!(b.path, ["RX3 Test", "Set B"]);
        let a_tracks = tracks(a.id);
        let b_tracks = tracks(b.id);
        assert_eq!(
            [a_tracks[0].id, a_tracks[1].id],
            [b_tracks[1].id, b_tracks[0].id]
        );
        for track in a_tracks {
            let audio = hound::WavReader::open(track.local_path.unwrap()).unwrap();
            assert_eq!(audio.duration(), 75 * SAMPLE_RATE);
            let preparation = crate::catalog_track_preparation(&catalog, track.id).unwrap();
            assert_eq!(preparation.grid[0].bpm, 120.0);
            assert_eq!(preparation.marks[2].end_us, Some(4_000_000));
        }
        let usb = tempfile::tempdir().unwrap();
        let plan = crate::preview_catalog_tree_sync(
            &catalog,
            &[crate::CatalogExportSelection::Folder {
                source: a.source.clone(),
                path: a.path[..1].to_vec(),
            }],
            usb.path(),
            false,
        )
        .unwrap();
        crate::sync_catalog_playlist(plan).unwrap();
        let libraries = usb.path().join("PIONEER/rekordbox");
        let mut legacy = DeviceLibrary::new(&libraries).unwrap();
        let modern = OneLibrary::from_path(libraries.join("exportLibrary.db")).unwrap();
        assert_eq!(legacy.get_playlists().unwrap().len(), 3);
        assert_eq!(modern.get_playlists().unwrap().len(), 3);
    }

    #[test]
    fn fixture_revisions_change_order_and_cue() -> Result<(), Box<dyn Error>> {
        let original = tempfile::tempdir()?;
        let edited = tempfile::tempdir()?;
        let mut master_ids = std::collections::HashMap::new();
        for (root, revision, order, cue) in [
            (
                original.path(),
                FixtureRevision::Original,
                ["Finale", "Intro", "Élan"],
                1_000,
            ),
            (
                edited.path(),
                FixtureRevision::Edited,
                ["Intro", "Élan", "Finale"],
                1_250,
            ),
        ] {
            with_fixture_catalog(revision, |catalog, playlist| {
                stage_fixture_playlist(catalog, playlist, root, "PIONEER")
            })?;
            let db_dir = root.join("PIONEER/rekordbox");
            let mut legacy = DeviceLibrary::new(&db_dir)?;
            let modern = OneLibrary::from_path(db_dir.join("exportLibrary.db"))?;
            let legacy_id = legacy.get_playlists()?[0].id;
            let legacy_tracks = legacy.get_playlist_contents(legacy_id)?;
            let modern_tracks = modern.get_playlist_contents(modern.get_playlists()?[0].id)?;
            assert_eq!(
                legacy_tracks
                    .iter()
                    .map(|t| t.title.as_str())
                    .collect::<Vec<_>>(),
                order
            );
            assert_eq!(
                modern_tracks
                    .iter()
                    .map(|t| t.title.as_deref().unwrap())
                    .collect::<Vec<_>>(),
                order
            );
            for track in modern_tracks {
                let master_id = track.master_content_id.ok_or("Missing fixture master ID")?;
                if let Some(previous) = master_ids.insert(track.title, master_id) {
                    assert_eq!(previous, master_id);
                }
            }
            let intro = legacy_tracks
                .iter()
                .find(|track| track.title == "Intro")
                .unwrap();
            let mut analysis = Anlz::load(root.join(intro.analysis_path.trim_start_matches('/')))?;
            assert_eq!(analysis.get_hot_cues()?.unwrap().cues[0].time, cue);
        }
        for entry in fs::read_dir(original.path().join("Contents"))? {
            let entry = entry?;
            assert_eq!(
                fs::read(entry.path())?,
                fs::read(edited.path().join("Contents").join(entry.file_name()))?
            );
        }
        assert_eq!(fs::read_dir(edited.path().join("Contents"))?.count(), 3);
        Ok(())
    }

    #[test]
    fn invalid_fixture_preparation_keeps_the_live_export() -> Result<(), Box<dyn Error>> {
        let source = tempfile::tempdir()?;
        let (catalog, playlist) = fixture_catalog(source.path(), FixtureRevision::Original)
            .map_err(|error| error as Box<dyn Error>)?;
        let root = tempfile::tempdir()?;
        export_managed_fixture(root.path(), false, FixtureRevision::Original)?;
        let paths = [
            "Contents/01 Intro.wav",
            "PIONEER/rekordbox/export.pdb",
            "PIONEER/rekordbox/exportLibrary.db",
        ];
        let before = paths.map(|path| fs::read(root.path().join(path)));

        let intro = catalog_playlist_tracks(&catalog, playlist)
            .map_err(|error| error as Box<dyn Error>)?[1]
            .id;
        let original = crate::catalog_track_preparation(&catalog, intro)
            .map_err(|error| error as Box<dyn Error>)?
            .marks;
        let mut invalid = original.clone();
        invalid[2].end_us = Some(8_001_000);
        save_track_preparation(
            &catalog,
            intro,
            PreparationEdit::Marks {
                before: &original,
                after: &invalid,
            },
        )
        .map_err(|error| error as Box<dyn Error>)?;
        let stage = |path: &Path| stage_fixture_playlist(&catalog, playlist, path, "PIONEER");
        let fresh = tempfile::tempdir()?;
        let error = write_fresh_export(fresh.path(), stage).unwrap_err();
        assert!(error.to_string().contains("Intro: A saved loop"), "{error}");
        assert_eq!(fs::read_dir(fresh.path())?.count(), 0);

        let mut invalid_cue = original;
        invalid_cue[0].start_us = 8_001_000;
        save_track_preparation(
            &catalog,
            intro,
            PreparationEdit::Marks {
                before: &invalid,
                after: &invalid_cue,
            },
        )
        .map_err(|error| error as Box<dyn Error>)?;
        let error = sync_fixture_playlist(&catalog, playlist, root.path(), false).unwrap_err();
        assert!(error.to_string().contains("Intro: A cue"), "{error}");
        for (path, expected) in paths.into_iter().zip(before) {
            assert_eq!(fs::read(root.path().join(path))?, expected?);
        }
        Ok(())
    }
}
