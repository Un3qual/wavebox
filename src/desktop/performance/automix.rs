use std::{path::Path, sync::Arc};

use gpui::{Context, IntoElement, Task, div, prelude::*, rgb};

use crate::{TrackPreparation, catalog::catalog_track_by_id, catalog_track_preparation};

use super::{
    super::{
        ACCENT, MUTED, Media, PreviewDeck, TrackRow, WARNING,
        audio::{AudioOutput, PreviewAudio},
        header_button,
        style::ControlHint,
    },
    Performance, Side, sorted_preparation,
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
}

struct Run {
    generation: usize,
    queue: Vec<i64>,
    next: usize,
    current: Option<Request>,
    pending: Option<Pending>,
    fade_start: Option<usize>,
    previous_crossfader: f32,
    skipped: usize,
}

impl Run {
    fn next_request(&mut self) -> Option<Request> {
        if self.pending.is_some() {
            return None;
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
        });
        Some(request)
    }

    fn matches(&self, request: Request) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.request == request)
    }

    fn ready(&self) -> Option<Request> {
        self.pending
            .as_ref()
            .filter(|pending| pending.ready)
            .map(|pending| pending.request)
    }

    fn exhausted(&self) -> bool {
        self.pending.is_none() && self.next == self.queue.len()
    }

    fn promote(&mut self, request: Request) {
        self.current = Some(request);
        self.pending = None;
        self.fade_start = None;
    }
}

#[derive(Default)]
pub(super) struct Automix {
    run: Option<Run>,
    generation: usize,
    load: Option<Task<()>>,
    message: Option<String>,
}

#[derive(PartialEq)]
enum Step {
    Waiting,
    Changed,
    Finished,
}

impl Performance {
    fn start_automix(&mut self, queue: Vec<i64>) -> Result<(), &'static str> {
        if self.layout.four() {
            return Err("Switch to two decks to start Automix");
        }
        if queue.is_empty() {
            return Err("Add tracks to Set queue to start Automix");
        }
        if self.channels.iter().any(|channel| {
            channel.load.is_some()
                || channel.transport.is_playing()
                || channel.transport.reversing()
                || channel.transport.is_synced()
        }) {
            return Err("Pause both decks in forward mode and release Beat Sync to start Automix");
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
            fade_start: None,
            previous_crossfader: self.crossfader,
            skipped: 0,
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

    fn loaded_automix(&mut self, request: Request, result: Result<(), String>) {
        let Some(run) = self.automix.run.as_mut().filter(|run| run.matches(request)) else {
            return;
        };
        self.automix.load = None;
        match result {
            Ok(()) => {
                if let Some(pending) = &mut run.pending {
                    pending.ready = true;
                }
            }
            Err(error) => {
                run.pending = None;
                run.skipped += 1;
                self.automix.message = Some(format!(
                    "Skipped queue track {} · {error}",
                    request.index + 1
                ));
            }
        }
    }

    fn move_mix(&mut self, side: Side, progress: f32) -> bool {
        let position = match side {
            Side::A | Side::C => 1.0 - progress,
            Side::B | Side::D => progress,
        };
        if position == self.crossfader {
            return false;
        }
        self.crossfader = position;
        self.update_volumes();
        true
    }

    fn launch_automix(&mut self, side: Side, output: &mut AudioOutput) -> Result<(), String> {
        let channel = &mut self.channels[side as usize];
        let track = channel
            .loaded
            .as_ref()
            .ok_or("Automix track was unloaded")?;
        channel
            .transport
            .launch(0, &track.audio, output)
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
            if let Some(incoming) = incoming {
                self.move_mix(incoming.side, 1.0);
                self.launch_automix(incoming.side, output)?;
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
        if other.transport.is_playing() != run.fade_start.is_some() {
            return Err("Automix stopped · manual control".into());
        }
        if let Some(incoming) = incoming {
            if frame >= end {
                self.move_mix(incoming.side, 1.0);
                if run.fade_start.is_none() {
                    self.launch_automix(incoming.side, output)?;
                }
                self.channels[current.side as usize].transport.park();
                self.target = incoming.side;
                run.promote(incoming);
                return Ok(Step::Changed);
            }

            if let Some(start) = run.fade_start {
                let progress = frame.saturating_sub(start) as f32 / (end - start) as f32;
                return Ok(if self.move_mix(incoming.side, progress) {
                    Step::Changed
                } else {
                    Step::Waiting
                });
            }

            let next = other.loaded.as_ref().ok_or("Automix track was unloaded")?;
            let source_rate = f64::from(track.audio.sample_rate.get());
            let incoming_seconds =
                next.audio.frames as f64 / f64::from(next.audio.sample_rate.get());
            let fade_seconds = MAX_FADE_SECONDS.min(incoming_seconds / 4.0);
            let fade_frames = (fade_seconds * source_rate).round() as usize;
            let fade_frames = fade_frames.min(end / 4);
            if frame >= end - fade_frames {
                self.launch_automix(incoming.side, output)?;
                run.fade_start = Some(frame);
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

struct ReadyTrack {
    track: TrackRow,
    audio: PreviewAudio,
    preparation: Option<Arc<TrackPreparation>>,
}

fn read_track(catalog: &Path, id: i64) -> Result<ReadyTrack, String> {
    let track = catalog_track_by_id(catalog, id)
        .map_err(|error| error.to_string())?
        .ok_or("Track is no longer in the catalog")?;
    let preparation = catalog_track_preparation(catalog, track.id)
        .ok()
        .map(sorted_preparation);
    let track = TrackRow::from(track);
    let Media::Local(path) = &track.media else {
        return Err(format!("{} has no available local audio", track.title));
    };
    let audio = PreviewAudio::from_file(path)
        .map_err(|error| format!("Could not decode {}: {error}", track.title))?;
    Ok(ReadyTrack {
        track,
        audio,
        preparation,
    })
}

impl PreviewDeck {
    pub(in crate::desktop) fn tick_automix(&mut self, cx: &mut Context<Self>) -> bool {
        let changed = self.performance.advance_automix(&mut self.output);
        let Some(request) = self
            .performance
            .automix
            .run
            .as_mut()
            .and_then(Run::next_request)
        else {
            return changed;
        };
        let catalog = self.library.path.clone();
        let task = cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { read_track(&catalog, request.track) })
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
                let result = result.and_then(|ready| {
                    if deck.accept_performance(
                        request.side,
                        ready.track,
                        ready.audio,
                        ready.preparation,
                        cx,
                    ) {
                        Ok(())
                    } else {
                        Err(format!("{} is busy", request.side.deck()))
                    }
                });
                deck.performance.loaded_automix(request, result);
                cx.notify();
            });
        });
        self.performance.automix.load = Some(task);
        true
    }

    fn toggle_automix(&mut self, cx: &mut Context<Self>) {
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
            "Mix tracks in Set queue order"
        };
        header_button("automix-toggle", label)
            .h_7()
            .text_xs()
            .when(running, |button| button.text_color(rgb(ACCENT)))
            .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
            .on_click(cx.listener(|deck, _, _, cx| deck.toggle_automix(cx)))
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
        performance.loaded_automix(request, Ok(()));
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
