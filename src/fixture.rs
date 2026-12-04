use std::error::Error;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};

use hound::{SampleFormat, WavSpec, WavWriter};

use crate::export::{Preparation, PreparedTrack, write_fresh_export, write_libraries};

const SAMPLE_RATE: u32 = 44_100;
const CHANNELS: u16 = 2;
const BIT_DEPTH: u16 = 16;
const DURATION_SECS: u32 = 8;

/// Generate a USB test export with a visible `PIONEER` directory for FAT or exFAT.
pub fn export_fixture(parent: &Path) -> Result<PathBuf, Box<dyn Error>> {
    export_fixture_with_library_dir(parent, "PIONEER")
}

/// Generate a USB test export with the hidden `.PIONEER` directory used on HFS+.
pub fn export_fixture_for_hfs_plus(parent: &Path) -> Result<PathBuf, Box<dyn Error>> {
    export_fixture_with_library_dir(parent, ".PIONEER")
}

fn export_fixture_with_library_dir(
    parent: &Path,
    library_dir: &str,
) -> Result<PathBuf, Box<dyn Error>> {
    write_fresh_export(parent, |root| {
        let contents = root.join("Contents");
        fs::create_dir(&contents)?;
        let mut tracks = Vec::new();
        for (id, title, file_name, tone_hz) in [
            (103, "Finale", "03 Finale.wav", 330),
            (101, "Intro", "01 Intro.wav", 220),
            (102, "Élan", "02 Élan.wav", 110),
        ] {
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
                bitrate: i64::from(SAMPLE_RATE) * i64::from(BIT_DEPTH) * i64::from(CHANNELS)
                    / 1_000,
                tone_hz,
                preparation: Preparation {
                    bpm: 120,
                    downbeat_ms: 500,
                    hot_cue_ms: 1_000,
                    memory_cue_ms: 1_500,
                    saved_loop_ms: 2_000..4_000,
                },
            });
        }
        write_libraries(root, library_dir, "Wavebox USB Test", &tracks)
    })
}

fn write_wav(path: &Path, tone_hz: u16) -> Result<(), hound::Error> {
    let spec = WavSpec {
        channels: CHANNELS,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: BIT_DEPTH,
        sample_format: SampleFormat::Int,
    };
    let mut wav = WavWriter::create(path, spec)?;
    for frame in 0..SAMPLE_RATE * DURATION_SECS {
        let pulse_time = (frame % (SAMPLE_RATE / 2)) as f32 / SAMPLE_RATE as f32;
        let envelope = (-25.0 * pulse_time).exp();
        let sample = ((TAU * f32::from(tone_hz) * pulse_time).sin() * envelope * 16_000.0) as i16;
        wav.write_sample(sample)?;
        wav.write_sample(sample)?;
    }
    wav.finalize()
}
