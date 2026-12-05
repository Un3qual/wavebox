use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gpui::{Bounds, Context, IntoElement, Pixels, Window, fill, point, prelude::*, px, rgb, size};

use super::{
    ACCENT, LINE, PreviewDeck, WaveRange, Waveform, header_button, paint_columns,
    style::ControlHint,
};

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    White,
    Blue,
    Rgb,
    ThreeBand,
}

impl Mode {
    fn next(self) -> Self {
        match self {
            Self::White => Self::Blue,
            Self::Blue => Self::Rgb,
            Self::Rgb => Self::ThreeBand,
            Self::ThreeBand => Self::White,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::White => "White wave",
            Self::Blue => "Blue wave",
            Self::Rgb => "RGB wave",
            Self::ThreeBand => "3-band wave",
        }
    }

    fn spectral(self) -> bool {
        matches!(self, Self::Rgb | Self::ThreeBand)
    }
}

#[derive(Default)]
pub(super) struct WaveColors {
    mode: Mode,
    spectrum: Option<Arc<SpectralWave>>,
    pending: Option<Arc<AtomicBool>>,
}

impl WaveColors {
    pub fn reset_track(&mut self) {
        self.spectrum = None;
        if let Some(pending) = self.pending.take() {
            pending.store(true, Ordering::Relaxed);
        }
    }

    pub fn appearance(&self) -> Appearance {
        Appearance {
            mode: self.mode,
            spectrum: self.spectrum.clone(),
        }
    }
}

impl Drop for WaveColors {
    fn drop(&mut self) {
        self.reset_track();
    }
}

pub(super) struct Appearance {
    mode: Mode,
    spectrum: Option<Arc<SpectralWave>>,
}

impl Appearance {
    pub fn paint(
        &self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        waveform: &Waveform,
        range: WaveRange,
        played: f32,
    ) {
        let overview = range.span == 1.0;
        if let (Mode::ThreeBand, Some(spectrum)) = (self.mode, &self.spectrum) {
            let lane_height = bounds.size.height / 3.0;
            for (index, (band, color)) in spectrum
                .0
                .iter()
                .zip([0xf1836e, 0x79cf9f, 0x70afff])
                .enumerate()
            {
                let lane = Bounds::new(
                    point(bounds.left(), bounds.top() + lane_height * index as f32),
                    size(bounds.size.width, lane_height),
                );
                if index != 0 {
                    window.paint_quad(fill(
                        Bounds::new(lane.origin, size(lane.size.width, px(1.0))),
                        rgb(LINE),
                    ));
                }
                paint_columns(window, lane, band, range, overview, |fraction| {
                    brighten(color, fraction < played)
                });
            }
            return;
        }
        window.paint_quad(fill(
            Bounds::new(
                point(bounds.left(), bounds.center().y),
                size(bounds.size.width, px(1.0)),
            ),
            rgb(LINE),
        ));
        let spectral_bin =
            range.span / f64::from((f32::from(bounds.size.width) / 3.0).ceil().max(1.0));
        paint_columns(window, bounds, waveform, range, overview, |fraction| {
            let inside = fraction < played;
            match (self.mode, &self.spectrum) {
                (Mode::Blue, _) => {
                    if inside {
                        0x8ccaff
                    } else {
                        0x4d83b8
                    }
                }
                (Mode::Rgb, Some(spectrum)) => {
                    let start = range.start + range.span * f64::from(fraction);
                    brighten(mix_rgb(spectrum.peaks(start, start + spectral_bin)), inside)
                }
                _ => {
                    if inside {
                        ACCENT
                    } else {
                        0x858589
                    }
                }
            }
        });
    }
}

fn brighten(color: u32, played: bool) -> u32 {
    if played {
        color
    } else {
        let halve = 0x00fefefe;
        ((color & halve) >> 1) + 0x00151515
    }
}

fn mix_rgb(peaks: [f32; 3]) -> u32 {
    let strongest = peaks.iter().copied().fold(0.001, f32::max);
    peaks.into_iter().fold(0, |color, peak| {
        (color << 8) | (45.0 + 210.0 * (peak / strongest).powi(2)) as u32
    })
}

struct SpectralWave([Waveform; 3]);

impl SpectralWave {
    fn analyze(samples: &[f32], channels: usize, rate: u32, canceled: &AtomicBool) -> Option<Self> {
        let chunk = (rate as usize / 160).max(1) * channels;
        let coefficients = [220.0, 2_500.0]
            .map(|frequency| 1.0 - (-std::f32::consts::TAU * frequency / rate as f32).exp());
        let mut filters = vec![[0.0; 2]; channels];
        let mut envelopes: [Vec<f32>; 3] =
            std::array::from_fn(|_| Vec::with_capacity(samples.len().div_ceil(chunk)));
        for block in samples.chunks(chunk) {
            if canceled.load(Ordering::Relaxed) {
                return None;
            }
            let mut peak = [0.0_f32; 3];
            for frame in block.chunks_exact(channels) {
                for (&sample, states) in frame.iter().zip(&mut filters) {
                    for (state, coefficient) in states.iter_mut().zip(coefficients) {
                        *state += coefficient * (sample - *state);
                    }
                    let [bass, low_and_mid] = *states;
                    let bands = [bass, low_and_mid - bass, sample - low_and_mid];
                    for (peak, sample) in peak.iter_mut().zip(bands) {
                        *peak = peak.max(sample.abs());
                    }
                }
            }
            for (envelope, peak) in envelopes.iter_mut().zip(peak) {
                envelope.push(peak);
            }
        }
        // Each envelope sample represents one block, so the existing peak pyramid
        // can cover both the full overview and the zoomed waveform.
        Some(Self(
            envelopes.map(|envelope| Waveform::new(&envelope, 1, 160)),
        ))
    }

    fn peaks(&self, start: f64, end: f64) -> [f32; 3] {
        std::array::from_fn(|i| self.0[i].peak(start, end))
    }
}

impl PreviewDeck {
    pub(super) fn prepare_wave_colors(&mut self, cx: &mut Context<Self>) {
        let colors = &mut self.wave_colors;
        if !colors.mode.spectral() || colors.spectrum.is_some() || colors.pending.is_some() {
            return;
        }
        let Some(loaded) = &self.loaded else {
            return;
        };
        let (samples, channels, rate) = loaded.audio.waveform_input();
        let cancel = Arc::new(AtomicBool::new(false));
        colors.pending = Some(cancel.clone());
        cx.spawn(async move |view, cx| {
            let work = cancel.clone();
            let spectrum = cx
                .background_executor()
                .spawn(async move { SpectralWave::analyze(&samples, channels, rate, &work) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                if deck
                    .wave_colors
                    .pending
                    .as_ref()
                    .is_some_and(|pending| Arc::ptr_eq(pending, &cancel))
                {
                    deck.wave_colors.pending = None;
                    deck.wave_colors.spectrum = spectrum.map(Arc::new);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn wave_color_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = &self.wave_colors;
        header_button("preparation-wave-color", colors.mode.label())
            .w(px(98.0))
            .px_1()
            .text_xs()
            .when(
                colors.mode.spectral() && colors.pending.is_some(),
                |button| button.opacity(0.7),
            )
            .tooltip(|_, cx| cx.new(|_| ControlHint("Change waveform colors")).into())
            .on_click(cx.listener(|deck, _, _, cx| {
                deck.wave_colors.mode = deck.wave_colors.mode.next();
                deck.prepare_wave_colors(cx);
                cx.notify();
            }))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn spectral_waveform_distinguishes_bands_with_opposite_phase_stereo() {
        let sample_rate = 48_000;
        for (expected, frequency) in [45., 1_000., 10_000.].into_iter().enumerate() {
            let samples: Vec<f32> = (0..sample_rate / 8)
                .flat_map(|frame| {
                    let sample = (std::f32::consts::TAU * frequency * frame as f32
                        / sample_rate as f32)
                        .sin();
                    [sample, -sample]
                })
                .collect();
            let bands = super::SpectralWave::analyze(&samples, 2, sample_rate, &Default::default())
                .unwrap();
            let peaks = bands.peaks(0.2, 0.8);
            assert!(
                peaks
                    .iter()
                    .enumerate()
                    .all(|(band, &peak)| band == expected || peak < peaks[expected])
            );
        }
    }
}
