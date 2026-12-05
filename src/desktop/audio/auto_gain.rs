const SILENCE_POWER: f64 = 1.0e-6; // -60 dBFS

pub(super) fn estimate(samples: &[f32], channels: usize, rate: u32) -> f32 {
    let block_size = (rate / 10).max(1) as usize * channels;
    let mut peak = 0.0_f64;
    let mut energy = 0.0;
    let mut active_samples = 0;
    // ponytail: gated RMS gives a starting level without another dependency.
    // Use weighted loudness if mixes need closer perceptual matching.
    for block in samples.chunks(block_size) {
        let mut block_energy = 0.0;
        for &sample in block {
            let amplitude = f64::from(sample.abs());
            peak = peak.max(amplitude);
            block_energy += amplitude * amplitude;
        }
        if block_energy >= block.len() as f64 * SILENCE_POWER {
            energy += block_energy;
            active_samples += block.len();
        }
    }

    let rms_gain = if active_samples == 0 {
        1.0
    } else {
        let rms = (energy / active_samples as f64).sqrt();
        10.0_f64.powf(-18.0 / 20.0) / rms
    };
    let peak_gain = 10.0_f64.powf(-3.0 / 20.0) / peak;
    rms_gain.min(peak_gain).min(10.0_f64.powf(12.0 / 20.0)) as f32
}
