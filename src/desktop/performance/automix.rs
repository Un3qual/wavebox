use std::path::Path;

use gpui::{Context, IntoElement, div, prelude::*, rgb};
use rand::seq::SliceRandom;

use crate::{
    catalog::{catalog_track_by_id, rehearsal::read_rehearsal},
    catalog_track_preparation,
};

use super::{
    super::{
        ACCENT, LoadedTrack, MUTED, Media, PreviewDeck, TrackId, TrackRow, WARNING,
        audio::{AudioOutput, PreviewAudio},
        header_button,
        style::ControlHint,
    },
    CrossfaderAssignment, PendingLoad, Performance, Side, TrackUpdate, sorted_preparation,
};

const MAX_FADE_SECONDS: f64 = 4.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Request {
    run: usize,
    index: usize,
    track: i64,
    side: Side,
}

struct Pending {
    request: Request,
    ready: bool,
    points: Option<[i64; 2]>,
}

struct Fade {
    start: usize,
    end: usize,
}

struct Transition {
    start: usize,
    entry: usize,
    fade_frames: usize,
    linked: bool,
}

impl Transition {
    fn plan(outgoing: &PreviewAudio, incoming: &PreviewAudio, saved: Option<[i64; 2]>) -> Self {
        let points = saved
            .map(|[exit, entry]| (outgoing.frame_at_us(exit), incoming.frame_at_us(entry)))
            .filter(|&(exit, entry)| exit < outgoing.frames && entry < incoming.frames);
        let entry = points.map_or(0, |(_, entry)| entry);
        let incoming_seconds =
            (incoming.frames - entry) as f64 / f64::from(incoming.sample_rate.get());
        let fade_seconds = MAX_FADE_SECONDS.min(incoming_seconds / 4.0);
        let fade_frames = (fade_seconds * f64::from(outgoing.sample_rate.get())).round() as usize;
        let fade_frames = fade_frames.min(outgoing.frames / 4);
        Self {
            start: points.map_or(outgoing.frames - fade_frames, |(exit, _)| exit),
            entry,
            fade_frames,
            linked: points.is_some(),
        }
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum AutomixOrder {
    #[default]
    Ordered,
    Repeat,
    Shuffle,
}

impl AutomixOrder {
    fn label(self) -> &'static str {
        match self {
            Self::Ordered => "Ordered",
            Self::Repeat => "Repeat",
            Self::Shuffle => "Shuffle",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Ordered => Self::Repeat,
            Self::Repeat => Self::Shuffle,
            Self::Shuffle => Self::Ordered,
        }
    }
}

struct Run {
    generation: usize,
    queue: Vec<i64>,
    next: usize,
    current: Option<Request>,
    pending: Option<Pending>,
    fade: Option<Fade>,
    previous_crossfader: f32,
    skipped: usize,
    failed_in_a_row: usize,
    order: AutomixOrder,
}

impl Run {
    fn next_request(&mut self) -> Option<Request> {
        if self.pending.is_some() || self.failed_in_a_row == self.queue.len() {
            return None;
        }
        if self.order == AutomixOrder::Repeat && self.next == self.queue.len() {
            self.next = 0;
        }
        let request = Request {
            run: self.generation,
            index: self.next,
            track: *self.queue.get(self.next)?,
            side: self.current.map_or(Side::A, |current| current.side.other()),
        };
        self.next += 1;
        self.pending = Some(Pending {
            request,
            ready: false,
            points: None,
        });
        Some(request)
    }

    fn matches(&self, request: Request) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.request == request)
    }

    fn ready(&self) -> Option<(Request, Option<[i64; 2]>)> {
        self.pending
            .as_ref()
            .filter(|pending| pending.ready)
            .map(|pending| (pending.request, pending.points))
    }

    fn exhausted(&self) -> bool {
        self.pending.is_none()
            && (self.failed_in_a_row == self.queue.len()
                || (self.order != AutomixOrder::Repeat && self.next == self.queue.len()))
    }

    fn promote(&mut self, request: Request) {
        self.current = Some(request);
        self.pending = None;
        self.fade = None;
    }
}

#[derive(Default)]
pub(super) struct Automix {
    order: AutomixOrder,
    run: Option<Run>,
    generation: usize,
    load: Option<PendingLoad>,
    message: Option<String>,
}

impl Automix {
    pub(super) fn active(&self) -> bool {
        self.run.is_some()
    }

    pub(super) fn apply_track_update(&mut self, update: &TrackUpdate<'_>) {
        if let Some(load) = &mut self.load {
            load.apply_update(update);
        }
    }
}

#[derive(PartialEq)]
enum Step {
    Waiting,
    Changed,
    Finished,
}

impl Performance {
    fn start_automix(&mut self, mut queue: Vec<i64>) -> Result<(), &'static str> {
        if self.layout.four() {
            return Err("Switch to two decks to start Automix");
        }
        if queue.is_empty() {
            return Err("Add tracks to Set queue to start Automix");
        }
        if !matches!(
            Side::MAIN.map(|side| self.crossfader_preferences.assignments[side as usize]),
            [CrossfaderAssignment::A, CrossfaderAssignment::B]
                | [CrossfaderAssignment::B, CrossfaderAssignment::A]
        ) {
            return Err("Assign the two Automix decks to opposite crossfader sides");
        }
        if self.channels.iter().any(|channel| {
            channel.load.is_some()
                || channel.transport.is_playing()
                || channel.transport.reversing()
                || channel.transport.is_synced()
        }) {
            return Err("Pause both decks in forward mode and release Beat Sync to start Automix");
        }
        if self.automix.order == AutomixOrder::Shuffle {
            queue.shuffle(&mut rand::rng());
        }
        self.cancel_rehearsal();
        self.cancel_interaction();
        self.automix.generation = self.automix.generation.wrapping_add(1);
        self.automix.message = None;
        self.automix.run = Some(Run {
            generation: self.automix.generation,
            queue,
            next: 0,
            current: None,
            pending: None,
            fade: None,
            previous_crossfader: self.crossfader,
            skipped: 0,
            failed_in_a_row: 0,
            order: self.automix.order,
        });
        Ok(())
    }

    pub(super) fn stop_automix(&mut self) {
        if let Some(run) = self.automix.run.take() {
            self.automix.load = None;
            for channel in &mut self.channels {
                channel.transport.park();
            }
            self.crossfader = run.previous_crossfader;
            self.update_volumes();
            self.automix.message = Some("Automix stopped".into());
        }
    }

    pub(super) fn handoff_automix(&mut self) {
        if self.automix.run.take().is_some() {
            self.automix.load = None;
            self.automix.message = Some("Automix stopped · manual control".into());
        }
    }

    fn loaded_automix(&mut self, request: Request, result: Result<Option<[i64; 2]>, String>) {
        let Some(run) = self.automix.run.as_mut().filter(|run| run.matches(request)) else {
            return;
        };
        self.automix.load = None;
        match result {
            Ok(points) => {
                run.failed_in_a_row = 0;
                if let Some(pending) = &mut run.pending {
                    pending.ready = true;
                    pending.points = points;
                }
            }
            Err(error) => {
                run.pending = None;
                run.skipped = run.skipped.saturating_add(1);
                run.failed_in_a_row += 1;
                self.automix.message = Some(format!(
                    "Skipped queue track {} · {error}",
                    request.index + 1
                ));
            }
        }
    }

    fn move_mix(&mut self, side: Side, progress: f32) -> bool {
        let position = match self.crossfader_preferences.assignments[side as usize] {
            CrossfaderAssignment::A => 1.0 - progress,
            CrossfaderAssignment::B => progress,
            CrossfaderAssignment::Thru => return false,
        };
        if position == self.crossfader {
            return false;
        }
        self.crossfader = position;
        self.update_volumes();
        true
    }

    fn launch_automix(
        &mut self,
        side: Side,
        frame: usize,
        output: &mut AudioOutput,
    ) -> Result<(), String> {
        let channel = &mut self.channels[side as usize];
        let track = channel
            .loaded
            .as_ref()
            .ok_or("Automix track was unloaded")?;
        channel
            .transport
            .launch(frame, &track.audio, output)
            .map_err(|error| format!("Could not play {}: {error}", track.track.title))?;
        self.output_error = None;
        Ok(())
    }

    fn advance_automix(&mut self, output: &mut AudioOutput) -> bool {
        let Some(mut run) = self.automix.run.take() else {
            return false;
        };
        match self.advance_run(&mut run, output) {
            Ok(Step::Finished) => {
                self.crossfader = run.previous_crossfader;
                self.update_volumes();
                self.automix.message = Some(if run.skipped == 0 {
                    "Automix finished".into()
                } else {
                    format!("Automix finished · {} skipped", run.skipped)
                });
                true
            }
            Ok(step) => {
                self.automix.run = Some(run);
                step == Step::Changed
            }
            Err(message) => {
                self.automix.load = None;
                if run.current.is_none() {
                    self.crossfader = run.previous_crossfader;
                    self.update_volumes();
                }
                self.automix.message = Some(message);
                true
            }
        }
    }

    fn advance_run(&mut self, run: &mut Run, output: &mut AudioOutput) -> Result<Step, String> {
        if self.channels.iter().any(|channel| {
            channel.load.is_some() || channel.transport.reversing() || channel.transport.is_synced()
        }) {
            return Err("Automix stopped · manual control".into());
        }

        let incoming = run.ready();
        let Some(current) = run.current else {
            if self
                .channels
                .iter()
                .any(|channel| channel.transport.is_playing())
            {
                return Err("Automix stopped · manual control".into());
            }
            if let Some((incoming, _)) = incoming {
                self.move_mix(incoming.side, 1.0);
                self.launch_automix(incoming.side, 0, output)?;
                self.target = incoming.side;
                run.promote(incoming);
                return Ok(Step::Changed);
            }
            return Ok(if run.exhausted() {
                Step::Finished
            } else {
                Step::Waiting
            });
        };

        let deck = &self.channels[current.side as usize];
        let track = deck.loaded.as_ref().ok_or("Automix track was unloaded")?;
        let frame = deck.transport.frame();
        let end = track.audio.frames;
        if deck.transport.loop_frames().is_some() || (!deck.transport.is_playing() && frame < end) {
            return Err("Automix stopped · manual control".into());
        }
        let other = &self.channels[current.side.other() as usize];
        if other.transport.is_playing() != run.fade.is_some() {
            return Err("Automix stopped · manual control".into());
        }
        if let Some((incoming, points)) = incoming {
            let next = other.loaded.as_ref().ok_or("Automix track was unloaded")?;
            if frame >= end || run.fade.as_ref().is_some_and(|fade| frame >= fade.end) {
                let entry = Transition::plan(&track.audio, &next.audio, points).entry;
                self.move_mix(incoming.side, 1.0);
                if run.fade.is_none() {
                    self.launch_automix(incoming.side, entry, output)?;
                }
                self.channels[current.side as usize].transport.park();
                self.target = incoming.side;
                run.promote(incoming);
                return Ok(Step::Changed);
            }

            if let Some(fade) = &run.fade {
                let progress =
                    frame.saturating_sub(fade.start) as f32 / (fade.end - fade.start) as f32;
                return Ok(if self.move_mix(incoming.side, progress) {
                    Step::Changed
                } else {
                    Step::Waiting
                });
            }

            let planned = Transition::plan(&track.audio, &next.audio, points);
            if frame >= planned.start {
                let fade_end = if planned.linked {
                    end.min(frame.saturating_add(planned.fade_frames.max(1)))
                } else {
                    end
                };
                self.launch_automix(incoming.side, planned.entry, output)?;
                run.fade = Some(Fade {
                    start: frame,
                    end: fade_end,
                });
                return Ok(Step::Changed);
            }
        }
        Ok(if frame >= end && run.exhausted() {
            Step::Finished
        } else {
            Step::Waiting
        })
    }
}

fn read_track(catalog: &Path, id: i64) -> Result<LoadedTrack, String> {
    let track = catalog_track_by_id(catalog, id)
        .map_err(|error| error.to_string())?
        .ok_or("Track is no longer in the catalog")?;
    let preparation = catalog_track_preparation(catalog, track.id)
        .map(sorted_preparation)
        .map_err(|error| format!("Could not read preparation: {error}"))?;
    let track = TrackRow::from(track);
    let Media::Local(path) = &track.media else {
        return Err(format!("{} has no available local audio", track.title));
    };
    let audio = PreviewAudio::from_file(path)
        .map_err(|error| format!("Could not decode {}: {error}", track.title))?;
    Ok(LoadedTrack {
        track,
        audio,
        preparation: Some(preparation),
    })
}

impl PreviewDeck {
    pub(in crate::desktop) fn tick_automix(&mut self, cx: &mut Context<Self>) -> bool {
        let changed = self.performance.advance_automix(&mut self.output);
        let Some((request, previous)) = self.performance.automix.run.as_mut().and_then(|run| {
            let previous = run.current.map(|current| current.track);
            run.next_request().map(|request| (request, previous))
        }) else {
            return changed;
        };
        let catalog = self.library.path.clone();
        let task = cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let ready = read_track(&catalog, request.track)?;
                    let points = previous.and_then(|outgoing| {
                        read_rehearsal(&catalog, [outgoing, request.track])
                            .ok()
                            .flatten()
                    });
                    Ok((ready, points))
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                if !deck
                    .performance
                    .automix
                    .run
                    .as_ref()
                    .is_some_and(|run| run.matches(request))
                {
                    return;
                }
                let Some(load) = deck.performance.automix.load.take() else {
                    return;
                };
                let result = result.and_then(|(mut ready, points)| {
                    load.apply_to_decoded(&mut ready);
                    if deck.accept_performance(
                        request.side,
                        ready.track,
                        ready.audio,
                        ready.preparation,
                        cx,
                    ) {
                        Ok(points)
                    } else {
                        Err(format!("{} is busy", request.side.deck()))
                    }
                });
                deck.performance.loaded_automix(request, result);
                cx.notify();
            });
        });
        self.performance.automix.load =
            Some(PendingLoad::new(task, TrackId::Catalog(request.track)));
        true
    }

    fn toggle_automix(&mut self, cx: &mut Context<Self>) {
        if self.output.route().is_external() {
            return;
        }
        if self.performance.automix.run.is_some() {
            self.performance.stop_automix();
        } else if let Err(message) = self.performance.start_automix(self.automix_queue()) {
            self.performance.automix.message = Some(message.into());
        }
        cx.notify();
    }

    pub(super) fn render_automix_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.performance.automix.run.is_some();
        let label = if running {
            "Stop Automix"
        } else {
            "Start Automix"
        };
        let hint = if running {
            "Pause the Automix decks and return the crossfader"
        } else {
            "Mix the tracks in Set queue"
        };
        let order = self.performance.automix.order;
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                header_button("automix-toggle", label)
                    .h_7()
                    .text_xs()
                    .when(running, |button| button.text_color(rgb(ACCENT)))
                    .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
                    .on_click(cx.listener(|deck, _, _, cx| deck.toggle_automix(cx))),
            )
            .when(!running && !self.performance.layout.four(), |row| {
                row.child(
                    header_button("automix-order", order.label())
                        .h_7()
                        .text_xs()
                        .tooltip(|_, cx| cx.new(|_| ControlHint("Change Automix order")).into())
                        .on_click(cx.listener(|deck, _, _, cx| {
                            let mode = &mut deck.performance.automix.order;
                            *mode = mode.next();
                            cx.notify();
                        })),
                )
            })
    }

    pub(super) fn render_automix_status(&self) -> impl IntoElement {
        let automix = &self.performance.automix;
        let position = automix.run.as_ref().map(|run| {
            if let Some(current) = run.current {
                format!("Automix · {} of {}", current.index + 1, run.queue.len())
            } else {
                "Automix · Loading".into()
            }
        });
        div().when(position.is_some() || automix.message.is_some(), |row| {
            row.flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .text_xs()
                .when_some(position, |row, label| {
                    row.child(div().text_color(rgb(MUTED)).child(label))
                })
                .when_some(automix.message.clone(), |row, message| {
                    row.child(div().truncate().text_color(rgb(WARNING)).child(message))
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use rodio::nz;

    use super::*;
    use crate::fixture::FIXTURE_TRACKS;

    fn write_wav(path: &Path, sample: f32) {
        let mut writer = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 8_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for _ in 0..8_000 {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }

    fn install(performance: &mut Performance, dir: &Path, sample: f32) -> Request {
        let request = performance
            .automix
            .run
            .as_mut()
            .unwrap()
            .next_request()
            .unwrap();
        let path = dir.join(format!("{}.wav", request.index));
        write_wav(&path, sample);
        assert!(performance.replace_track(
            request.side,
            TrackRow::fixture(FIXTURE_TRACKS[request.index]),
            PreviewAudio::from_file(&path).unwrap(),
            None,
        ));
        performance.loaded_automix(request, Ok(None));
        request
    }

    #[test]
    fn ordered_queue_crossfades_three_tracks_through_both_decks() {
        let dir = tempfile::tempdir().unwrap();
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(8_000));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = Performance::default();
        performance.start_automix(vec![41, 17, 41]).unwrap();

        let first = install(&mut performance, dir.path(), 0.2);
        assert_eq!((first.side, first.track), (Side::A, 41));
        assert!(performance.advance_automix(&mut output));
        assert_eq!(performance.crossfader, 0.0);

        let second = install(&mut performance, dir.path(), 0.6);
        assert_eq!((second.side, second.track), (Side::B, 17));
        assert_eq!(samples.by_ref().nth(5_999), Some(0.2));
        assert!(performance.advance_automix(&mut output));
        samples.by_ref().take(1_000).for_each(drop);
        performance.advance_automix(&mut output);
        assert!((samples.by_ref().nth(999).unwrap() - 0.4).abs() < 1e-6);
        assert!(performance.advance_automix(&mut output));
        assert!(!performance.channels[0].transport.is_playing());
        assert_eq!(performance.crossfader, 1.0);

        let third = install(&mut performance, dir.path(), 0.4);
        assert_eq!((third.side, third.track), (Side::A, 41));
        assert_eq!(samples.by_ref().nth(3_999), Some(0.6));
        assert!(performance.advance_automix(&mut output));
        samples.by_ref().take(1_000).for_each(drop);
        performance.advance_automix(&mut output);
        assert!((samples.by_ref().nth(999).unwrap() - 0.5).abs() < 1e-6);
        assert!(performance.advance_automix(&mut output));
        assert!(!performance.channels[1].transport.is_playing());
        assert_eq!(performance.crossfader, 0.0);

        assert_eq!(samples.by_ref().nth(5_999), Some(0.4));
        assert!(performance.advance_automix(&mut output));
        assert!(performance.automix.run.is_none());
        assert_eq!(performance.crossfader, 0.5);
        performance.tick(0.0);
        assert!(!performance.channels[0].transport.is_playing());
    }

    #[test]
    fn automix_follows_swapped_buses_and_the_selected_curve() {
        use super::super::CrossfaderCurve;

        let dir = tempfile::tempdir().unwrap();
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(8_000));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = Performance::default();
        performance.set_assignment(Side::A, CrossfaderAssignment::B);
        assert!(performance.start_automix(vec![41, 17]).is_err());
        performance.set_assignment(Side::B, CrossfaderAssignment::Thru);
        assert!(performance.start_automix(vec![41, 17]).is_err());
        performance.set_assignment(Side::B, CrossfaderAssignment::A);
        performance.set_curve(CrossfaderCurve::EqualPower);
        performance.start_automix(vec![41, 17]).unwrap();

        install(&mut performance, dir.path(), 0.2);
        assert!(performance.advance_automix(&mut output));
        assert_eq!(performance.crossfader, 1.0);
        install(&mut performance, dir.path(), 0.6);
        assert_eq!(samples.by_ref().nth(5_999), Some(0.2));
        assert!(performance.advance_automix(&mut output));
        samples.by_ref().take(1_000).for_each(drop);
        assert!(performance.advance_automix(&mut output));
        let expected = 0.8 * std::f32::consts::FRAC_1_SQRT_2;
        assert!((samples.by_ref().nth(999).unwrap() - expected).abs() < 1e-6);
        assert!(performance.advance_automix(&mut output));
        assert_eq!(performance.crossfader, 0.0);
        assert_eq!(samples.next(), Some(0.6));

        performance.set_curve(CrossfaderCurve::Cut);
        assert!(!performance.automix.active());
        assert!(
            performance.channels[Side::B as usize]
                .transport
                .is_playing()
        );
        assert_eq!(performance.channel_gain(Side::B), 1.0);
    }

    #[test]
    fn automix_starts_incoming_at_the_saved_pair_and_finishes_the_fade_early() {
        let dir = tempfile::tempdir().unwrap();
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(8_000));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = Performance::default();
        performance.start_automix(vec![41, 17]).unwrap();

        install(&mut performance, dir.path(), 0.2);
        assert!(performance.advance_automix(&mut output));
        let incoming = install(&mut performance, dir.path(), 0.6);
        performance.loaded_automix(incoming, Ok(Some([375_000, 500_000])));

        assert_eq!(samples.by_ref().nth(2_998), Some(0.2));
        assert!(!performance.advance_automix(&mut output));
        assert!(!performance.channels[1].transport.is_playing());
        assert_eq!(samples.next(), Some(0.2));
        assert!(performance.advance_automix(&mut output));
        assert_eq!(performance.channels[1].transport.frame(), 4_000);

        samples.by_ref().take(500).for_each(drop);
        assert!(performance.advance_automix(&mut output));
        assert!((performance.crossfader - 0.5).abs() < 1e-6);
        assert!((samples.by_ref().nth(499).unwrap() - 0.4).abs() < 1e-6);
        assert!(performance.advance_automix(&mut output));
        assert!(!performance.channels[0].transport.is_playing());
        assert_eq!(performance.channels[0].transport.frame(), 4_000);
        assert_eq!(performance.crossfader, 1.0);
        assert_eq!(samples.next(), Some(0.6));
    }

    #[test]
    fn repeat_wraps_and_stops_after_every_entry_becomes_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let (mixer, _) = rodio::mixer::mixer(nz!(1), nz!(8_000));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = Performance::default();
        performance.automix.order = AutomixOrder::Repeat;
        performance.start_automix(vec![41]).unwrap();

        let first = install(&mut performance, dir.path(), 0.2);
        assert!(performance.advance_automix(&mut output));
        let repeated = performance
            .automix
            .run
            .as_mut()
            .unwrap()
            .next_request()
            .unwrap();
        assert_eq!(
            (repeated.side, repeated.track, repeated.index),
            (Side::B, first.track, first.index)
        );
        performance.loaded_automix(repeated, Err("Missing".into()));
        let run = performance.automix.run.as_mut().unwrap();
        assert_eq!(run.next_request(), None);
        assert!(run.exhausted());
    }

    #[test]
    fn shuffle_preserves_membership_and_repeated_entries() {
        let mut performance = Performance::default();
        performance.automix.order = AutomixOrder::Shuffle;
        performance.start_automix(vec![7, 15, 7, 8]).unwrap();
        let mut order = performance.automix.run.unwrap().queue;
        order.sort_unstable();
        assert_eq!(order, [7, 7, 8, 15]);
    }

    #[test]
    fn catalog_preload_resolves_the_audio_and_reports_unavailable_media() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("catalog.sqlite");
        let playlist = crate::create_native_playlist(&catalog, "Set").unwrap();
        let audio = dir.path().join("shot.wav");
        write_wav(&audio, 0.2);
        crate::add_local_audio(&catalog, playlist, std::slice::from_ref(&audio)).unwrap();
        let row = crate::catalog_playlist_tracks(&catalog, playlist)
            .unwrap()
            .pop()
            .unwrap();

        let ready = read_track(&catalog, row.id).unwrap();
        assert_eq!(ready.audio.frames, 8_000);
        assert!(ready.preparation.is_some());
        std::fs::remove_file(audio).unwrap();
        assert!(read_track(&catalog, row.id).is_err());
    }

    #[test]
    fn missing_tracks_preserve_order_and_manual_stop_rejects_a_stale_load() {
        let dir = tempfile::tempdir().unwrap();
        let (mixer, mut samples) = rodio::mixer::mixer(nz!(1), nz!(8_000));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut performance = Performance::default();
        performance.start_automix(vec![3, 4, 5]).unwrap();
        let missing = performance
            .automix
            .run
            .as_mut()
            .unwrap()
            .next_request()
            .unwrap();
        performance.loaded_automix(missing, Err("Missing".into()));
        let playable = install(&mut performance, dir.path(), 0.4);
        assert_eq!((playable.side, playable.track), (Side::A, 4));
        assert!(performance.advance_automix(&mut output));
        assert!(performance.start_automix(vec![12]).is_err());
        assert!(samples.by_ref().take(50).all(|sample| sample == 0.4));

        let stale = performance
            .automix
            .run
            .as_mut()
            .unwrap()
            .next_request()
            .unwrap();
        performance.stop_automix();
        assert!(!performance.channels[0].transport.is_playing());
        assert_eq!(performance.crossfader, 0.5);
        performance.start_automix(vec![12]).unwrap();
        let current = performance
            .automix
            .run
            .as_mut()
            .unwrap()
            .next_request()
            .unwrap();
        performance.loaded_automix(stale, Err("Stale".into()));
        assert!(performance.automix.run.as_ref().unwrap().matches(current));
        assert!(performance.automix.message.is_none());
    }
}
