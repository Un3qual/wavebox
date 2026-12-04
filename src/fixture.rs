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

fn write_wav(path: &Path, tone_hz: u16) -> Result<(), hound::Error> {
    let spec = WavSpec {
        channels: CHANNELS,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: BIT_DEPTH,
        sample_format: SampleFormat::Int,
    };
    let mut wav = WavWriter::create(path, spec)?;
    for sample in fixture_samples(tone_hz) {
        wav.write_sample(sample)?;
        wav.write_sample(sample)?;
    }
    wav.finalize()
}

pub(crate) fn fixture_samples(tone_hz: u16) -> impl Iterator<Item = i16> {
    (0..SAMPLE_RATE * DURATION_SECS).map(move |frame| {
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
