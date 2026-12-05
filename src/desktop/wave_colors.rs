use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gpui::{Context, IntoElement, Window, fill, prelude::*, px, rgb};

use super::{
    LINE, PreviewDeck, WaveRange, Waveform, header_button, paint_columns, style::ControlHint,
    wave_pointer::WaveDeck, waveform::WaveArea,
};

#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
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

    pub(super) fn label(self) -> &'static str {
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

    pub fn appearance(&self, mode: Mode) -> Appearance {
        Appearance {
            mode,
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
        area: WaveArea,
        waveform: &Waveform,
        range: WaveRange,
        played: f32,
        monochrome: (u32, u32),
    ) {
        let overview = range.span == 1.0;
        if let (Mode::ThreeBand, Some(spectrum)) = (self.mode, &self.spectrum) {
            for (index, (band, color)) in spectrum
                .0
                .iter()
                .zip([0xf1836e, 0x79cf9f, 0x70afff])
                .enumerate()
            {
                let lane = area.band(index, 3);
                if index != 0 {
                    window.paint_quad(fill(
                        lane.region(px(0.0), px(0.0), lane.time_extent(), px(1.0)),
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
            area.region(
                px(0.0),
                area.cross_extent() / 2.0,
                area.time_extent(),
                px(1.0),
            ),
            rgb(LINE),
        ));
        let spectral_bin =
            range.span / f64::from((f32::from(area.time_extent()) / 3.0).ceil().max(1.0));
        paint_columns(window, area, waveform, range, overview, |fraction| {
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
                        monochrome.0
                    } else {
                        monochrome.1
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
        self.prepare_wave_colors_for(WaveDeck::Preview, cx);
    }

    pub(super) fn prepare_wave_colors_for(&mut self, deck: WaveDeck, cx: &mut Context<Self>) {
        if !self.performance.wave_color_mode().spectral() {
            return;
        }
        let source = match deck {
            WaveDeck::Preview => self
                .loaded
                .as_ref()
                .map(|loaded| (&mut self.wave_colors, &loaded.audio)),
            WaveDeck::Performance(side) => self.performance.wave_color_source(side),
        };
        let Some((colors, audio)) = source else {
            return;
        };
        if colors.spectrum.is_some() || colors.pending.is_some() {
            return;
        }
        let (samples, channels, rate) = audio.waveform_input();
        let cancel = Arc::new(AtomicBool::new(false));
        colors.pending = Some(cancel.clone());
        cx.spawn(async move |view, cx| {
            let work = cancel.clone();
            let spectrum = cx
                .background_executor()
                .spawn(async move { SpectralWave::analyze(&samples, channels, rate, &work) })
                .await;
            let _ = view.update(cx, |view, cx| {
                let colors = match deck {
                    WaveDeck::Preview => &mut view.wave_colors,
                    WaveDeck::Performance(side) => {
                        let Some((colors, _)) = view.performance.wave_color_source(side) else {
                            return;
                        };
                        colors
                    }
                };
                if colors
                    .pending
                    .as_ref()
                    .is_some_and(|pending| Arc::ptr_eq(pending, &cancel))
                {
                    colors.pending = None;
                    colors.spectrum = spectrum.map(Arc::new);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn wave_color_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.performance.wave_color_mode();
        header_button("wave-color", mode.label())
            .w(px(98.0))
            .px_1()
            .text_xs()
            .when(self.wave_colors.pending.is_some(), |button| {
                button.opacity(0.7)
            })
            .tooltip(|_, cx| cx.new(|_| ControlHint("Change waveform colors")).into())
            .on_click(cx.listener(move |deck, _, _, cx| {
                deck.set_wave_color_mode(mode.next());
                deck.prepare_wave_colors(cx);
                for side in crate::desktop::performance::Side::ALL {
                    deck.prepare_wave_colors_for(WaveDeck::Performance(side), cx);
                }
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
