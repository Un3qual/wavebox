use gpui::{Bounds, Context, Pixels, Window, div, fill, point, prelude::*, px, rgb, rgba, size};

use crate::{CensorEffect, CensorRegion, TrackPreparation};

use super::super::{MUTED, PreviewDeck, SELECTED, WARNING, WaveRange, header_button};
use super::{SelectAfterSave, mark_x, position_label};

pub(super) struct CensorEditor {
    selected: Option<usize>,
    start: Option<i64>,
    end: Option<i64>,
    effect: CensorEffect,
}

impl Default for CensorEditor {
    fn default() -> Self {
        Self {
            selected: None,
            start: None,
            end: None,
            effect: CensorEffect::Mute,
        }
    }
}

impl CensorEditor {
    pub(super) fn new(selection: Option<(usize, CensorRegion)>) -> Self {
        selection.map_or_else(Self::default, |(index, region)| Self {
            selected: Some(index),
            start: Some(region.start_us),
            end: Some(region.end_us),
            effect: region.effect,
        })
    }

    fn region(&self) -> Option<CensorRegion> {
        Some(CensorRegion {
            start_us: self.start?,
            end_us: self.end?,
            effect: self.effect,
        })
    }
}

pub(in crate::desktop) fn paint_censor_regions(
    bounds: Bounds<Pixels>,
    regions: &[CensorRegion],
    duration_us: u128,
    range: WaveRange,
    window: &mut Window,
) {
    if duration_us == 0 || bounds.size.width <= px(2.0) {
        return;
    }
    for region in regions {
        let start = range.screen_fraction(region.start_us as f64 / duration_us as f64);
        let end = range
            .screen_fraction((region.end_us as u128).min(duration_us) as f64 / duration_us as f64);
        if start >= 1.0 || end <= 0.0 || end <= start {
            continue;
        }
        let left = mark_x(bounds, start);
        let width = (mark_x(bounds, end) - left).max(px(1.0));
        let color = match region.effect {
            CensorEffect::Mute => WARNING,
            CensorEffect::SlipReverse => 0x9c9bf4,
        };
        window.paint_quad(fill(
            Bounds::new(point(left, bounds.top()), size(width, bounds.size.height)),
            rgba((color << 8) | 0x35),
        ));
        window.paint_quad(fill(
            Bounds::new(point(left, bounds.top()), size(width, px(2.0))),
            rgb(color),
        ));
    }
}

impl PreviewDeck {
    pub(super) fn select_censor(&mut self, index: Option<usize>) {
        let selection =
            index.and_then(|index| Some((index, *self.preparation()?.censor_regions.get(index)?)));
        self.editor.censor = CensorEditor::new(selection);
    }

    fn step_censor(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(region) = self
            .preparation()
            .and_then(|prep| prep.censor_regions.get(index))
            .copied()
        else {
            return;
        };
        self.select_censor(Some(index));
        self.editor.notice = None;
        self.jump_to(region.start_us, cx);
    }

    fn mark_censor_at_playhead(&mut self, start: bool, cx: &mut Context<Self>) {
        if start {
            self.editor.censor.start = self.playhead_us();
        } else {
            self.editor.censor.end = self.playhead_us();
        }
        self.editor.notice = None;
        cx.notify();
    }

    fn save_censor(&mut self, remove: bool, cx: &mut Context<Self>) {
        let (Some(prep), Some(loaded)) = (self.preparation(), &self.loaded) else {
            return;
        };
        let mut edited = prep.clone();
        let selected = self.editor.censor.selected;
        let saved_region = if remove {
            if let Some(index) = selected.filter(|&index| index < edited.censor_regions.len()) {
                edited.censor_regions.remove(index);
            }
            None
        } else {
            let Some(region) = self.editor.censor.region() else {
                self.preparation_notice("Set both boundaries using the playhead", cx);
                return;
            };
            let audio = &loaded.audio;
            if region.start_us < 0
                || region.end_us as u128 > audio.duration_at(audio.frames).as_micros()
                || audio.frame_at_us(region.start_us) >= audio.frame_at_us(region.end_us)
            {
                self.preparation_notice("Set the start before the end within the track", cx);
                return;
            }
            if let Some(existing) = selected.and_then(|index| edited.censor_regions.get_mut(index))
            {
                *existing = region;
            } else {
                edited.censor_regions.push(region);
            }
            Some(region)
        };
        self.save_preparation(edited, SelectAfterSave::Censor(saved_region), cx);
    }

    pub(super) fn render_censor(
        &self,
        prep: &TrackPreparation,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editor = &self.editor.censor;
        let count = prep.censor_regions.len();
        let heading = match editor.selected {
            Some(index) => format!("Region {} of {count}", index + 1),
            None if count == 0 => "New region".into(),
            None => format!("New region · {count} saved"),
        };
        let next = editor.selected.map_or(0, |index| index + 1);
        let effect_button = |id, label, effect| {
            header_button(id, label)
                .when(editor.effect == effect, |button| button.bg(rgb(SELECTED)))
                .on_click(self.edit_click(cx, move |deck, cx| {
                    deck.editor.censor.effect = effect;
                    deck.editor.notice = None;
                    cx.notify();
                }))
        };
        let time_button = |id, label, value: Option<i64>, start| {
            let time = value.map_or_else(|| "—".into(), position_label);
            header_button(id, format!("{label} {time}")).on_click(
                self.edit_click(cx, move |deck, cx| deck.mark_censor_at_playhead(start, cx)),
            )
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when_some(
                        editor.selected.and_then(|index| index.checked_sub(1)),
                        |row, previous| {
                            row.child(header_button("censor-previous", "‹").on_click(
                                self.edit_click(cx, move |deck, cx| deck.step_censor(previous, cx)),
                            ))
                        },
                    )
                    .when(next < count, |row| {
                        row.child(header_button("censor-next", "›").on_click(
                            self.edit_click(cx, move |deck, cx| deck.step_censor(next, cx)),
                        ))
                    })
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(heading),
                    )
                    .when(editor.selected.is_some(), |row| {
                        row.child(header_button("censor-new", "New region").on_click(
                            self.edit_click(cx, |deck, cx| {
                                deck.select_censor(None);
                                deck.editor.notice = None;
                                cx.notify();
                            }),
                        ))
                        .child(
                            header_button("censor-delete", "Delete").on_click(
                                self.edit_click(cx, |deck, cx| deck.save_censor(true, cx)),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(effect_button("censor-mute", "Mute", CensorEffect::Mute))
                    .child(effect_button(
                        "censor-slip-reverse",
                        "Slip Reverse",
                        CensorEffect::SlipReverse,
                    ))
                    .child(time_button(
                        "censor-set-start",
                        "Set start",
                        editor.start,
                        true,
                    ))
                    .child(time_button("censor-set-end", "Set end", editor.end, false))
                    .when_some(
                        editor
                            .selected
                            .and_then(|index| prep.censor_regions.get(index)),
                        |row, region| {
                            let start = region.start_us;
                            row.child(
                                header_button("censor-jump-start", "Jump to start").on_click(
                                    self.edit_click(cx, move |deck, cx| deck.jump_to(start, cx)),
                                ),
                            )
                        },
                    )
                    .child(
                        header_button("censor-save", "Save region")
                            .on_click(self.edit_click(cx, |deck, cx| deck.save_censor(false, cx))),
                    ),
            )
    }
}
