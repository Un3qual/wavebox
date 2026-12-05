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

struct PendingEntry {
    exit_frame: usize,
    entry_frame: usize,
}

#[derive(Default)]
pub(super) struct Rehearsal {
    open: bool,
    points: [Option<Point>; 2],
    entry: Option<PendingEntry>,
    catalog_busy: bool,
    message: Option<String>,
}

impl Channel {
    fn rehearsal_track(&self) -> Option<&LoadedTrack> {
        self.loaded.as_ref().filter(|_| self.load.is_none())
    }

    fn capture_position(&self) -> Option<Point> {
        let loaded = self.rehearsal_track()?;
        let frame = self.transport.frame();
        if self.transport.is_playing() || frame >= loaded.audio.frames {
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
        let [exit, entry] = Side::MAIN.map(|side| self.rehearsal_point(side));
        Some([exit?.time_us, entry?.time_us])
    }

    fn rehearsal_frames(&self, [exit_us, entry_us]: [i64; 2]) -> Option<[usize; 2]> {
        Some([
            self.channels[0].rehearsal_frame(exit_us)?,
            self.channels[1].rehearsal_frame(entry_us)?,
        ])
    }

    fn rehearsal_catalog_pair(&self) -> Option<[i64; 2]> {
        let [a, b] = Side::MAIN.map(|side| {
            self.channels[side as usize]
                .rehearsal_track()
                .map(|loaded| loaded.track.id)
        });
        match (a?, b?) {
            (TrackId::Catalog(a), TrackId::Catalog(b)) => Some([a, b]),
            _ => None,
        }
    }

    fn rehearsal_ready(&self) -> bool {
        self.channels[..Side::MAIN.len()].iter().all(|channel| {
            channel.rehearsal_track().is_some()
                && !channel.transport.is_playing()
                && !channel.transport.reversing()
                && !channel.transport.is_synced()
        })
    }

    fn start_rehearsal(&mut self, output: &mut AudioOutput) -> Result<(), String> {
        if !self.rehearsal_ready() {
            return Err("Pause both decks in forward mode and release Beat Sync".into());
        }
        let positions = self
            .rehearsal_positions()
            .ok_or("Set an exit on Deck A and an entry on Deck B")?;
        let [exit_frame, entry_frame] = self
            .rehearsal_frames(positions)
            .ok_or("A mix point is outside the loaded audio")?;
        self.handoff_automix();
        let channel = &mut self.channels[0];
        let audio = &channel.loaded.as_ref().ok_or("Load Deck A")?.audio;
        let preroll = audio.sample_rate.get() as usize * PREROLL_SECONDS;
        channel
            .transport
            .launch(exit_frame.saturating_sub(preroll), audio, output)
            .map_err(|error| format!("Could not start rehearsal: {error}"))?;

        channel.error = None;
        self.output_error = None;
        self.rehearsal.entry = Some(PendingEntry {
            exit_frame,
            entry_frame,
        });
        self.rehearsal.message = None;
        Ok(())
    }

    fn advance_rehearsal(&mut self, output: &mut AudioOutput) -> bool {
        let Some(entry) = &self.rehearsal.entry else {
            return false;
        };
        let [outgoing, incoming, ..] = &self.channels;
        // The source frame tracks Deck A through tempo changes during the preroll.
        let frame = outgoing.transport.frame();
        let outgoing_finished = outgoing
            .loaded
            .as_ref()
            .is_none_or(|loaded| frame >= loaded.audio.frames);
        if outgoing_finished
            || !outgoing.transport.is_playing()
            || incoming.transport.is_playing()
            || self.channels[..Side::MAIN.len()].iter().any(|channel| {
                channel.rehearsal_track().is_none()
                    || channel.transport.reversing()
                    || channel.transport.is_synced()
            })
        {
            return self.cancel_rehearsal();
        }
        if frame < entry.exit_frame {
            return false;
        }

        let entry_frame = entry.entry_frame;
        self.rehearsal.entry = None;
        let incoming = &mut self.channels[1];
        if let Some(loaded) = &incoming.loaded {
            self.rehearsal.message =
                match incoming
                    .transport
                    .launch(entry_frame, &loaded.audio, output)
                {
                    Ok(()) => {
                        incoming.error = None;
                        None
                    }
                    Err(error) => Some(format!("Could not launch Deck B: {error}")),
                };
        }
        true
    }

    pub(in crate::desktop) fn cancel_rehearsal(&mut self) -> bool {
        if self.rehearsal.entry.take().is_some() {
            self.rehearsal.message = Some("Deck B entry canceled".into());
            return true;
        }
        false
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn tick_performance(&mut self, master_peak: f32) -> bool {
        self.performance.advance_rehearsal(&mut self.output) | self.performance.tick(master_peak)
    }

    fn save_or_recall_rehearsal(&mut self, save: bool, cx: &mut Context<Self>) {
        let performance = &mut self.performance;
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
                if performance.rehearsal_catalog_pair() == Some(pair) {
                    performance.rehearsal.message = Some(match result {
                        Ok(Some(positions))
                            if performance.rehearsal_frames(positions).is_some() =>
                        {
                            performance.rehearsal.points = std::array::from_fn(|i| {
                                Some(Point {
                                    track: TrackId::Catalog(pair[i]),
                                    time_us: positions[i],
                                })
                            });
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
        let ready = !rehearsal.catalog_busy && !waiting;
        let has_pair = performance.rehearsal_catalog_pair().is_some();
        let has_points = performance
            .rehearsal_positions()
            .is_some_and(|positions| performance.rehearsal_frames(positions).is_some());
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .child(self.render_deck_layout_controls(cx))
            .child(self.render_sampler_toggle(cx))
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
                row.children(Side::MAIN.map(|side| {
                    let (id, name) = [
                        ("rehearsal-exit", "Set A exit"),
                        ("rehearsal-entry", "Set B entry"),
                    ][side as usize];
                    let label = performance.rehearsal_point(side).map_or_else(
                        || name.into(),
                        |point| {
                            format!(
                                "{name} · {}",
                                clock(Duration::from_micros(point.time_us as u64), true)
                            )
                        },
                    );
                    rehearsal_button(
                        id,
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
                    )
                }))
                .child(rehearsal_button(
                    "rehearsal-audition",
                    if waiting {
                        "Cancel B entry"
                    } else {
                        "Audition"
                    },
                    if waiting {
                        "Leave Deck B paused"
                    } else {
                        "Start Deck A before its exit and bring in Deck B at its entry"
                    },
                    waiting || (ready && has_points && performance.rehearsal_ready()),
                    |deck, cx| {
                        if !deck.performance.cancel_rehearsal() {
                            for side in Side::MAIN {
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
                if waiting {
                    Some("Deck B entry queued".to_owned())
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
        assert!(performance.channels[0].transport.is_playing());
        assert_eq!(performance.channels[0].transport.frame(), 44_100);
        assert!(!performance.channels[1].transport.is_playing());
        assert!(!performance.advance_rehearsal(&mut output));

        let preroll_frames = 44_100 * 4;
        samples.by_ref().take(preroll_frames - 1).for_each(drop);
        assert!(!performance.advance_rehearsal(&mut output));
        assert!(samples.next().is_some());
        assert!(performance.advance_rehearsal(&mut output));
        assert!(performance.channels[0].transport.is_playing());
        assert!(performance.channels[1].transport.is_playing());
        assert_eq!(performance.channels[1].transport.frame(), 44_100);
        assert!(!performance.advance_rehearsal(&mut output));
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
        assert!(performance.channels[0].transport.is_playing());
        assert!(!performance.channels[1].transport.is_playing());
    }

    #[test]
    fn reaching_the_track_end_between_polls_cancels_the_pending_entry() {
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = rehearsal_fixture(&mut output);

        let outgoing = &mut performance.channels[0];
        let audio = &outgoing.loaded.as_ref().unwrap().audio;
        let end = audio.frames;
        outgoing
            .transport
            .seek_frame(end, audio, &mut output)
            .unwrap();
        assert!(performance.capture_rehearsal_point(Side::A).is_err());

        let outgoing = &mut performance.channels[0];
        let audio = &outgoing.loaded.as_ref().unwrap().audio;
        outgoing
            .transport
            .seek_frame(audio.frames - 1, audio, &mut output)
            .unwrap();
        performance.capture_rehearsal_point(Side::A).unwrap();
        performance.start_rehearsal(&mut output).unwrap();

        samples.by_ref().take(44_100 * 5).for_each(drop);
        assert_eq!(performance.channels[0].transport.frame(), end);
        assert!(performance.advance_rehearsal(&mut output));
        assert!(!performance.channels[1].transport.is_playing());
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
                .transport
                .seek_frame(frame, &channel.loaded.as_ref().unwrap().audio, output)
                .unwrap();
            performance.capture_rehearsal_point(side).unwrap();
        }
        performance
    }
}
