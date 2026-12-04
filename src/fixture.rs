use std::error::Error;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};

use hound::{SampleFormat, WavSpec, WavWriter};

use crate::export::{PreparedTrack, write_fresh_export, write_libraries};

const SAMPLE_RATE: u32 = 44_100;
const CHANNELS: u16 = 2;
const BIT_DEPTH: u16 = 16;
const DURATION_SECS: u32 = 8;

/// Generate a USB test export under a new child of an existing directory.
pub fn export_fixture(parent: &Path) -> Result<PathBuf, Box<dyn Error>> {
    write_fresh_export(parent, |root| {
        let contents = root.join("Contents");
        fs::create_dir(&contents)?;
        let file_name = "01 Intro.wav";
        let path = contents.join(file_name);
        write_wav(&path)?;
        let track = PreparedTrack {
            id: 101,
            title: "Intro",
            file_name,
            file_size: fs::metadata(path)?.len().try_into()?,
            duration_secs: DURATION_SECS.try_into()?,
            sample_rate: SAMPLE_RATE.into(),
            bit_depth: BIT_DEPTH.into(),
            bitrate: i64::from(SAMPLE_RATE) * i64::from(BIT_DEPTH) * i64::from(CHANNELS) / 1_000,
        };
        write_libraries(root, "Wavebox USB Test", &[track])
    })
}

fn write_wav(path: &Path) -> Result<(), hound::Error> {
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
        let sample = ((TAU * 220.0 * pulse_time).sin() * envelope * 16_000.0) as i16;
        wav.write_sample(sample)?;
        wav.write_sample(sample)?;
    }
    wav.finalize()
}
