use std::time::Duration;

use gpui::{Context, Div, Stateful, prelude::*};
use serde::{Deserialize, Serialize};

use crate::{GridAnchor, PositionMark};

use super::{Performance, Side};
use crate::desktop::{
    PreviewDeck, beatgrid::BeatGrid, clock, header_button, preparation::HOT_SLOTS,
    style::ControlHint,
};

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum TempoRange {
    Six,
    #[default]
    Eight,
    Ten,
    Sixteen,
    Wide,
}

impl TempoRange {
    fn limit(self) -> f32 {
        match self {
            Self::Six => 0.06,
            Self::Eight => 0.08,
            Self::Ten => 0.10,
            Self::Sixteen => 0.16,
            Self::Wide => 1.0,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Six => "±6%",
            Self::Eight => "±8%",
            Self::Ten => "±10%",
            Self::Sixteen => "±16%",
            Self::Wide => "Wide",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Six => Self::Eight,
            Self::Eight => Self::Ten,
            Self::Ten => Self::Sixteen,
            Self::Sixteen => Self::Wide,
            Self::Wide => Self::Six,
        }
    }
}

impl Performance {
    pub(super) fn tempo_limit(&self, side: Side) -> f32 {
        // Keep the current tempo representable after sync, doubles, or a narrower range.
        self.workspace.tempo_ranges[side as usize]
            .limit()
            .max(self.channels[side as usize].tempo.abs())
    }

    fn set_tempo_range(&mut self, side: Side, range: TempoRange) {
        self.workspace.tempo_ranges[side as usize] = range;
    }

    pub(super) fn hot_cue_countdown(&self, side: Side) -> Option<String> {
        let channel = &self.channels[side as usize];
        if channel.deck.transport.loop_frames().is_some() {
            return None;
        }
        let loaded = channel.deck.loaded.as_ref()?;
        let preparation = loaded.preparation.as_ref()?;
        cue_countdown(
            &preparation.marks,
            &preparation.grid,
            loaded
                .audio
                .duration_at(channel.deck.transport.frame())
                .as_micros() as i64,
            channel.deck.transport.reversing(),
            self.speed(side),
        )
    }
}

impl PreviewDeck {
    pub(super) fn tempo_range_button(&self, side: Side, cx: &mut Context<Self>) -> Stateful<Div> {
        let range = self.performance.workspace.tempo_ranges[side as usize];
        header_button("tempo-range", range.label())
            .h_6()
            .flex_none()
            .px_1()
            .text_xs()
            .tooltip(|_, cx| {
                cx.new(|_| ControlHint("Tempo range · click to change"))
                    .into()
            })
            .on_click(cx.listener(move |deck, _, _, cx| {
                deck.performance.set_tempo_range(side, range.next());
                deck.save_performance_workspace();
                cx.notify();
            }))
    }
}

fn cue_countdown(
    marks: &[PositionMark],
    grid: &[GridAnchor],
    position: i64,
    reverse: bool,
    speed: f32,
) -> Option<String> {
    let (slot, target) = marks
        .iter()
        .filter_map(|mark| {
            let slot = HOT_SLOTS.get(usize::try_from(mark.slot?).ok()?)?;
            let ahead = if reverse {
                mark.start_us < position
            } else {
                mark.start_us > position
            };
            ahead.then_some((*slot, mark.start_us))
        })
        .min_by_key(|(_, time)| time.abs_diff(position))?;
    let beats = BeatGrid(grid);
    let phase = |time: i64| {
        let time = time as f64;
        let start = beats.at_or_before(time)?;
        Some(beats.ordinal_at(time)? as f64 + (time - start) / (beats.next(time)? - start))
    };
    if let Some((start, end)) = phase(position).zip(phase(target)) {
        let distance = (end - start).abs().ceil() as u64;
        let unit = if distance == 1 { "beat" } else { "beats" };
        return Some(format!("Cue {slot} · {distance} {unit}"));
    }
    (speed > 0.0).then(|| {
        let seconds = target.abs_diff(position) as f64 / f64::from(speed) / 1_000_000.0;
        format!(
            "Cue {slot} · {}",
            clock(Duration::from_secs_f64(seconds.ceil()), false)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GridAnchor, PositionMark};

    #[test]
    fn reducing_the_selected_range_keeps_playback_speed_until_the_slider_moves() {
        let mut performance = Performance::default();
        performance.set_tempo_range(Side::A, TempoRange::Wide);
        performance.set_fader(super::super::Fader::Tempo(Side::A), 0.875);
        performance.set_tempo_range(Side::A, TempoRange::Six);
        assert_eq!(performance.speed(Side::A), 1.75);
        assert_eq!(performance.speed(Side::B), 1.0);
        performance.reset_tempo(Side::A);
        performance.set_fader(super::super::Fader::Tempo(Side::A), 1.0);
        assert!((performance.speed(Side::A) - 1.06).abs() < 1e-6);
    }

    #[test]
    fn countdown_uses_the_closest_hot_cue_in_the_direction_of_playback() {
        let marks = [
            PositionMark::hot_cue(5, 4_000_000),
            PositionMark::hot_cue(1, 500_000),
        ];
        let grid = [GridAnchor {
            start_us: 0,
            bpm: 120.0,
            meter: "4/4".into(),
            beat: 1,
        }];
        assert_eq!(
            cue_countdown(&marks, &grid, 1_250_000, false, 1.0),
            Some("Cue F · 6 beats".into())
        );
        assert_eq!(
            cue_countdown(&marks, &grid, 1_250_000, true, 1.0),
            Some("Cue B · 2 beats".into())
        );
    }
}
