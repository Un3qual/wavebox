use std::{
    cell::Cell,
    collections::{BTreeMap, VecDeque},
    fs::File,
    ops::Range,
    path::{Path, PathBuf},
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
    ACCENT, Icon, LINE, LoadedTrack, MUTED, Media, SELECTED, TrackId, TrackPane, TrackRow, WELL,
    artwork::artwork_thumbnail, audio::OutputRoute, header_button, icon_button,
    track_update::PendingLoad,
};

pub(in crate::desktop) const STRIP_WIDTH: f32 = 120.0;
const COLUMNS: usize = 64;
const CACHE_SIZE: usize = 128;

fn read_strip(path: &Path) -> crate::catalog::Result<Strip> {
    let decoder = Decoder::try_from(File::open(path)?)?;
    let chunk = 1024 * usize::from(decoder.channels().get());
    Ok(strip_peaks(decoder, chunk))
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
    cache: BTreeMap<TrackId, (PathBuf, Option<Strip>)>,
    order: VecDeque<TrackId>,
    loading: Option<gpui::Task<()>>,
}

impl PreviewStrips {
    fn insert(&mut self, id: TrackId, source: PathBuf, strip: Option<Strip>) {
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
            let Some(&index) = self.main.browser.matches.get(visible) else {
                break;
            };
            self.request_track_artwork(self.main.browser.tracks[index].id, cx);
        }
        if self.library.strips.loading.is_some() {
            return;
        }
        let Some((id, source)) = visible
            .take(CACHE_SIZE)
            .filter_map(|visible| {
                let track = &self.main.browser.tracks[*self.main.browser.matches.get(visible)?];
                let Media::Local(path) = &track.media else {
                    return None;
                };
                let cached = self.library.strips.cache.get(&track.id);
                cached
                    .is_none_or(|(cached, _)| cached != path)
                    .then(|| (track.id, path.clone()))
            })
            .next()
        else {
            return;
        };
        self.library.strips.loading = Some(cx.spawn(async move |view, cx| {
            let read_source = source.clone();
            let peaks = cx
                .background_executor()
                .spawn(async move {
                    read_strip(&read_source)
                        .ok()
                        .filter(|peaks| !peaks.is_empty())
                })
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
        let generation = self.main.browser.generation;
        let track = &self.main.browser.tracks[index];
        let strip = self
            .library
            .strips
            .cache
            .get(&track.id)
            .and_then(|(source, strip)| {
                strip
                    .as_ref()
                    .filter(|_| matches!(&track.media, Media::Local(path) if path == source))
                    .cloned()
            });
        let deck = if self.performance.active {
            &self.library_audition
        } else {
            &self.preview
        };
        let playback = deck
            .loaded
            .as_ref()
            .filter(|loaded| loaded.track.id == track.id)
            .map(|loaded| (&loaded.audio, &deck.transport));
        let playing = playback.is_some_and(|(_, transport)| transport.is_playing());
        let progress =
            playback.map(|(audio, transport)| transport.frame() as f32 / audio.frames as f32);
        let playable = matches!(track.media, Media::Local(_));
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
        div()
            .w_6()
            .flex_none()
            .when_some(self.track_artwork(id), |slot, cover| {
                slot.child(artwork_thumbnail(cover, 19.0))
            })
    }

    pub(in crate::desktop) fn stop_library_audition(&mut self) {
        self.library_audition.transport.park();
        self.library_audition.load = None;
        self.library_audition.loaded = None;
        self.library_audition.error = None;
    }

    pub(in crate::desktop) fn audition_selected_track(
        &mut self,
        pane: TrackPane,
        cx: &mut Context<Self>,
    ) {
        let browser = &self.pane(pane).browser;
        let Some(index) = browser.selected else {
            return;
        };
        match pane {
            TrackPane::Main => {
                self.library.strips.open = true;
                self.audition_inline(index, self.main.browser.generation, None, cx);
            }
            TrackPane::Split => {
                if let Some(track) = browser.tracks.get(index).cloned() {
                    self.audition_track(track, None, cx);
                }
            }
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
            || self.main.browser.generation != generation
            || self.main.browser.visible_position(index).is_none()
        {
            return;
        }
        self.audition_track(self.main.browser.tracks[index].clone(), fraction, cx);
    }

    fn audition_track(&mut self, track: TrackRow, fraction: Option<f32>, cx: &mut Context<Self>) {
        if self.performance.active {
            self.audition_on_headphones(track, fraction, cx);
        } else if self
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
            self.load_inline_preview(track, fraction.unwrap_or_default(), cx);
        }
    }

    fn audition_on_headphones(
        &mut self,
        track: TrackRow,
        fraction: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        if self.output.route() != OutputRoute::Headphones {
            self.library_audition.error =
                Some("Select Master + headphones to preview during Performance".into());
        } else if self
            .library_audition
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.track.id == track.id)
        {
            self.library_audition
                .play(&mut self.output, fraction, "Preview");
        } else if matches!(track.media, Media::Local(_)) {
            self.stop_library_audition();
            self.library_audition.load = Some(PendingLoad::spawn(
                cx,
                track.id,
                move || {
                    track.decode_audio().map(|audio| LoadedTrack {
                        track,
                        audio,
                        preparation: None,
                    })
                },
                |deck| Some(&mut deck.library_audition.load),
                move |deck, _, result, _| {
                    if deck.performance.active && deck.output.route() == OutputRoute::Headphones {
                        let audition = &mut deck.library_audition;
                        match result {
                            Ok(loaded) => {
                                audition.install(loaded);
                                audition.play(
                                    &mut deck.output,
                                    Some(fraction.unwrap_or_default()),
                                    "Preview",
                                );
                                if audition.error.is_some() {
                                    audition.loaded = None;
                                }
                            }
                            Err(error) => audition.error = Some(format!("Preview failed: {error}")),
                        }
                    }
                },
            ));
        } else {
            return;
        }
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
