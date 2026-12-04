use gpui::{Context, div, prelude::*, px, rgb};

use crate::GridAnchor;

use super::{Channel, Side, marks::loop_button};
use crate::desktop::{
    Icon, LoadedTrack, MUTED, PreviewDeck, SELECTED,
    audio::{LoopFrames, PreviewAudio},
    beatgrid::BeatGrid,
    header_button,
    wave_pointer::WaveDeck,
};

const BEAT_COUNTS: [(i32, &str); 6] = [
    (1, "1"),
    (2, "2"),
    (4, "4"),
    (8, "8"),
    (16, "16"),
    (32, "32"),
];

fn grid(loaded: &LoadedTrack) -> &[GridAnchor] {
    loaded.preparation.as_ref().map_or(&[], |prep| &prep.grid)
}

fn time_at(audio: &PreviewAudio, frame: usize) -> f64 {
    audio.duration_at(frame).as_secs_f64() * 1_000_000.0
}

fn frame_at(audio: &PreviewAudio, time: f64) -> Option<usize> {
    (0.0..=time_at(audio, audio.frames))
        .contains(&time)
        .then(|| audio.frame_at_us(time.round() as i64))
}

fn grid_time_at(audio: &PreviewAudio, grid: &BeatGrid<'_>, frame: usize) -> f64 {
    let time = time_at(audio, frame);
    // Keep the grid's exact time when a beat and a tempo change share a frame.
    grid.at_or_before(time + time_at(audio, 1) / 2.0 + 0.5)
        .filter(|&beat| frame_at(audio, beat) == Some(frame))
        .unwrap_or(time)
}

fn beat_loop(channel: &Channel, loaded: &LoadedTrack) -> Option<LoopFrames> {
    let audio = &loaded.audio;
    let grid = BeatGrid(grid(loaded));
    let frame = channel.transport.frame();
    let start = if channel.quantize {
        let beat = grid.at_or_before(grid_time_at(audio, &grid, frame))?;
        if beat < 0.0 { grid.next(beat)? } else { beat }
    } else {
        time_at(audio, frame)
    };
    let end = grid.offset(start, channel.beat_count, channel.quantize)?;
    LoopFrames::new(frame_at(audio, start)?, frame_at(audio, end)?, audio.frames)
}

fn jump_target(
    channel: &Channel,
    loaded: &LoadedTrack,
    direction: i32,
) -> Option<(usize, Option<LoopFrames>)> {
    let audio = &loaded.audio;
    let grid = BeatGrid(grid(loaded));
    let frame = channel.transport.frame();
    let count = direction * channel.beat_count;
    let quantize = channel.quantize && !channel.transport.is_synced();
    let project = |frame, snap| {
        frame_at(
            audio,
            grid.offset(grid_time_at(audio, &grid, frame), count, snap)?,
        )
    };
    if let Some(range) = channel.transport.loop_frames() {
        let shifted = LoopFrames::new(
            project(range.start, false)?,
            project(range.end, false)?,
            audio.frames,
        )?;
        let frame = frame.clamp(range.start, range.end - 1);
        let snapped = project(frame, quantize).and_then(|target| {
            if target < shifted.start {
                frame_at(audio, grid.next(grid_time_at(audio, &grid, target))?)
            } else {
                Some(target)
            }
        });
        let target = snapped
            .filter(|&target| (shifted.start..shifted.end).contains(&target))
            .or_else(|| {
                project(frame, false).map(|target| target.clamp(shifted.start, shifted.end - 1))
            })?;
        return Some((target, Some(shifted)));
    }

    let target = project(frame, quantize)?;
    (target < audio.frames).then_some((target, None))
}

#[derive(Clone, Copy)]
enum BeatAction {
    Loop,
    Jump(i32),
}

impl PreviewDeck {
    fn apply_beat_action(&mut self, side: Side, action: BeatAction, cx: &mut Context<Self>) {
        if !self.performance.active || self.performance.channels[side as usize].load.is_some() {
            return;
        }
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.target = side;
        let channel = &mut self.performance.channels[side as usize];
        let Some(loaded) = &channel.loaded else {
            return;
        };
        let result = match action {
            BeatAction::Loop => beat_loop(channel, loaded).map(|range| {
                channel
                    .transport
                    .engage_loop(range, &loaded.audio, &mut self.output)
            }),
            BeatAction::Jump(direction) => {
                jump_target(channel, loaded, direction).map(|(frame, range)| {
                    channel
                        .transport
                        .beat_jump(frame, range, &loaded.audio, &mut self.output)
                })
            }
        };
        channel.error = match result {
            Some(Ok(())) => {
                self.performance.output_error = None;
                None
            }
            Some(Err(error)) => Some(format!("Could not move deck: {error}")),
            None => Some("Beat range is outside the track".into()),
        };
        cx.notify();
    }

    pub(super) fn exit_performance_loop(&mut self, side: Side, cx: &mut Context<Self>) {
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.target = side;
        let channel = &mut self.performance.channels[side as usize];
        let transport = &mut channel.transport;
        if transport.cancel_loop_exit() {
            cx.notify();
            return;
        }
        if channel.quantize
            && let Some(range) = transport.loop_frames()
            && let Some(loaded) = &channel.loaded
            && let Some(beat) = {
                let grid = BeatGrid(grid(loaded));
                grid.next(grid_time_at(&loaded.audio, &grid, transport.frame()))
            }
            && transport
                .queue_loop_exit(loaded.audio.frame_at_us(beat.round() as i64).min(range.end))
        {
            cx.notify();
            return;
        }
        transport.exit_loop();
        cx.notify();
    }

    pub(super) fn render_beat_controls(
        &self,
        side: Side,
        loaded: &LoadedTrack,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let has_grid = !grid(loaded).is_empty();
        let ready = has_grid && channel.load.is_none();
        let active = channel.transport.loop_frames().is_some();
        let exit_pending = channel.transport.loop_exit_pending();
        let mut counts = div().flex().items_center().gap_1();
        if has_grid {
            for (count, label) in BEAT_COUNTS {
                counts = counts.child(
                    header_button(label, label)
                        .h_6()
                        .w(px(20.0))
                        .px_0()
                        .text_xs()
                        .when(channel.beat_count == count, |button| {
                            button.bg(rgb(SELECTED))
                        })
                        .on_click(cx.listener(move |deck, _, window, cx| {
                            deck.table_focus.focus(window);
                            deck.performance.target = side;
                            deck.performance.channels[side as usize].beat_count = count;
                            cx.notify();
                        })),
                );
            }
        } else {
            counts = counts.child(div().text_xs().text_color(rgb(MUTED)).child("No beatgrid"));
        }
        let quantize = header_button("quantize", "Quantize")
            .h_6()
            .px_1()
            .text_xs()
            .when(channel.quantize, |button| button.bg(rgb(SELECTED)))
            .on_click(cx.listener(move |deck, _, window, cx| {
                deck.table_focus.focus(window);
                deck.performance.target = side;
                let channel = &mut deck.performance.channels[side as usize];
                channel.quantize = !channel.quantize;
                if !channel.quantize {
                    channel.transport.cancel_loop_exit();
                }
                cx.notify();
            }));
        let mut commands = div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().text_xs().text_color(rgb(MUTED)).child("Jump"));
        for (id, icon, label, action) in [
            (
                "beat-back",
                Icon::Previous,
                "Jump backward by selected beats",
                BeatAction::Jump(-1),
            ),
            (
                "beat-forward",
                Icon::Next,
                "Jump forward by selected beats",
                BeatAction::Jump(1),
            ),
            (
                "beat-loop",
                Icon::Loop,
                "Loop the selected number of beats",
                BeatAction::Loop,
            ),
        ] {
            if matches!(action, BeatAction::Loop) {
                commands =
                    commands.child(div().ml_2().text_xs().text_color(rgb(MUTED)).child("Loop"));
            }
            commands = commands.child(
                loop_button(
                    id,
                    icon,
                    label,
                    ready,
                    cx.listener(move |deck, _, window, cx| {
                        deck.table_focus.focus(window);
                        deck.apply_beat_action(side, action, cx);
                    }),
                )
                .w_6(),
            );
        }
        let commands = commands.child(
            loop_button(
                "perf-exit-loop",
                Icon::ExitLoop,
                if exit_pending {
                    "Cancel queued loop exit"
                } else {
                    "Exit loop"
                },
                active,
                cx.listener(move |deck, _, window, cx| {
                    deck.table_focus.focus(window);
                    deck.exit_performance_loop(side, cx);
                }),
            )
            .w_6()
            .when(active, |button| button.bg(rgb(SELECTED)))
            .when(exit_pending, |button| {
                button.border_1().border_color(rgb(MUTED))
            }),
        );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(counts)
                    .child(quantize),
            )
            .child(commands)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::{
        TrackPreparation,
        desktop::{TrackRow, audio::AudioOutput},
        fixture::FIXTURE_TRACKS,
    };

    use super::*;

    #[test]
    fn shifting_a_loop_keeps_its_length_when_an_anchor_rounds_down() {
        let loaded = LoadedTrack {
            track: TrackRow::fixture(FIXTURE_TRACKS[0]),
            audio: PreviewAudio::fixture(110),
            preparation: Some(Arc::new(TrackPreparation {
                grid: vec![
                    GridAnchor {
                        start_us: 0,
                        bpm: 120.0,
                        meter: "4/4".into(),
                        beat: 1,
                    },
                    GridAnchor {
                        start_us: 1_000_010,
                        bpm: 60.0,
                        meter: "4/4".into(),
                        beat: 1,
                    },
                ],
                ..TrackPreparation::default()
            })),
        };
        let mut channel = Channel::default();
        let audio = &loaded.audio;
        let mut output = AudioOutput::default();
        channel
            .transport
            .beat_jump(audio.frame_at_us(1_250_000), None, audio, &mut output)
            .unwrap();
        let range = beat_loop(&channel, &loaded).unwrap();
        assert_eq!(range.start, audio.frame_at_us(1_000_000));
        assert_eq!(range.end, audio.frame_at_us(5_000_010));

        channel
            .transport
            .beat_jump(
                audio.frame_at_us(1_250_000),
                Some(range),
                audio,
                &mut output,
            )
            .unwrap();
        channel.beat_count = 1;
        let (position, shifted) = jump_target(&channel, &loaded, 1).unwrap();
        let shifted = shifted.unwrap();
        assert_eq!(shifted.start, audio.frame_at_us(2_000_010));
        assert_eq!(shifted.end, audio.frame_at_us(6_000_010));
        assert_eq!(position, shifted.start);
    }
}
