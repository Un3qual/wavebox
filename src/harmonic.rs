use std::{
    fmt,
    fs::File,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use rodio::{Decoder, Source};
use rustfft::{FftPlanner, num_complex::Complex32};

/// A major or minor key. The low twelve codes are major and the high twelve minor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MusicalKey(u8);

impl MusicalKey {
    pub fn from_code(code: i32) -> Option<Self> {
        (0..24).contains(&code).then_some(Self(code as u8))
    }

    pub fn code(self) -> i32 {
        i32::from(self.0)
    }

    pub(crate) fn parse_camelot(value: &str) -> Option<Self> {
        let value = value.trim();
        let (number, suffix) = value.split_at_checked(value.len().checked_sub(1)?)?;
        let minor = match suffix {
            "A" | "a" => true,
            "B" | "b" => false,
            _ => return None,
        };
        let number = number.parse().ok()?;
        (0..24)
            .filter_map(Self::from_code)
            .find(|key| key.camelot() == (number, minor))
    }

    pub(crate) fn parse_name(value: &str) -> Option<Self> {
        if let Some(key) = Self::parse_camelot(value) {
            return Some(key);
        }
        let (note, mode) = value.trim().split_at_checked(1)?;
        let root: i32 = match note.to_ascii_uppercase().as_str() {
            "C" => 0,
            "D" => 2,
            "E" => 4,
            "F" => 5,
            "G" => 7,
            "A" => 9,
            "B" => 11,
            _ => return None,
        };
        let (accidental, mode) = if let Some(rest) = mode.strip_prefix(['#', '♯']) {
            (1, rest)
        } else if let Some(rest) = mode.strip_prefix(['b', '♭']) {
            (-1, rest)
        } else {
            (0, mode)
        };
        let octave = match mode.trim().to_ascii_lowercase().as_str() {
            "" | "maj" | "major" => 0,
            "m" | "min" | "minor" => 12,
            _ => return None,
        };
        Self::from_code((root + accidental).rem_euclid(12) + octave)
    }

    pub fn transposed(self, semitones: i8) -> Self {
        let root = (i16::from(self.0 % 12) + i16::from(semitones)).rem_euclid(12) as u8;
        Self(self.0 / 12 * 12 + root)
    }

    /// The shortest shift to the other key, using its relative key if the modes differ.
    pub fn shift_to_match(self, other: Self) -> i8 {
        let distance = other.relative_major() as i8 - self.relative_major() as i8;
        (distance + 6).rem_euclid(12) - 6
    }

    fn relative_major(self) -> u8 {
        (self.0 % 12 + if self.0 >= 12 { 3 } else { 0 }) % 12
    }

    pub(crate) fn camelot(self) -> (u8, bool) {
        ((7 + self.relative_major() * 7) % 12 + 1, self.0 >= 12)
    }

    /// Same key, relative major/minor, or one step around the fifths wheel.
    pub fn compatible_with(self, other: Self) -> bool {
        let (number, minor) = self.camelot();
        let (other_number, other_minor) = other.camelot();
        let distance = number.abs_diff(other_number);
        distance == 0 || (minor == other_minor && matches!(distance, 1 | 11))
    }
}

impl fmt::Display for MusicalKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (number, minor) = self.camelot();
        write!(formatter, "{number}{}", if minor { 'A' } else { 'B' })
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Read audio locally and return a key only when the chroma fits a tonal profile.
pub fn detect_audio_key(path: &Path, cancel: &AtomicBool) -> Result<Option<MusicalKey>> {
    let decoder = Decoder::try_from(File::open(path)?)?;
    let channels = usize::from(decoder.channels().get());
    let rate = decoder.sample_rate().get();
    Ok(detect_key(
        decoder.take_while(|_| !cancel.load(Ordering::Relaxed)),
        channels,
        rate,
    ))
}

const WINDOW: usize = 8192;
const MAJOR: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const MINOR: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

fn detect_key(
    samples: impl IntoIterator<Item = f32>,
    channels: usize,
    sample_rate: u32,
) -> Option<MusicalKey> {
    let decimate = (sample_rate as usize / 11_025).max(1);
    let rate = f64::from(sample_rate) / decimate as f64;
    let fft = FftPlanner::new().plan_fft_forward(WINDOW);
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut frame = vec![Complex32::default(); WINDOW];
    let window: Vec<_> = (0..WINDOW)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos())
        .collect();
    let mut magnitudes = vec![0.0; WINDOW / 2];
    let mut chroma = [0.0; 12];
    let mut blocks = 0;
    let mut samples = samples.into_iter();
    let step = channels.checked_mul(decimate)?.max(1);
    loop {
        let mut power = 0.0;
        for (index, bin) in frame.iter_mut().enumerate() {
            let mut sum = 0.0;
            for _ in 0..step {
                let Some(value) = samples.next() else {
                    return classify(chroma, blocks);
                };
                if value.is_finite() {
                    sum += value;
                }
            }
            let mono = sum / step as f32;
            power += mono * mono;
            *bin = Complex32::new(mono * window[index], 0.0);
        }
        if power / (WINDOW as f32) < 1.0e-8 {
            continue;
        }
        fft.process_with_scratch(&mut frame, &mut scratch);
        for (magnitude, bin) in magnitudes.iter_mut().zip(&frame) {
            *magnitude = bin.norm();
        }
        let first = (55.0 / rate * WINDOW as f64).ceil() as usize;
        let last = ((1900.0 / rate * WINDOW as f64) as usize).min(magnitudes.len() - 2);
        let mut local = [0.0; 12];
        let mut total = 0.0;
        for i in first.max(1)..=last {
            let [left, center, right] = [magnitudes[i - 1], magnitudes[i], magnitudes[i + 1]];
            if center <= left || center <= right || center < 0.01 {
                continue;
            }
            let [left, middle, right] =
                [left.max(1.0e-12).ln(), center.ln(), right.max(1.0e-12).ln()];
            let adjust =
                f64::from((0.5 * (left - right) / (left - 2.0 * middle + right)).clamp(-0.5, 0.5));
            let hz = (i as f64 + adjust) * rate / WINDOW as f64;
            let note = 69.0 + 12.0 * (hz / 440.0).log2();
            let semitone = note.round();
            let energy = f64::from(center).powf(0.85) / (hz / 110.0).powf(0.35);
            let tuned = (1.0 - 2.0 * (note - semitone).abs()).max(0.0);
            local[(semitone as i32).rem_euclid(12) as usize] += energy * tuned;
            total += energy;
        }
        if total > 0.0 {
            for (sum, value) in chroma.iter_mut().zip(local) {
                *sum += value / total;
            }
            blocks += 1;
        }
    }
}

fn classify(chroma: [f64; 12], blocks: usize) -> Option<MusicalKey> {
    if blocks < 4 {
        return None;
    }
    let mean = chroma.iter().sum::<f64>() / 12.0;
    let concentrated = chroma.iter().filter(|&&value| value > mean * 0.65).count();
    if mean <= 0.0 || !(3..=11).contains(&concentrated) {
        return None;
    }
    let chroma_norm = chroma
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        .sqrt();
    let mut scores = Vec::with_capacity(24);
    for (mode, profile) in [MAJOR, MINOR].into_iter().enumerate() {
        let profile_mean = profile.iter().sum::<f64>() / 12.0;
        let profile_norm = profile
            .iter()
            .map(|value| (value - profile_mean).powi(2))
            .sum::<f64>()
            .sqrt();
        for root in 0..12 {
            let dot = profile
                .iter()
                .enumerate()
                .map(|(offset, weight)| {
                    (weight - profile_mean) * (chroma[(root + offset) % 12] - mean)
                })
                .sum::<f64>();
            scores.push((
                dot / (chroma_norm * profile_norm),
                MusicalKey((mode * 12 + root) as u8),
            ));
        }
    }
    scores.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    (scores[0].0 >= 0.62 && scores[0].0 - scores[1].0 >= 0.045).then_some(scores[0].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camelot_neighbors_wrap_and_include_relative_keys() {
        let c = MusicalKey::from_code(0).unwrap();
        assert_eq!(c.to_string(), "8B");
        assert!(c.compatible_with(MusicalKey(21)));
        assert!(c.compatible_with(MusicalKey(7)));
        assert!(c.compatible_with(MusicalKey(5)));
        assert!(!c.compatible_with(MusicalKey(6)));
        assert!(MusicalKey(4).compatible_with(MusicalKey(11)));
    }

    #[test]
    fn transpose_and_match_use_semitones_within_the_original_mode() {
        let key = |code| MusicalKey::from_code(code).unwrap();
        assert_eq!(key(0).transposed(-1), key(11));
        assert_eq!(key(23).transposed(2), key(13));
        assert_eq!(key(11).shift_to_match(key(0)), 1);
        assert_eq!(key(0).shift_to_match(key(11)), -1);
        assert_eq!(key(0).shift_to_match(key(21)), 0);
        assert_eq!(key(21).shift_to_match(key(2)), 2);
        assert_eq!(key(21).transposed(2).to_string(), "10A");
    }

    #[test]
    fn key_detection_recognizes_a_progression_and_rejects_silence() {
        let rate = 11_025;
        let chords: [[i32; 3]; 5] = [
            [48, 52, 55],
            [53, 57, 60],
            [55, 59, 62],
            [48, 52, 55],
            [48, 52, 55],
        ];
        let samples = (0..rate * 10).map(|frame| {
            let time = f64::from(frame) / f64::from(rate);
            chords[frame as usize / (rate as usize * 2)]
                .iter()
                .enumerate()
                .map(|(index, &note)| {
                    let hz = 440.0 * 2.0_f64.powf(f64::from(note - 69) / 12.0);
                    (std::f64::consts::TAU * hz * time).sin() as f32 * [0.35, 0.23, 0.24][index]
                })
                .sum::<f32>()
        });
        assert_eq!(detect_key(samples, 1, rate), Some(MusicalKey(0)));
        assert_eq!(detect_key(std::iter::repeat_n(0.0, 100_000), 1, rate), None);
    }
}
