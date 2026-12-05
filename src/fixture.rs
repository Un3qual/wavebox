use std::error::Error;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};

use hound::{SampleFormat, WavSpec, WavWriter};

use crate::export::{
    Preparation, PreparedTrack, managed::publish_managed_export, write_fresh_export,
    write_libraries,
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
    let library_dir = if hfs_plus { ".PIONEER" } else { "PIONEER" };
    publish_managed_export(destination, library_dir, |root| {
        write_fixture(root, library_dir, revision)
    })
}

fn export_fixture_with_library_dir(
    parent: &Path,
    library_dir: &str,
) -> Result<PathBuf, Box<dyn Error>> {
    write_fresh_export(parent, |root| {
        write_fixture(root, library_dir, FixtureRevision::Original)
    })
}

fn write_fixture(
    root: &Path,
    library_dir: &str,
    revision: FixtureRevision,
) -> Result<(), Box<dyn Error>> {
    let contents = root.join("Contents");
    fs::create_dir(&contents)?;
    let mut sources = FIXTURE_TRACKS;
    let edited = matches!(revision, FixtureRevision::Edited);
    if edited {
        sources.rotate_left(1);
    }
    let mut tracks = Vec::with_capacity(sources.len());
    for FixtureTrack {
        id,
        title,
        file_name,
        tone_hz,
    } in sources
    {
        let path = contents.join(file_name);
        write_wav(&path, tone_hz)?;
        tracks.push(PreparedTrack {
            id,
            title,
            file_name,
            file_size: fs::metadata(path)?.len().try_into()?,
            duration_secs: DURATION_SECS.try_into()?,
            sample_rate: SAMPLE_RATE.into(),
            bit_depth: BIT_DEPTH.into(),
            bitrate: i64::from(SAMPLE_RATE) * i64::from(BIT_DEPTH) * i64::from(CHANNELS) / 1_000,
            tone_hz,
            preparation: Preparation {
                bpm: 120,
                downbeat_ms: 500,
                hot_cue_ms: if edited && id == 101 { 1_250 } else { 1_000 },
                memory_cue_ms: 1_500,
                saved_loop_ms: 2_000..4_000,
            },
        });
    }
    write_libraries(root, library_dir, "Wavebox USB Test", &tracks)
}

/// Create a disposable catalog and local audio for the XDJ-RX3 managed USB check.
pub fn prepare_rx3_test_catalog(parent: &Path) -> crate::catalog::Result<PathBuf> {
    use crate::{
        CueColor, GridAnchor, MarkKind, PositionMark, PreparationEdit, TrackMetadataEdit,
        add_local_audio, append_catalog_tracks, catalog_playlist_tracks, create_native_folder,
        create_native_playlist_in, edit_catalog_metadata, save_track_preparation,
    };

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
    let marks = [
        hot_cue,
        PositionMark {
            name: "Memory cue".into(),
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
    for track in [intro, finale] {
        save_track_preparation(
            &catalog,
            track.id,
            PreparationEdit::Marks {
                before: &[],
                after: &marks,
            },
        )?;
        save_track_preparation(
            &catalog,
            track.id,
            PreparationEdit::Grid {
                before: &[],
                after: &grid,
            },
        )?;
    }
    Ok(directory.keep().join("catalog.sqlite"))
}

fn write_wav(path: &Path, tone_hz: u16) -> Result<(), hound::Error> {
    write_wav_for(path, tone_hz, DURATION_SECS)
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

#[cfg(feature = "desktop")]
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
            write_fixture(root, "PIONEER", revision)?;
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
}
