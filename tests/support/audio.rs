use std::path::Path;

use hound::{Sample, SampleFormat, WavSpec, WavWriter};

pub(crate) trait WavSample: Sample {
    const FORMAT: SampleFormat;
}

impl WavSample for i16 {
    const FORMAT: SampleFormat = SampleFormat::Int;
}

impl WavSample for f32 {
    const FORMAT: SampleFormat = SampleFormat::Float;
}

pub(crate) fn write_wav<S: WavSample>(
    path: &Path,
    channels: u16,
    sample_rate: u32,
    samples: impl IntoIterator<Item = S>,
) -> hound::Result<()> {
    let spec = WavSpec {
        channels,
        sample_rate,
        bits_per_sample: (size_of::<S>() * 8) as u16,
        sample_format: S::FORMAT,
    };
    let mut wav = WavWriter::create(path, spec)?;
    for sample in samples {
        wav.write_sample(sample)?;
    }
    wav.finalize()
}
