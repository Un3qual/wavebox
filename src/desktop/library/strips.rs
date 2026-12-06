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
    ACCENT, Icon, LINE, MUTED, Media, SELECTED, TrackId, WELL,
    artwork::{CoverSlot, artwork_thumbnail},
    audio::{OutputRoute, PreviewAudio, Transport, frame_at},
    header_button, icon_button,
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
    covers: BTreeMap<TrackId, CoverSlot>,
    cover_order: VecDeque<TrackId>,
    audition: Option<(TrackId, PreviewAudio, Transport)>,
    loading_audition: Option<gpui::Task<()>>,
    audition_error: Option<String>,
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
        self.library.strips.open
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
                if !deck.library.strips.open {
                    deck.stop_library_audition();
                }
                cx.notify();
            }))
    }

    pub(in crate::desktop) fn request_inline_previews(
        &mut self,
        visible: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        if !self.inline_preview_visible() {
            return;
        }
        for visible in visible.clone().take(CACHE_SIZE) {
            let Some(&index) = self.browser.matches.get(visible) else {
                break;
            };
            let id = self.browser.tracks[index].id;
            if !self.library.strips.covers.contains_key(&id)
                && let Some(cover) = self.request_track_artwork(id, cx)
            {
                let strips = &mut self.library.strips;
                strips.covers.insert(id, cover);
                strips.cover_order.push_back(id);
                if strips.cover_order.len() > CACHE_SIZE
                    && let Some(old) = strips.cover_order.pop_front()
                {
                    strips.covers.remove(&old);
                }
            }
        }
        if self.library.strips.loading.is_some() {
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
        let playback = if self.performance.active {
            self.library
                .strips
                .audition
                .as_ref()
                .filter(|(id, _, _)| *id == track.id)
                .map(|(_, audio, transport)| (audio, transport))
        } else {
            self.preview
                .loaded
                .as_ref()
                .filter(|loaded| loaded.track.id == track.id)
                .map(|loaded| (&loaded.audio, &self.preview.transport))
        };
        let playing = playback.is_some_and(|(_, transport)| transport.is_playing());
        let progress =
            playback.map(|(audio, transport)| transport.frame() as f32 / audio.frames as f32);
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

    pub(in crate::desktop) fn render_library_cover(&self, id: TrackId) -> impl IntoElement {
        let cover = self
            .library
            .strips
            .covers
            .get(&id)
            .and_then(|slot| slot.get())
            .and_then(|art| art.clone());
        div().w_6().flex_none().when_some(cover, |slot, cover| {
            slot.child(artwork_thumbnail(cover, 19.0))
        })
    }

    pub(in crate::desktop) fn invalidate_library_cover(&mut self, id: TrackId) {
        self.library.strips.covers.remove(&id);
        self.library
            .strips
            .cover_order
            .retain(|cached| *cached != id);
    }

    pub(in crate::desktop) fn stop_library_audition(&mut self) {
        if let Some((_, _, mut transport)) = self.library.strips.audition.take() {
            transport.park();
        }
        self.library.strips.loading_audition = None;
        self.library.strips.audition_error = None;
    }

    pub(in crate::desktop) fn library_audition_error(&self) -> Option<&str> {
        self.library.strips.audition_error.as_deref()
    }

    pub(in crate::desktop) fn tick_library_audition(&mut self) -> bool {
        self.library
            .strips
            .audition
            .as_mut()
            .is_some_and(|(_, audio, transport)| transport.tick(audio.frames))
    }

    pub(in crate::desktop) fn audition_selected_track(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.browser.selected {
            self.library.strips.open = true;
            self.audition_inline(index, self.browser.generation, None, cx);
        }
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
        if self.performance.active {
            self.audition_on_headphones(track.id, &track.media.clone(), fraction, cx);
            return;
        }
        if self
            .preview
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.track.id == track.id)
        {
            self.preview.load = None;
            if let Some(fraction) = fraction {
                self.launch_inline_preview(fraction, cx);
            } else {
                self.toggle(cx);
            }
        } else {
            self.load_inline_preview(track.clone(), fraction.unwrap_or(0.0), cx);
        }
    }

    pub(super) fn audition_on_headphones(
        &mut self,
        id: TrackId,
        media: &Media,
        fraction: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        if self.output.route() != OutputRoute::Headphones {
            self.library.strips.audition_error =
                Some("Select Master + headphones to preview during Performance".into());
            cx.notify();
            return;
        }
        if let Some((_, audio, transport)) = self
            .library
            .strips
            .audition
            .as_mut()
            .filter(|(current, _, _)| *current == id)
        {
            let result = if let Some(fraction) = fraction {
                transport.launch(
                    frame_at(fraction, audio.frames).min(audio.frames.saturating_sub(1)),
                    audio,
                    &mut self.output,
                )
            } else {
                transport.toggle(audio, &mut self.output)
            };
            self.library.strips.audition_error =
                result.err().map(|error| format!("Preview failed: {error}"));
            cx.notify();
            return;
        }
        let Some(source) = Source::from_media(media) else {
            return;
        };
        self.stop_library_audition();
        self.library.strips.loading_audition = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match source {
                        Source::Fixture(tone) => Ok(PreviewAudio::fixture(tone)),
                        Source::Local(path) => PreviewAudio::from_file(&path),
                    }
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.strips.loading_audition = None;
                if !deck.performance.active || deck.output.route() != OutputRoute::Headphones {
                    return;
                }
                let result = result.and_then(|audio| {
                    let mut transport = Transport::for_library_audition();
                    let frame = frame_at(fraction.unwrap_or_default(), audio.frames)
                        .min(audio.frames.saturating_sub(1));
                    transport.launch(frame, &audio, &mut deck.output)?;
                    deck.library.strips.audition = Some((id, audio, transport));
                    Ok(())
                });
                deck.library.strips.audition_error =
                    result.err().map(|error| format!("Preview failed: {error}"));
                cx.notify();
            });
        }));
        cx.notify();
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
