use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui::{
    Bounds, Context, Div, IntoElement, Pixels, Stateful, Window, canvas, div, fill, prelude::*, px,
    rgb,
};

use super::{
    LINE, LoadedTrack, PreviewDeck, SELECTED, WELL, WaveRange, Waveform, audio::Transport,
    header_button, preparation::paint_marks, style::ControlHint, wave_pointer::WaveDeck,
    waveform::WaveArea,
};

const BLUE: u32 = 0x579ff5;
const THREE_BAND: [u32; 3] = [0x387ddd, 0xf0a951, 0xf5efe2];

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    #[default]
    #[serde(alias = "white")]
    Blue,
    Rgb,
    ThreeBand,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Blue => "Blue",
            Self::Rgb => "RGB",
            Self::ThreeBand => "3 Band",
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

#[derive(Clone, Copy)]
pub(super) enum WaveView {
    Detail,
    Overview { position: f64 },
}

impl Appearance {
    pub fn paint(
        &self,
        window: &mut Window,
        area: WaveArea,
        waveform: &Waveform,
        range: WaveRange,
        view: WaveView,
    ) {
        let width = area.time_extent();
        let depth = area.cross_extent();
        if width <= px(0.0) || depth <= px(1.0) {
            return;
        }
        let entire_track = matches!(view, WaveView::Overview { .. });
        let columns = (f32::from(width) / 1.5).ceil() as usize;
        let columns = if entire_track {
            columns.min(waveform.overview_columns())
        } else {
            columns
        };
        let baseline = if entire_track {
            depth - px(2.0)
        } else {
            depth / 2.0
        };
        window.paint_quad(fill(
            area.region(px(0.0), baseline, width, px(1.0)),
            rgb(LINE),
        ));

        for column in 0..columns {
            let fraction = column as f64 / columns as f64;
            let end = (column + 1) as f64 / columns as f64;
            let left = width * fraction as f32;
            let column_width = width * end as f32 - left;
            let sample = |wave: &Waveform| {
                if entire_track {
                    wave.overview_peak(column, columns)
                } else {
                    wave.peak(
                        range.start + range.span * fraction,
                        range.start + range.span * end,
                    )
                }
            };
            let ahead = matches!(view, WaveView::Overview { position } if fraction >= position);
            let mut draw = |amplitude: f32, color: u32| {
                let height = if entire_track {
                    (depth - px(4.0)) * amplitude
                } else {
                    depth * (0.88 * amplitude)
                };
                if height >= px(0.65) {
                    let top = baseline - if entire_track { height } else { height / 2.0 };
                    window.paint_quad(fill(
                        area.region(left, top, column_width, height),
                        rgb(progress_color(color, ahead)),
                    ));
                }
            };
            match (self.mode, self.spectrum.as_deref()) {
                (Mode::ThreeBand, Some(spectrum)) => {
                    for (height, color) in band_layers(spectrum.0.each_ref().map(sample)) {
                        draw(height, color);
                    }
                }
                (Mode::Rgb, Some(spectrum)) => {
                    draw(sample(waveform), mix_rgb(spectrum.0.each_ref().map(sample)))
                }
                _ => draw(sample(waveform), BLUE),
            }
        }
    }
}

fn band_layers(peaks: [f32; 3]) -> [(f32, u32); 3] {
    let mut layers = std::array::from_fn(|index| (peaks[index], THREE_BAND[index]));
    // Paint the widest silhouette first so a narrower band stays visible inside it.
    layers.sort_by(|left, right| right.0.total_cmp(&left.0));
    layers
}

fn progress_color(color: u32, ahead: bool) -> u32 {
    if ahead {
        ((color & 0x00fefefe) >> 1) + ((color & 0x00fcfcfc) >> 2)
    } else {
        color
    }
}

pub(super) fn paint_playhead(window: &mut Window, area: WaveArea, position: f64) {
    let cursor = area.mark(position);
    window.paint_quad(fill(
        area.region(
            (cursor - px(1.0)).max(px(0.0)),
            px(0.0),
            px(3.0),
            area.cross_extent(),
        ),
        rgb(WELL),
    ));
    window.paint_quad(fill(
        area.region(cursor, px(0.0), px(1.0), area.cross_extent()),
        rgb(0xf6f6fc),
    ));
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

    #[cfg(test)]
    fn peaks(&self, start: f64, end: f64) -> [f32; 3] {
        std::array::from_fn(|i| self.0[i].peak(start, end))
    }
}

impl PreviewDeck {
    pub(super) fn full_track_waveform(
        &self,
        deck: WaveDeck,
        loaded: Option<&LoadedTrack>,
        transport: &Transport,
        colors: &WaveColors,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let id = match deck {
            WaveDeck::Preview => 0,
            WaveDeck::Performance(side) => side as usize + 1,
        };
        let bar = div()
            .id(("full-track-waveform", id))
            .h(px(22.0))
            .w_full()
            .flex_none()
            .rounded_sm()
            .overflow_hidden()
            .bg(rgb(WELL));
        let Some(loaded) = loaded.filter(|loaded| loaded.audio.frames > 0) else {
            return bar;
        };
        let waveform = loaded.audio.waveform.clone();
        let duration = loaded.audio.duration_at(loaded.audio.frames).as_micros();
        let position = transport.frame() as f64 / loaded.audio.frames as f64;
        let preparation = loaded.preparation.clone();
        let active_loop = transport.loop_frames().map(|frames| {
            (
                frames.start as f64 / loaded.audio.frames as f64,
                frames.end as f64 / loaded.audio.frames as f64,
            )
        });
        let appearance = colors.appearance(self.performance.wave_color_mode());
        let hit_bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let paint_bounds = hit_bounds.clone();
        bar.cursor_pointer()
            .tooltip(|_, cx| {
                cx.new(|_| ControlHint("Full track waveform · click to seek"))
                    .into()
            })
            .on_click(cx.listener(move |view, event: &gpui::ClickEvent, _, cx| {
                let bounds = hit_bounds.get();
                if bounds.size.width > px(0.0) && bounds.contains(&event.position()) {
                    let fraction = (event.position().x - bounds.left()) / bounds.size.width;
                    match deck {
                        WaveDeck::Preview => view.seek(fraction, cx),
                        WaveDeck::Performance(side) => view.seek_deck_overview(side, fraction, cx),
                    }
                }
            }))
            .child(
                canvas(
                    move |bounds, _, _| paint_bounds.set(bounds),
                    move |bounds, _, window, _| {
                        let area = WaveArea::from(bounds);
                        let range = WaveRange::default();
                        appearance.paint(
                            window,
                            area,
                            &waveform,
                            range,
                            WaveView::Overview { position },
                        );
                        let marks = preparation
                            .as_deref()
                            .map_or(&[][..], |prep| prep.marks.as_slice());
                        paint_marks(area, marks, duration, range, active_loop, window);
                        paint_playhead(window, area, position);
                    },
                )
                .size_full(),
            )
    }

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

    pub(super) fn wave_color_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.performance.wave_color_mode();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .rounded_md()
            .bg(rgb(WELL))
            .children([Mode::Blue, Mode::Rgb, Mode::ThreeBand].map(|mode| {
                header_button(("wave-color", mode as usize), mode.label())
                    .h_6()
                    .px_1p5()
                    .text_xs()
                    .when(mode == selected, |button| button.bg(rgb(SELECTED)))
                    .tooltip(|_, cx| cx.new(|_| ControlHint("Waveform color")).into())
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        if deck.performance.wave_color_mode() == mode {
                            return;
                        }
                        deck.set_wave_color_mode(mode);
                        deck.prepare_wave_colors(cx);
                        for side in crate::desktop::performance::Side::ALL {
                            deck.prepare_wave_colors_for(WaveDeck::Performance(side), cx);
                        }
                        cx.notify();
                    }))
            }))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_white_preference_opens_as_blue_and_writes_the_current_mode() {
        let previous: super::Mode = serde_json::from_str("\"white\"").unwrap();
        assert_eq!(serde_json::to_string(&previous).unwrap(), "\"blue\"");
        assert_eq!(
            serde_json::to_string(&super::Mode::default()).unwrap(),
            "\"blue\""
        );
    }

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
