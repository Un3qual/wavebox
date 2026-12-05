use std::{
    cell::Cell,
    collections::{BTreeMap, VecDeque},
    fs::File,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    Bounds, Context, IntoElement, Pixels, Window, canvas, div, fill, point, prelude::*, px, rgb,
    size,
};
use rodio::{Decoder, Source as _};

use super::PreviewDeck;
use crate::desktop::{
    ACCENT, Icon, LINE, MUTED, Media, SELECTED, TrackId, WELL, header_button, icon_button,
};

pub(in crate::desktop) const STRIP_WIDTH: f32 = 120.0;
const COLUMNS: usize = 64;
const CACHE_SIZE: usize = 128;

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Fixture(u16),
    Local(PathBuf),
}

impl Source {
    fn from_media(media: &Media) -> Option<Self> {
        match media {
            Media::Fixture(tone) => Some(Self::Fixture(*tone)),
            Media::Local(path) => Some(Self::Local(path.clone())),
            Media::Sample | Media::Unavailable { .. } => None,
        }
    }

    fn matches(&self, media: &Media) -> bool {
        match (self, media) {
            (Self::Fixture(cached), Media::Fixture(tone)) => cached == tone,
            (Self::Local(cached), Media::Local(path)) => cached == path,
            _ => false,
        }
    }

    fn read(&self) -> crate::catalog::Result<Strip> {
        match self {
            Self::Fixture(tone) => Ok(strip_peaks(
                crate::fixture::fixture_samples(*tone).map(|sample| f32::from(sample) / 32768.0),
                1024,
            )),
            Self::Local(path) => {
                let decoder = Decoder::try_from(File::open(path)?)?;
                let chunk = 1024 * usize::from(decoder.channels().get());
                Ok(strip_peaks(decoder, chunk))
            }
        }
    }
}

type Strip = Arc<[f32]>;

fn strip_peaks(samples: impl Iterator<Item = f32>, chunk_size: usize) -> Strip {
    let mut bins = Vec::new();
    let mut peak = 0.0_f32;
    let mut in_bin = 0;
    for sample in samples {
        if sample.is_finite() {
            peak = peak.max(sample.abs());
        }
        in_bin += 1;
        if in_bin == chunk_size {
            bins.push(peak);
            peak = 0.0;
            in_bin = 0;
        }
    }
    if in_bin > 0 {
        bins.push(peak);
    }
    let count = bins.len().min(COLUMNS);
    (0..count)
        .map(|i| {
            let start = i * bins.len() / count;
            let end = (i + 1) * bins.len() / count;
            bins[start..end]
                .iter()
                .copied()
                .fold(0.0_f32, f32::max)
                .min(1.0)
                .powf(0.55)
        })
        .collect()
}

#[derive(Default)]
pub(in crate::desktop) struct PreviewStrips {
    pub(in crate::desktop) open: bool,
    cache: BTreeMap<TrackId, (Source, Option<Strip>)>,
    order: VecDeque<TrackId>,
    loading: Option<gpui::Task<()>>,
}

impl PreviewStrips {
    fn insert(&mut self, id: TrackId, source: Source, strip: Option<Strip>) {
        if self.cache.insert(id, (source, strip)).is_some() {
            self.order.retain(|&existing| existing != id);
        }
        self.order.push_back(id);
        if self.order.len() > CACHE_SIZE
            && let Some(id) = self.order.pop_front()
        {
            self.cache.remove(&id);
        }
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn inline_preview_visible(&self) -> bool {
        !self.performance.active && self.library.strips.open
    }

    pub(in crate::desktop) fn inline_preview_toggle(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        header_button("track-waveform-column", "Waveform preview")
            .h_6()
            .text_xs()
            .when(self.library.strips.open, |button| button.bg(rgb(SELECTED)))
            .on_click(cx.listener(|deck, _, _, cx| {
                deck.library.strips.open = !deck.library.strips.open;
                cx.notify();
            }))
    }

    pub(in crate::desktop) fn request_inline_previews(
        &mut self,
        visible: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        if !self.inline_preview_visible() || self.library.strips.loading.is_some() {
            return;
        }
        let Some((id, source)) = visible
            .take(CACHE_SIZE)
            .filter_map(|visible| {
                let track = &self.browser.tracks[*self.browser.matches.get(visible)?];
                if self
                    .library
                    .strips
                    .cache
                    .get(&track.id)
                    .is_some_and(|(cached, _)| cached.matches(&track.media))
                {
                    return None;
                }
                Some((track.id, Source::from_media(&track.media)?))
            })
            .next()
        else {
            return;
        };
        self.library.strips.loading = Some(cx.spawn(async move |view, cx| {
            let read_source = source.clone();
            let peaks = cx
                .background_executor()
                .spawn(async move { read_source.read().ok().filter(|peaks| !peaks.is_empty()) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.strips.insert(id, source, peaks);
                deck.library.strips.loading = None;
                cx.notify();
            });
        }));
    }

    pub(in crate::desktop) fn render_inline_preview(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let generation = self.browser.generation;
        let track = &self.browser.tracks[index];
        let strip = self
            .library
            .strips
            .cache
            .get(&track.id)
            .and_then(|(source, strip)| {
                strip
                    .as_ref()
                    .filter(|_| source.matches(&track.media))
                    .cloned()
            });
        let loaded = self
            .loaded
            .as_ref()
            .filter(|loaded| loaded.track.id == track.id);
        let playing = loaded.is_some() && self.transport.is_playing();
        let progress =
            loaded.map(|loaded| self.transport.frame() as f32 / loaded.audio.frames as f32);
        let playable = matches!(track.media, Media::Fixture(_) | Media::Local(_));
        let wave_bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let target_bounds = wave_bounds.clone();

        div()
            .w(px(STRIP_WIDTH))
            .flex_none()
            .h_6()
            .pr_1()
            .flex()
            .items_center()
            .gap_1()
            .when(playable, |row| {
                row.child(
                    icon_button(
                        "preview-track-inline",
                        if playing { Icon::Pause } else { Icon::Play },
                        if playing {
                            "Pause preview"
                        } else {
                            "Play preview"
                        },
                    )
                    .size_5()
                    .flex_none()
                    .on_click(cx.listener(move |deck, _, _, cx| {
                        cx.stop_propagation();
                        deck.audition_inline(index, generation, None, cx);
                    })),
                )
                .child(
                    div()
                        .id("inline-waveform")
                        .h_4()
                        .flex_1()
                        .min_w_0()
                        .rounded_sm()
                        .overflow_hidden()
                        .bg(rgb(WELL))
                        .when_some(strip, |surface, strip| {
                            surface
                                .cursor_pointer()
                                .tooltip(|_, cx| {
                                    cx.new(|_| {
                                        crate::desktop::style::ControlHint(
                                            "Play from this position",
                                        )
                                    })
                                    .into()
                                })
                                .on_click(cx.listener(
                                    move |deck, event: &gpui::ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        let bounds = target_bounds.get();
                                        if bounds.size.width > px(0.0) {
                                            let fraction = (event.position().x - bounds.left())
                                                / bounds.size.width;
                                            deck.audition_inline(
                                                index,
                                                generation,
                                                Some(fraction),
                                                cx,
                                            );
                                        }
                                    },
                                ))
                                .child(
                                    canvas(
                                        |_, _, _| (),
                                        move |bounds, _, window, _| {
                                            wave_bounds.set(bounds);
                                            paint_strip(bounds, &strip, progress, window);
                                        },
                                    )
                                    .size_full(),
                                )
                        }),
                )
            })
    }

    fn audition_inline(
        &mut self,
        index: usize,
        generation: u64,
        fraction: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        if !self.inline_preview_visible()
            || self.editor.saving
            || self.browser.generation != generation
            || self.browser.visible_position(index).is_none()
        {
            return;
        }
        let track = &self.browser.tracks[index];
        if self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.track.id == track.id)
        {
            self.load = None;
            if let Some(fraction) = fraction {
                self.launch_inline_preview(fraction, cx);
            } else {
                self.toggle(cx);
            }
        } else {
            self.load_inline_preview(track.clone(), fraction.unwrap_or(0.0), cx);
        }
    }
}

fn paint_strip(bounds: Bounds<Pixels>, strip: &[f32], played: Option<f32>, window: &mut Window) {
    let middle = bounds.top() + bounds.size.height / 2.0;
    let width = bounds.size.width;
    let step = width / strip.len() as f32;
    window.paint_quad(fill(
        Bounds::new(point(bounds.left(), middle), size(width, px(1.0))),
        rgb(LINE),
    ));
    for (index, &peak) in strip.iter().enumerate() {
        let fraction = index as f32 / strip.len() as f32;
        let x = bounds.left() + step * index as f32;
        let height = bounds.size.height * peak;
        let color = if played.is_some_and(|played| fraction < played) {
            ACCENT
        } else {
            MUTED
        };
        window.paint_quad(fill(
            Bounds::new(
                point(x, middle - height / 2.0),
                size((step * 0.68).max(px(1.0)), height),
            ),
            rgb(color),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_peaks_keep_transients_at_their_track_position() {
        let mut samples = vec![f32::NAN; 257];
        samples[128] = -1.5;
        samples[256] = 0.85;
        let peaks = strip_peaks(samples.into_iter(), 4);
        assert_eq!(peaks.len(), 64);
        assert!(peaks[..32].iter().all(|&peak| peak == 0.0));
        assert_eq!(peaks[32], 1.0);
        assert!(peaks[33..63].iter().all(|&peak| peak == 0.0));
        assert!(peaks[63] > 0.9);
    }
}
