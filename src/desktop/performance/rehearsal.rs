use std::time::Duration;

use gpui::{Context, IntoElement, SharedString, div, prelude::*, rgb};

use crate::{
    catalog::rehearsal::{read_rehearsal, save_rehearsal},
    desktop::{
        LINE, LoadedTrack, MUTED, PreviewDeck, SELECTED, TrackId, WELL, audio::AudioOutput, clock,
        header_button, style::ControlHint, wave_pointer::WaveDeck,
    },
};

use super::{Channel, Performance, Side};

const PREROLL_SECONDS: usize = 4;

#[derive(Clone, Copy)]
struct Point {
    track: TrackId,
    time_us: i64,
}

#[derive(Clone, Copy)]
struct PendingEntry {
    pair: [Side; 2],
    tracks: [TrackId; 2],
    exit_frame: usize,
    entry_frame: usize,
}

#[derive(Default)]
pub(super) struct Rehearsal {
    open: bool,
    pair: Option<[Side; 2]>,
    points: [Option<Point>; Side::ALL.len()],
    entry: Option<PendingEntry>,
    catalog_busy: bool,
    message: Option<String>,
}

impl Rehearsal {
    pub(super) fn active(&self) -> bool {
        self.entry.is_some()
    }
}

impl Channel {
    fn rehearsal_track(&self) -> Option<&LoadedTrack> {
        self.deck.ready_track()
    }

    fn capture_position(&self) -> Option<Point> {
        let loaded = self.rehearsal_track()?;
        let frame = self.deck.transport.frame();
        if self.deck.transport.is_playing() || frame >= loaded.audio.frames {
            return None;
        }
        Some(Point {
            track: loaded.track.id,
            time_us: loaded.audio.duration_at(frame).as_micros() as i64,
        })
    }

    fn rehearsal_frame(&self, time_us: i64) -> Option<usize> {
        let audio = &self.rehearsal_track()?.audio;
        let frame = audio.frame_at_us(time_us);
        (time_us >= 0 && frame < audio.frames).then_some(frame)
    }
}

impl Performance {
    fn rehearsal_pair(&self) -> [Side; 2] {
        self.rehearsal
            .pair
            .filter(|pair| pair.iter().all(|&side| self.layout.enables(side)))
            .unwrap_or_else(|| self.shown_decks())
    }

    fn cycle_rehearsal_side(&mut self, role: usize) {
        if self.rehearsal.entry.is_some() || self.rehearsal.catalog_busy {
            return;
        }
        let mut pair = self.rehearsal_pair();
        let decks = self.available_decks();
        let next = decks[(pair[role] as usize + 1) % decks.len()];
        if next == pair[1 - role] {
            pair.swap(0, 1);
        } else {
            pair[role] = next;
        }
        self.rehearsal.pair = Some(pair);
        self.rehearsal.message = None;
    }

    fn rehearsal_point(&self, side: Side) -> Option<Point> {
        let i = side as usize;
        let track = self.channels[i].rehearsal_track()?.track.id;
        self.rehearsal.points[i].filter(|point| point.track == track)
    }

    fn capture_rehearsal_point(&mut self, side: Side) -> Result<(), &'static str> {
        let point = self.channels[side as usize]
            .capture_position()
            .ok_or("Pause the deck at a point inside the track")?;
        self.rehearsal.points[side as usize] = Some(point);
        Ok(())
    }

    fn rehearsal_positions(&self) -> Option<[i64; 2]> {
        let [exit, entry] = self.rehearsal_pair().map(|side| self.rehearsal_point(side));
        Some([exit?.time_us, entry?.time_us])
    }

    fn rehearsal_frames(&self, [exit_us, entry_us]: [i64; 2]) -> Option<[usize; 2]> {
        let [outgoing, incoming] = self.rehearsal_pair();
        Some([
            self.channels[outgoing as usize].rehearsal_frame(exit_us)?,
            self.channels[incoming as usize].rehearsal_frame(entry_us)?,
        ])
    }

    fn rehearsal_catalog_pair(&self) -> Option<[i64; 2]> {
        let [a, b] = self.rehearsal_pair().map(|side| {
            self.channels[side as usize]
                .rehearsal_track()
                .map(|loaded| loaded.track.id)
        });
        match (a?, b?) {
            (TrackId::Catalog(a), TrackId::Catalog(b)) if a != b => Some([a, b]),
            _ => None,
        }
    }

    fn rehearsal_decks_ready(&self, pair: [Side; 2]) -> bool {
        pair.iter().all(|&side| {
            let channel = &self.channels[side as usize];
            self.layout.enables(side)
                && channel.rehearsal_track().is_some()
                && !channel.deck.transport.reversing()
                && !channel.deck.transport.is_synced()
        })
    }

    fn rehearsal_ready(&self) -> bool {
        let pair = self.rehearsal_pair();
        self.rehearsal_decks_ready(pair)
            && pair
                .iter()
                .all(|&side| !self.channels[side as usize].deck.transport.is_playing())
    }

    fn planned_entry(&self) -> Result<PendingEntry, &'static str> {
        let positions = self
            .rehearsal_positions()
            .ok_or("Set an exit and an entry on the selected decks")?;
        let [exit_frame, entry_frame] = self
            .rehearsal_frames(positions)
            .ok_or("A mix point is outside the loaded audio")?;
        let pair = self.rehearsal_pair();
        let [outgoing, incoming] = pair.map(|side| self.channels[side as usize].rehearsal_track());
        Ok(PendingEntry {
            pair,
            tracks: [
                outgoing.ok_or("Load the outgoing deck")?.track.id,
                incoming.ok_or("Load the incoming deck")?.track.id,
            ],
            exit_frame,
            entry_frame,
        })
    }

    fn live_entry_ready(&self) -> bool {
        let pair = self.rehearsal_pair();
        let [outgoing, incoming] = pair.map(|side| &self.channels[side as usize].deck.transport);
        self.rehearsal_decks_ready(pair)
            && outgoing.is_playing()
            && !incoming.is_playing()
            && outgoing.loop_frames().is_none()
            && self
                .planned_entry()
                .is_ok_and(|entry| entry.exit_frame > outgoing.frame())
    }

    fn arm_live_entry(&mut self) -> Result<(), &'static str> {
        if self.rehearsal.entry.is_some() || !self.live_entry_ready() {
            return Err("Play toward the exit in forward mode and pause the incoming deck");
        }
        let entry = self.planned_entry()?;
        self.handoff_automix();
        self.rehearsal.entry = Some(entry);
        self.rehearsal.message = None;
        Ok(())
    }

    fn start_rehearsal(&mut self, output: &mut AudioOutput) -> Result<(), String> {
        if !self.rehearsal_ready() {
            return Err("Pause both decks in forward mode and release Beat Sync".into());
        }
        let entry = self.planned_entry()?;
        self.handoff_automix();
        let channel = &mut self.channels[entry.pair[0] as usize];
        let audio = &channel
            .deck
            .loaded
            .as_ref()
            .ok_or("Load the outgoing deck")?
            .audio;
        let preroll = audio.sample_rate.get() as usize * PREROLL_SECONDS;
        channel
            .deck
            .transport
            .launch(entry.exit_frame.saturating_sub(preroll), audio, output)
            .map_err(|error| format!("Could not start rehearsal: {error}"))?;

        channel.deck.error = None;
        self.output_error = None;
        self.rehearsal.entry = Some(entry);
        self.rehearsal.message = None;
        Ok(())
    }

    fn advance_rehearsal(&mut self, output: &mut AudioOutput) -> bool {
        let Some(entry) = self.rehearsal.entry else {
            return false;
        };
        let [outgoing, incoming] = entry.pair.map(|side| &self.channels[side as usize]);
        // The source position follows the outgoing deck through tempo changes.
        let frame = outgoing.deck.transport.frame();
        let outgoing_finished = outgoing
            .deck
            .loaded
            .as_ref()
            .is_none_or(|loaded| frame >= loaded.audio.frames);
        if outgoing_finished
            || !outgoing.deck.transport.is_playing()
            || incoming.deck.transport.is_playing()
            || outgoing.deck.transport.loop_frames().is_some()
            || !self.rehearsal_decks_ready(entry.pair)
            || [outgoing, incoming]
                .into_iter()
                .zip(entry.tracks)
                .any(|(deck, id)| {
                    deck.rehearsal_track()
                        .is_none_or(|loaded| loaded.track.id != id)
                })
        {
            return self.cancel_rehearsal();
        }
        if frame < entry.exit_frame {
            return false;
        }

        let entry_frame = entry.entry_frame;
        self.rehearsal.entry = None;
        let incoming_side = entry.pair[1];
        let incoming = &mut self.channels[incoming_side as usize];
        if let Some(loaded) = &incoming.deck.loaded {
            self.rehearsal.message =
                match incoming
                    .deck
                    .transport
                    .launch(entry_frame, &loaded.audio, output)
                {
                    Ok(()) => {
                        incoming.deck.error = None;
                        None
                    }
                    Err(error) => Some(format!(
                        "Could not launch {}: {error}",
                        incoming_side.deck()
                    )),
                };
        }
        true
    }

    pub(in crate::desktop) fn cancel_rehearsal(&mut self) -> bool {
        if let Some(entry) = self.rehearsal.entry.take() {
            self.rehearsal.message = Some(format!("{} entry canceled", entry.pair[1].deck()));
            return true;
        }
        false
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn tick_performance(&mut self, master_peak: f32) -> bool {
        let changed = self.performance.advance_rehearsal(&mut self.output)
            | self.performance.tick(master_peak);
        #[cfg(target_os = "macos")]
        let changed = self.update_ableton_link() | changed;
        changed
    }

    fn save_or_recall_rehearsal(&mut self, save: bool, cx: &mut Context<Self>) {
        let performance = &mut self.performance;
        let sides = performance.rehearsal_pair();
        let Some(pair) = performance.rehearsal_catalog_pair() else {
            return;
        };
        if performance.rehearsal.catalog_busy || performance.rehearsal.entry.is_some() {
            return;
        }
        let positions = if save {
            let Some(points) = performance
                .rehearsal_positions()
                .filter(|&points| performance.rehearsal_frames(points).is_some())
            else {
                return;
            };
            Some(points)
        } else {
            None
        };
        let path = self.library.path.clone();
        performance.rehearsal.catalog_busy = true;
        performance.rehearsal.message = None;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match positions {
                        Some(points) => save_rehearsal(&path, pair, points).map(|()| None),
                        None => read_rehearsal(&path, pair),
                    }
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let performance = &mut deck.performance;
                performance.rehearsal.catalog_busy = false;
                if performance.rehearsal_pair() == sides
                    && performance.rehearsal_catalog_pair() == Some(pair)
                {
                    performance.rehearsal.message = Some(match result {
                        Ok(Some(positions))
                            if performance.rehearsal_frames(positions).is_some() =>
                        {
                            for ((side, track), time_us) in
                                sides.into_iter().zip(pair).zip(positions)
                            {
                                performance.rehearsal.points[side as usize] = Some(Point {
                                    track: TrackId::Catalog(track),
                                    time_us,
                                });
                            }
                            "Saved mix points recalled".into()
                        }
                        Ok(Some(_)) => "A saved mix point is outside the loaded audio".into(),
                        Ok(None) if save => "Mix points saved".into(),
                        Ok(None) => "No mix points saved for these decks".into(),
                        Err(error) => format!("Could not access saved mix points: {error}"),
                    });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_rehearsal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let performance = &self.performance;
        let rehearsal = &performance.rehearsal;
        let waiting = rehearsal.entry.is_some();
        let pair = performance.rehearsal_pair();
        let ready = !rehearsal.catalog_busy && !waiting;
        let has_pair = performance.rehearsal_catalog_pair().is_some();
        let has_points = performance
            .rehearsal_positions()
            .is_some_and(|positions| performance.rehearsal_frames(positions).is_some());
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .child(self.render_sampler_toggle(cx))
            .child(self.render_audio_settings_toggle(cx))
            .child(
                header_button("rehearsal-toggle", "Rehearsal")
                    .h_6()
                    .text_xs()
                    .when(rehearsal.open, |button| button.bg(rgb(SELECTED)))
                    .on_click(cx.listener(|deck, _, _, cx| {
                        deck.performance.rehearsal.open = !deck.performance.rehearsal.open;
                        cx.notify();
                    })),
            )
            .when(rehearsal.open, |row| {
                row.children(pair.into_iter().enumerate().map(|(role, side)| {
                    let direction = ["Out", "In"][role];
                    let side_button = rehearsal_button(
                        ["rehearsal-outgoing-deck", "rehearsal-incoming-deck"][role],
                        format!("{direction} {}", side.label()),
                        "Choose the deck for this mix point",
                        ready,
                        move |deck, cx| {
                            deck.performance.cycle_rehearsal_side(role);
                            cx.notify();
                        },
                        cx,
                    );
                    let label = performance.rehearsal_point(side).map_or_else(
                        || ["Set exit", "Set entry"][role].into(),
                        |point| clock(Duration::from_micros(point.time_us as u64), true),
                    );
                    div()
                        .flex()
                        .gap_1()
                        .child(side_button)
                        .child(rehearsal_button(
                            ["rehearsal-exit", "rehearsal-entry"][role],
                            label,
                            "Use the paused deck’s current position",
                            ready
                                && performance.channels[side as usize]
                                    .capture_position()
                                    .is_some(),
                            move |deck, cx| {
                                deck.finish_wave_for(WaveDeck::Performance(side));
                                deck.performance.rehearsal.message = deck
                                    .performance
                                    .capture_rehearsal_point(side)
                                    .err()
                                    .map(str::to_owned);
                                cx.notify();
                            },
                            cx,
                        ))
                }))
                .child(rehearsal_button(
                    "rehearsal-audition",
                    if waiting { "Cancel entry" } else { "Audition" },
                    if waiting {
                        "Leave the incoming deck paused"
                    } else {
                        "Start the outgoing deck before the exit and launch the incoming deck"
                    },
                    waiting || (ready && has_points && performance.rehearsal_ready()),
                    |deck, cx| {
                        if !deck.performance.cancel_rehearsal() {
                            for side in deck.performance.rehearsal_pair() {
                                deck.finish_wave_for(WaveDeck::Performance(side));
                            }
                            if let Err(error) = deck.performance.start_rehearsal(&mut deck.output) {
                                deck.performance.rehearsal.message = Some(error);
                            }
                        }
                        cx.notify();
                    },
                    cx,
                ))
                .child(rehearsal_button(
                    "rehearsal-arm-live",
                    "Arm live entry",
                    "Launch the incoming deck while the outgoing deck keeps playing",
                    ready && performance.live_entry_ready(),
                    |deck, cx| {
                        if let Err(error) = deck.performance.arm_live_entry() {
                            deck.performance.rehearsal.message = Some(error.into());
                        }
                        cx.notify();
                    },
                    cx,
                ))
                .child(rehearsal_button(
                    "rehearsal-save",
                    "Save",
                    "Save mix points for these catalog tracks",
                    ready && has_pair && has_points,
                    |deck, cx| deck.save_or_recall_rehearsal(true, cx),
                    cx,
                ))
                .child(rehearsal_button(
                    "rehearsal-recall",
                    "Recall",
                    "Recall mix points for these catalog tracks",
                    ready && has_pair,
                    |deck, cx| deck.save_or_recall_rehearsal(false, cx),
                    cx,
                ))
            })
            .when_some(
                if let Some(entry) = rehearsal.entry {
                    Some(format!("{} entry queued", entry.pair[1].deck()))
                } else if rehearsal.open {
                    rehearsal.message.clone()
                } else {
                    None
                },
                |row, message| {
                    row.child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(message),
                    )
                },
            )
    }
}

fn rehearsal_button(
    id: &'static str,
    label: impl Into<SharedString>,
    hint: &'static str,
    enabled: bool,
    on_click: impl Fn(&mut PreviewDeck, &mut Context<PreviewDeck>) + 'static,
    cx: &Context<PreviewDeck>,
) -> impl IntoElement {
    header_button(id, label)
        .h_6()
        .text_xs()
        .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
        .when(!enabled, |button| button.opacity(0.45))
        .when(enabled, |button| {
            button.on_click(cx.listener(move |deck, _, _, cx| on_click(deck, cx)))
        })
}

#[cfg(test)]
mod tests {
    use rodio::nz;

    use super::super::{Performance, Side};
    use crate::{
        desktop::{TrackRow, audio::AudioOutput},
        fixture::FIXTURE_TRACKS,
    };

    #[test]
    fn rehearsal_plays_a_preroll_then_launches_b_at_its_entry_once() {
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = rehearsal_fixture(&mut output);

        performance.start_rehearsal(&mut output).unwrap();
        assert!(performance.channels[0].deck.transport.is_playing());
        assert_eq!(performance.channels[0].deck.transport.frame(), 44_100);
        assert!(!performance.channels[1].deck.transport.is_playing());
        assert!(!performance.advance_rehearsal(&mut output));

        let preroll_frames = 44_100 * 4;
        samples.by_ref().take(preroll_frames - 1).for_each(drop);
        assert!(!performance.advance_rehearsal(&mut output));
        assert!(samples.next().is_some());
        assert!(performance.advance_rehearsal(&mut output));
        assert!(performance.channels[0].deck.transport.is_playing());
        assert!(performance.channels[1].deck.transport.is_playing());
        assert_eq!(performance.channels[1].deck.transport.frame(), 44_100);
        assert!(!performance.advance_rehearsal(&mut output));
        assert_eq!(performance.crossfader, 0.3);
    }

    #[test]
    fn live_entry_keeps_the_outgoing_deck_running_and_launches_a_selected_deck() {
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = rehearsal_fixture(&mut output);
        performance.layout = super::super::DeckLayout::FourMain;
        performance.rehearsal.pair = Some([Side::A, Side::C]);
        let fixture = FIXTURE_TRACKS[1];
        performance.replace_track(
            Side::C,
            TrackRow::fixture(fixture),
            crate::desktop::audio::PreviewAudio::fixture(fixture.tone_hz),
            None,
        );
        let incoming = &mut performance.channels[Side::C as usize];
        incoming
            .deck
            .transport
            .seek_frame(
                22_050,
                &incoming.deck.loaded.as_ref().unwrap().audio,
                &mut output,
            )
            .unwrap();
        performance.capture_rehearsal_point(Side::C).unwrap();
        let outgoing = &mut performance.channels[0];
        outgoing
            .deck
            .transport
            .launch(
                44_100,
                &outgoing.deck.loaded.as_ref().unwrap().audio,
                &mut output,
            )
            .unwrap();
        samples.by_ref().take(44_100).for_each(drop);
        let before = performance.channels[0].deck.transport.frame();
        performance.arm_live_entry().unwrap();
        assert_eq!(performance.channels[0].deck.transport.frame(), before);
        assert!(!performance.advance_rehearsal(&mut output));
        samples.by_ref().take(44_100 * 3).for_each(drop);
        assert!(performance.advance_rehearsal(&mut output));
        assert!(performance.channels[0].deck.transport.is_playing());
        assert!(
            !performance.channels[Side::B as usize]
                .deck
                .transport
                .is_playing()
        );
        let target = &performance.channels[Side::C as usize].deck.transport;
        assert!(target.is_playing());
        assert_eq!(target.frame(), 22_050);
        assert_eq!(performance.crossfader, 0.3);
    }

    #[test]
    fn rehearsal_cannot_interrupt_playback_or_launch_b_after_cancellation() {
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = rehearsal_fixture(&mut output);

        performance.start_rehearsal(&mut output).unwrap();
        assert!(performance.start_rehearsal(&mut output).is_err());
        performance.cancel_rehearsal();
        assert_eq!(samples.by_ref().take(44_100 * 4).count(), 44_100 * 4);
        assert!(!performance.advance_rehearsal(&mut output));
        assert!(performance.channels[0].deck.transport.is_playing());
        assert!(!performance.channels[1].deck.transport.is_playing());
    }

    #[test]
    fn reaching_the_track_end_between_polls_cancels_the_pending_entry() {
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = rehearsal_fixture(&mut output);

        let outgoing = &mut performance.channels[0];
        let audio = &outgoing.deck.loaded.as_ref().unwrap().audio;
        let end = audio.frames;
        outgoing
            .deck
            .transport
            .seek_frame(end, audio, &mut output)
            .unwrap();
        assert!(performance.capture_rehearsal_point(Side::A).is_err());

        let outgoing = &mut performance.channels[0];
        let audio = &outgoing.deck.loaded.as_ref().unwrap().audio;
        outgoing
            .deck
            .transport
            .seek_frame(audio.frames - 1, audio, &mut output)
            .unwrap();
        performance.capture_rehearsal_point(Side::A).unwrap();
        performance.start_rehearsal(&mut output).unwrap();

        samples.by_ref().take(44_100 * 5).for_each(drop);
        assert_eq!(performance.channels[0].deck.transport.frame(), end);
        assert!(performance.advance_rehearsal(&mut output));
        assert!(!performance.channels[1].deck.transport.is_playing());
        assert!(!performance.advance_rehearsal(&mut output));
    }

    fn rehearsal_fixture(output: &mut AudioOutput) -> Performance {
        let mut performance = Performance::default();
        performance.set_fader(super::super::Fader::Crossfader, 0.3);
        for (side, frame) in [(Side::A, 44_100 * 5), (Side::B, 44_100)] {
            let fixture = FIXTURE_TRACKS[side as usize];
            performance.replace_track(
                side,
                TrackRow::fixture(fixture),
                crate::desktop::audio::PreviewAudio::fixture(fixture.tone_hz),
                None,
            );
            let channel = &mut performance.channels[side as usize];
            channel
                .deck
                .transport
                .seek_frame(frame, &channel.deck.loaded.as_ref().unwrap().audio, output)
                .unwrap();
            performance.capture_rehearsal_point(side).unwrap();
        }
        performance
    }
}
