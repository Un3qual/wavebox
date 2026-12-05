use gpui::{Context, div, prelude::*, px, rgb};

use crate::GridAnchor;

use super::{Channel, Side, marks::loop_button};
use crate::desktop::{
    Icon, LoadedTrack, MUTED, PreviewDeck, SELECTED,
    audio::{AudioOutput, LoopFrames, PreviewAudio},
    beatgrid::BeatGrid,
    header_button,
    style::ControlHint,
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

pub(super) fn grid(loaded: &LoadedTrack) -> &[GridAnchor] {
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

pub(super) fn slicer_ranges(loaded: &LoadedTrack, frame: usize) -> [Option<LoopFrames>; 8] {
    let audio = &loaded.audio;
    let grid = BeatGrid(grid(loaded));
    let mut next = grid.phrase_start(grid_time_at(audio, &grid, frame), 8);
    std::array::from_fn(|_| {
        let start = next?;
        let end = grid.next(start)?;
        next = Some(end);
        LoopFrames::new(frame_at(audio, start)?, frame_at(audio, end)?, audio.frames)
    })
}

fn beat_loop(channel: &Channel, loaded: &LoadedTrack, count: i32) -> Option<LoopFrames> {
    let audio = &loaded.audio;
    let grid = BeatGrid(grid(loaded));
    let frame = channel.transport.frame();
    let start = if channel.quantize {
        let beat = grid.at_or_before(grid_time_at(audio, &grid, frame))?;
        if beat < 0.0 { grid.next(beat)? } else { beat }
    } else {
        time_at(audio, frame)
    };
    let end = grid.offset(start, count, channel.quantize)?;
    LoopFrames::new(frame_at(audio, start)?, frame_at(audio, end)?, audio.frames)
}

fn jump_target(
    channel: &Channel,
    loaded: &LoadedTrack,
    count: i32,
) -> Option<(usize, Option<LoopFrames>)> {
    let audio = &loaded.audio;
    let grid = BeatGrid(grid(loaded));
    let frame = channel.transport.frame();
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum BeatAction {
    Loop(i32),
    Jump(i32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::desktop) enum ManualLoopAction {
    In,
    Out,
    Reloop,
}

impl ManualLoopAction {
    fn enabled(self, channel: &Channel) -> bool {
        channel.load.is_none()
            && match self {
                Self::In => true,
                Self::Out => channel.manual_loop_in.is_some(),
                Self::Reloop => channel.transport.can_reloop(),
            }
    }
}

impl super::Performance {
    fn linked_jump_targets(
        &self,
        side: Side,
        peer: Side,
        count: i32,
    ) -> Option<[(usize, Option<LoopFrames>); 2]> {
        let target = |side: Side| {
            let channel = &self.channels[side as usize];
            jump_target(channel, channel.loaded.as_ref()?, count)
        };
        Some([target(side)?, target(peer)?])
    }
}

impl Channel {
    fn apply_beat_action(
        &mut self,
        action: BeatAction,
        output: &mut AudioOutput,
    ) -> Result<(), String> {
        let Some(loaded) = self.loaded.as_ref().filter(|_| self.load.is_none()) else {
            return Ok(());
        };
        let result = match action {
            BeatAction::Loop(count) => beat_loop(self, loaded, count)
                .map(|range| self.transport.engage_loop(range, &loaded.audio, output)),
            BeatAction::Jump(count) => jump_target(self, loaded, count).map(|(frame, range)| {
                self.transport
                    .beat_jump(frame, range, &loaded.audio, output)
            }),
        };
        result
            .ok_or("Beat range is outside the track")?
            .map_err(|error| format!("Could not move deck: {error}"))
    }

    fn apply_manual_loop(
        &mut self,
        action: ManualLoopAction,
        output: &mut AudioOutput,
    ) -> Result<(), String> {
        let Some(loaded) = self.loaded.as_ref().filter(|_| self.load.is_none()) else {
            return Ok(());
        };
        let audio = &loaded.audio;
        let frame = self.transport.frame();
        match action {
            ManualLoopAction::In => {
                if frame >= audio.frames {
                    return Err("Move the playhead before the end to set Loop In".into());
                }
                self.manual_loop_in = Some(frame);
                Ok(())
            }
            ManualLoopAction::Out => {
                let start = self.manual_loop_in.ok_or("Set Loop In first")?;
                let range = LoopFrames::new(start, frame, audio.frames)
                    .ok_or("Set Loop Out after Loop In")?;
                self.transport
                    .engage_loop_from_start(range, audio, output)
                    .map_err(|error| format!("Could not engage manual loop: {error}"))?;
                self.manual_loop_in = None;
                Ok(())
            }
            ManualLoopAction::Reloop => self
                .transport
                .reloop(audio, output)
                .map_err(|error| format!("Could not reloop: {error}")),
        }
    }
}

impl PreviewDeck {
    pub(super) fn apply_manual_loop(
        &mut self,
        side: Side,
        action: ManualLoopAction,
        cx: &mut Context<Self>,
    ) {
        let channel = &self.performance.channels[side as usize];
        if !self.performance.active
            || !self.performance.layout.enables(side)
            || channel.loaded.is_none()
            || !action.enabled(channel)
        {
            return;
        }
        self.performance.handoff_automix();
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.target = side;
        let channel = &mut self.performance.channels[side as usize];
        channel.error = channel.apply_manual_loop(action, &mut self.output).err();
        if channel.error.is_none() && !matches!(action, ManualLoopAction::In) {
            self.performance.output_error = None;
        }
        cx.notify();
    }

    pub(super) fn apply_beat_action(
        &mut self,
        side: Side,
        action: BeatAction,
        cx: &mut Context<Self>,
    ) {
        let channel = &self.performance.channels[side as usize];
        if !self.performance.active
            || !self.performance.layout.enables(side)
            || channel.load.is_some()
            || channel.loaded.is_none()
        {
            return;
        }
        self.performance.handoff_automix();
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.select_deck(side);
        if let BeatAction::Jump(count) = action
            && let Some(peer) = self.performance.dual_linked_peer(side)
        {
            self.finish_wave_for(WaveDeck::Performance(peer));
            if let Some(targets) = self.performance.linked_jump_targets(side, peer, count) {
                for (side, (frame, range)) in [side, peer].into_iter().zip(targets) {
                    let channel = &mut self.performance.channels[side as usize];
                    if let Some(loaded) = &channel.loaded {
                        channel.error = channel
                            .transport
                            .beat_jump(frame, range, &loaded.audio, &mut self.output)
                            .err()
                            .map(|error| format!("Could not move deck: {error}"));
                    }
                }
            } else {
                self.performance.channels[side as usize].error =
                    Some("Beat Jump needs an in-range beat on both decks".into());
            }
        } else {
            let channel = &mut self.performance.channels[side as usize];
            channel.error = channel.apply_beat_action(action, &mut self.output).err();
        }
        if self.performance.channels[side as usize].error.is_none() {
            self.performance.output_error = None;
        }
        cx.notify();
    }

    pub(super) fn exit_performance_loop(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.performance.active
            || !self.performance.layout.enables(side)
            || self.performance.channels[side as usize]
                .transport
                .loop_frames()
                .is_none()
        {
            return;
        }
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.target = side;
        let channel = &mut self.performance.channels[side as usize];
        let transport = &mut channel.transport;
        if transport.cancel_loop_exit() {
            cx.notify();
            return;
        }
        if channel.quantize
            && self.preferences.quantized_loop_exit()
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
        for (id, icon, label, jump_direction) in [
            (
                "beat-back",
                Icon::Previous,
                "Jump backward by selected beats",
                Some(-1),
            ),
            (
                "beat-forward",
                Icon::Next,
                "Jump forward by selected beats",
                Some(1),
            ),
            (
                "beat-loop",
                Icon::Loop,
                "Loop the selected number of beats",
                None,
            ),
        ] {
            commands = commands.child(loop_button(
                id,
                icon,
                label,
                ready,
                cx.listener(move |deck, _, window, cx| {
                    deck.table_focus.focus(window);
                    let count = deck.performance.channels[side as usize].beat_count;
                    let action = jump_direction.map_or(BeatAction::Loop(count), |direction| {
                        BeatAction::Jump(direction * count)
                    });
                    deck.apply_beat_action(side, action, cx);
                }),
            ));
        }
        let manual = [
            (
                "perf-loop-in",
                "In",
                "Set Loop In at the playhead",
                ManualLoopAction::In,
                ManualLoopAction::In.enabled(channel),
            ),
            (
                "perf-loop-out",
                "Out",
                "Set Loop Out and engage the manual loop",
                ManualLoopAction::Out,
                ManualLoopAction::Out.enabled(channel),
            ),
            (
                "perf-reloop",
                "Reloop",
                "Return to the last loop",
                ManualLoopAction::Reloop,
                ManualLoopAction::Reloop.enabled(channel),
            ),
        ];
        let commands = commands
            .children(
                manual
                    .into_iter()
                    .map(|(id, label, hint, action, enabled)| {
                        header_button(id, label)
                            .h_6()
                            .px_1()
                            .text_xs()
                            .when(
                                matches!(action, ManualLoopAction::In)
                                    && channel.manual_loop_in.is_some(),
                                |button| button.bg(rgb(SELECTED)),
                            )
                            .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
                            .when(!enabled, |button| button.opacity(0.45).cursor_default())
                            .when(enabled, |button| {
                                button.on_click(cx.listener(move |deck, _, window, cx| {
                                    deck.table_focus.focus(window);
                                    deck.apply_manual_loop(side, action, cx);
                                }))
                            })
                    }),
            )
            .child(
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

    use crate::{TrackPreparation, desktop::TrackRow, fixture::FIXTURE_TRACKS};

    use super::*;

    #[test]
    fn linked_jumps_require_two_in_bounds_destinations_and_use_each_grid() {
        let mut performance = super::super::Performance::default();
        let [a, b] = Side::MAIN;
        let track = |bpm| LoadedTrack {
            track: TrackRow::fixture(FIXTURE_TRACKS[0]),
            audio: PreviewAudio::fixture(110),
            preparation: Some(Arc::new(TrackPreparation {
                grid: vec![GridAnchor {
                    start_us: 0,
                    bpm,
                    meter: "4/4".into(),
                    beat: 1,
                }],
                ..TrackPreparation::default()
            })),
        };
        performance.channels[a as usize].loaded = Some(track(120.0));
        performance.channels[b as usize].loaded = Some(track(60.0));
        let plans = performance.linked_jump_targets(a, b, 2).unwrap();
        assert_eq!(plans.map(|(frame, _)| frame), [44_100, 88_200]);
        assert!(performance.linked_jump_targets(a, b, -1).is_none());
        performance.channels[b as usize].loaded = None;
        assert!(performance.linked_jump_targets(a, b, 4).is_none());
    }

    #[test]
    fn manual_loop_and_reloop_keep_exact_frames_and_play_state_without_a_grid() {
        use rodio::nz;

        let mut channel = Channel {
            loaded: Some(LoadedTrack {
                track: TrackRow::fixture(FIXTURE_TRACKS[0]),
                audio: PreviewAudio::fixture(110),
                preparation: None,
            }),
            transport: crate::desktop::audio::Transport::default(),
            ..Channel::default()
        };
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        channel
            .transport
            .seek_frame(1_001, &channel.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        channel
            .apply_manual_loop(ManualLoopAction::In, &mut output)
            .unwrap();
        assert!(
            channel
                .apply_manual_loop(ManualLoopAction::Out, &mut output)
                .is_err()
        );
        assert!(channel.transport.loop_frames().is_none());
        channel
            .transport
            .seek_frame(1_018, &channel.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        channel
            .apply_manual_loop(ManualLoopAction::Out, &mut output)
            .unwrap();
        let range = channel.transport.loop_frames().unwrap();
        assert_eq!((range.start, range.end), (1_001, 1_018));
        assert_eq!(channel.transport.frame(), range.start);
        assert!(!channel.transport.is_playing());
        channel
            .transport
            .toggle(&channel.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        assert_eq!(samples.by_ref().take(21).count(), 21);
        assert_eq!(channel.transport.frame(), 1_005);
        channel.transport.exit_loop();
        assert!(channel.transport.loop_frames().is_none());
        channel
            .apply_manual_loop(ManualLoopAction::Reloop, &mut output)
            .unwrap();
        assert!(channel.transport.is_playing());
        assert_eq!(channel.transport.frame(), 1_001);
        assert_eq!(samples.by_ref().take(35).count(), 35);
        assert_eq!(channel.transport.frame(), 1_002);
        channel.transport.exit_loop();
        assert!(channel.transport.can_reloop());
        channel.transport.reset();
        assert!(!channel.transport.can_reloop());
    }

    #[test]
    fn fixed_pads_jump_and_loop_on_c_without_changing_the_beat_selector() {
        use rodio::nz;

        use super::super::{
            DeckLayout, Performance,
            pads::{PadAction, PadMode},
        };

        let mut performance = Performance {
            layout: DeckLayout::FourExtra,
            ..Default::default()
        };
        let preparation = Arc::new(TrackPreparation {
            grid: vec![GridAnchor {
                start_us: 0,
                bpm: 120.0,
                meter: "4/4".into(),
                beat: 1,
            }],
            ..TrackPreparation::default()
        });
        assert!(performance.replace_track(
            Side::C,
            TrackRow::fixture(FIXTURE_TRACKS[0]),
            PreviewAudio::fixture(110),
            Some(preparation),
        ));
        assert!(performance.channels[Side::A as usize].pad_mode == PadMode::HotCues);
        let channel = &mut performance.channels[Side::C as usize];
        channel.pad_mode = PadMode::BeatJump;
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let audio = &channel.loaded.as_ref().unwrap().audio;
        let initial = audio.frame_at_us(1_125_000);
        let target = audio.frame_at_us(2_000_000);
        let loop_end = audio.frame_at_us(3_000_000);
        channel
            .transport
            .seek_frame(initial, audio, &mut output)
            .unwrap();

        let Some(PadAction::Beat(jump)) = channel.pad_mode.action(5) else {
            panic!("Pad F must jump forward two beats")
        };
        channel.apply_beat_action(jump, &mut output).unwrap();
        assert_eq!(channel.transport.frame(), target);
        assert!(!channel.transport.is_playing());
        assert_eq!(channel.beat_count, 4);

        channel.pad_mode = PadMode::BeatLoop;
        let Some(PadAction::Beat(loop_action)) = channel.pad_mode.action(1) else {
            panic!("Pad B must loop two beats")
        };
        channel.apply_beat_action(loop_action, &mut output).unwrap();
        let range = channel.transport.loop_frames().unwrap();
        assert_eq!((range.start, range.end), (target, loop_end));
        assert!(channel.transport.is_playing());
        assert_eq!(samples.by_ref().take(44_101).count(), 44_101);
        assert_eq!(channel.transport.frame(), target + 1);
        assert_eq!(channel.beat_count, 4);
    }

    #[test]
    fn slicer_pads_cover_eight_consecutive_beats_through_a_tempo_change() {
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
                        start_us: 2_050_000,
                        bpm: 150.0,
                        meter: "4/4".into(),
                        beat: 2,
                    },
                ],
                ..TrackPreparation::default()
            })),
        };
        let bounds = [
            0, 22_050, 44_100, 66_150, 88_200, 90_405, 108_045, 125_685, 143_325,
        ];
        let ranges = slicer_ranges(&loaded, 136_710);
        for (actual, pair) in ranges.into_iter().zip(bounds.windows(2)) {
            assert_eq!(
                actual,
                Some(LoopFrames {
                    start: pair[0],
                    end: pair[1]
                })
            );
        }
    }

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
        let range = beat_loop(&channel, &loaded, channel.beat_count).unwrap();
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
        let (position, shifted) = jump_target(&channel, &loaded, channel.beat_count).unwrap();
        let shifted = shifted.unwrap();
        assert_eq!(shifted.start, audio.frame_at_us(2_000_010));
        assert_eq!(shifted.end, audio.frame_at_us(6_000_010));
        assert_eq!(position, shifted.start);
    }
}
