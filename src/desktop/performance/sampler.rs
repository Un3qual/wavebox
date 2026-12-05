mod sequence;

use std::{path::Path, time::Instant};

use gpui::{Context, IntoElement, MouseButton, Task, div, prelude::*, px, rgb};
use rodio::{Player, buffer::SamplesBuffer};

use crate::catalog::{
    Result, catalog_track_by_id,
    sampler::{
        BANK_COUNT, PAD_COUNT, PadAssignment, PlaybackMode, SampleRegion, assign, read, set_mode,
    },
};

use super::{
    super::{
        ACCENT, LINE, MUTED, Media, SELECTED, WARNING, WELL,
        audio::{
            AudioOutput,
            sampler::{decode, play},
        },
        style::ControlHint,
    },
    Fader, PreviewDeck, TrackId, TrackRow, header_button,
};

struct Assignment {
    title: String,
    mode: PlaybackMode,
    clip: Result<SamplesBuffer>,
}

fn load_assignment(path: &Path, assignment: PadAssignment) -> Result<Assignment> {
    let track =
        catalog_track_by_id(path, assignment.track_id)?.ok_or("Catalog track no longer exists")?;
    let title = track.display_title().to_owned();
    let clip = track
        .local_path
        .as_deref()
        .ok_or_else(|| "Catalog track has no local audio".into())
        .and_then(|path| decode(Path::new(path), assignment.region));
    Ok(Assignment {
        title,
        mode: assignment.mode,
        clip,
    })
}

fn restore(path: &Path, bank: usize) -> Result<[Option<Assignment>; PAD_COUNT]> {
    Ok(read(path, bank)?.map(|assignment| {
        assignment.map(|assignment| {
            load_assignment(path, assignment).unwrap_or_else(|error| Assignment {
                title: "Unavailable track".into(),
                mode: assignment.mode,
                clip: Err(error),
            })
        })
    }))
}

#[derive(Default)]
struct Pad {
    assignment: Option<Assignment>,
    voice: Option<Player>,
    busy: bool,
}

impl Pad {
    fn playing(&self) -> bool {
        self.voice.as_ref().is_some_and(|voice| !voice.empty())
    }

    fn mode(&self) -> PlaybackMode {
        self.assignment
            .as_ref()
            .map_or(PlaybackMode::OneShot, |assignment| assignment.mode)
    }

    fn stop(&mut self) -> bool {
        if let Some(voice) = self.voice.take() {
            voice.stop();
            true
        } else {
            false
        }
    }

    fn trigger(&mut self, output: &mut AudioOutput, level: f32) -> Result<bool> {
        let Some(Assignment {
            clip: Ok(clip),
            mode,
            ..
        }) = &self.assignment
        else {
            return Ok(false);
        };
        if *mode == PlaybackMode::Loop && self.playing() {
            self.stop();
            return Ok(false);
        }
        let voice = play(clip, output, level, *mode)?;
        self.stop();
        self.voice = Some(voice);
        Ok(true)
    }
}

#[derive(Clone, Copy)]
enum PadEdit {
    Assignment(Option<PadAssignment>),
    Mode(PlaybackMode),
}

pub(super) struct Sampler {
    pads: [Pad; PAD_COUNT],
    bank: usize,
    bank_generation: usize,
    bank_task: Option<Task<()>>,
    sequence: sequence::Sequencer,
    level: f32,
    pub(super) open: bool,
    restored: bool,
    restoring: bool,
    message: Option<String>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            pads: Default::default(),
            bank: 0,
            bank_generation: 0,
            bank_task: None,
            sequence: sequence::Sequencer::default(),
            level: 0.5,
            open: false,
            restored: false,
            restoring: false,
            message: None,
        }
    }
}

impl Sampler {
    pub(super) fn uses_output(&self) -> bool {
        self.sequence.playing() || self.pads.iter().any(Pad::playing)
    }

    fn can_load_bank(&self, bank: usize) -> bool {
        bank < BANK_COUNT
            && (bank != self.bank || (!self.restored && !self.restoring))
            && self.pads.iter().all(|pad| !pad.busy)
    }

    fn begin_bank_load(&mut self, bank: usize) -> Option<usize> {
        if !self.can_load_bank(bank) {
            return None;
        }
        self.park();
        self.bank_task = None;
        self.pads = Default::default();
        self.bank = bank;
        self.bank_generation = self.bank_generation.wrapping_add(1);
        self.restored = false;
        self.restoring = true;
        self.message = None;
        Some(self.bank_generation)
    }

    fn finish_bank_load(
        &mut self,
        generation: usize,
        result: Result<[Option<Assignment>; PAD_COUNT]>,
    ) -> bool {
        if generation != self.bank_generation || !self.restoring {
            return false;
        }
        self.bank_task = None;
        self.restoring = false;
        match result {
            Ok(assignments) => {
                self.restored = true;
                for (pad, assignment) in self.pads.iter_mut().zip(assignments) {
                    pad.assignment = assignment;
                }
            }
            Err(error) => self.message = Some(format!("Could not read sampler bank: {error}")),
        }
        true
    }

    pub(super) fn park(&mut self) {
        self.sequence.park();
        for pad in &mut self.pads {
            pad.stop();
        }
    }

    pub(super) fn release_gates(&mut self) -> bool {
        let mut released = false;
        for pad in &mut self.pads {
            if pad.mode() == PlaybackMode::Gate {
                released |= pad.stop();
            }
        }
        released
    }

    pub(super) fn tick(&mut self) -> bool {
        let mut changed = self.sequence.tick(Instant::now());
        for pad in &mut self.pads {
            if pad.voice.as_ref().is_some_and(Player::empty) {
                pad.voice = None;
                changed = true;
            }
        }
        changed
    }

    pub(super) fn set_level(&mut self, level: f32) {
        self.level = level;
        self.sequence.set_level(level);
        for pad in &self.pads {
            if let Some(voice) = &pad.voice {
                voice.set_volume(level);
            }
        }
    }
}

impl PreviewDeck {
    fn toggle_sampler(&mut self, cx: &mut Context<Self>) {
        let sampler = &mut self.performance.sampler;
        sampler.open = !sampler.open;
        let bank = sampler.bank;
        if sampler.open {
            self.load_sampler_bank(bank, cx);
        } else {
            sampler.release_gates();
        }
        cx.notify();
    }

    fn load_sampler_bank(&mut self, bank: usize, cx: &mut Context<Self>) {
        let Some(generation) = self.performance.sampler.begin_bank_load(bank) else {
            return;
        };
        let catalog = self.library.path.clone();
        self.performance.sampler.bank_task = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { restore(&catalog, bank) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                if deck
                    .performance
                    .sampler
                    .finish_bank_load(generation, result)
                {
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn sampler_selection(&self) -> Option<i64> {
        match self.selected_track()? {
            TrackRow {
                id: TrackId::Catalog(id),
                media: Media::Local(_),
                ..
            } => Some(id),
            _ => None,
        }
    }

    fn sampler_loop_selection(&self) -> Option<PadAssignment> {
        let channel = &self.performance.channels[self.performance.target as usize];
        let loaded = channel.loaded.as_ref().filter(|_| channel.load.is_none())?;
        let (TrackId::Catalog(track_id), Media::Local(_)) = (loaded.track.id, &loaded.track.media)
        else {
            return None;
        };
        let range = channel.transport.loop_frames()?;
        let time_at = |frame| i64::try_from(loaded.audio.duration_at(frame).as_micros()).ok();
        Some(PadAssignment {
            track_id,
            mode: PlaybackMode::Loop,
            region: Some(SampleRegion {
                start_us: time_at(range.start)?,
                end_us: time_at(range.end)?,
            }),
        })
    }

    fn edit_sampler_pad(&mut self, index: usize, edit: PadEdit, cx: &mut Context<Self>) {
        let sampler = &mut self.performance.sampler;
        let bank = sampler.bank;
        let generation = sampler.bank_generation;
        let pad = &mut sampler.pads[index];
        if !sampler.restored || pad.busy {
            return;
        }
        pad.busy = true;
        sampler.message = None;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match edit {
                        PadEdit::Assignment(assignment) => {
                            let decoded = assignment
                                .map(|assignment| load_assignment(&catalog, assignment))
                                .transpose()?;
                            if let Some(ref decoded) = decoded {
                                decoded.clip.as_ref().map_err(|error| {
                                    format!("Could not decode {}: {error}", decoded.title)
                                })?;
                            }
                            assign(&catalog, bank, index, assignment)?;
                            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(decoded)
                        }
                        PadEdit::Mode(mode) => {
                            set_mode(&catalog, bank, index, mode)?;
                            Ok(None)
                        }
                    }
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let sampler = &mut deck.performance.sampler;
                if sampler.bank_generation != generation {
                    return;
                }
                let pad = &mut sampler.pads[index];
                pad.busy = false;
                match result {
                    Ok(assignment) => {
                        pad.stop();
                        match edit {
                            PadEdit::Assignment(_) => {
                                pad.assignment = assignment;
                                sampler.sequence.park();
                            }
                            PadEdit::Mode(mode) => {
                                if let Some(assignment) = &mut pad.assignment {
                                    assignment.mode = mode;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        sampler.message =
                            Some(format!("Could not update pad {}: {error}", index + 1))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn play_sampler_pad(&mut self, index: usize, cx: &mut Context<Self>) {
        let sampler = &mut self.performance.sampler;
        let pad = &mut sampler.pads[index];
        if !sampler.restored || pad.busy {
            return;
        }
        match pad.trigger(&mut self.output, sampler.level) {
            Ok(started) => {
                if started {
                    sampler.sequence.hit(index, Instant::now());
                    self.performance.output_error = None;
                }
                sampler.message = None;
            }
            Err(error) => sampler.message = Some(format!("Sampler playback failed: {error}")),
        }
        cx.notify();
    }

    fn release_sampler_pad(&mut self, index: usize, cx: &mut Context<Self>) {
        let pad = &mut self.performance.sampler.pads[index];
        if pad.mode() == PlaybackMode::Gate && pad.stop() {
            cx.notify();
        }
    }

    pub(super) fn render_sampler_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sequence = &self.performance.sampler.sequence;
        let label = if sequence.playing() {
            "Sampler · Playing"
        } else if sequence.recording() {
            "Sampler · Recording"
        } else {
            "Sampler"
        };
        header_button("sampler-toggle", label)
            .h_6()
            .text_xs()
            .when(self.performance.sampler.open, |button| {
                button.bg(rgb(SELECTED))
            })
            .on_click(cx.listener(|deck, _, _, cx| deck.toggle_sampler(cx)))
    }

    pub(super) fn render_sampler(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sampler = &self.performance.sampler;
        let has_selection = self.sampler_selection().is_some();
        let has_loop = self.sampler_loop_selection().is_some();
        let message = if sampler.restoring {
            Some(format!("Loading Bank {}…", sampler.bank + 1))
        } else {
            sampler.message.clone()
        };
        let banks = div()
            .flex()
            .items_center()
            .gap_1()
            .children((0..BANK_COUNT).map(|bank| {
                let ready = sampler.can_load_bank(bank);
                header_button(("sampler-bank", bank), format!("Bank {}", bank + 1))
                    .h_6()
                    .px_1p5()
                    .text_xs()
                    .flex_none()
                    .when(sampler.bank == bank, |button| button.bg(rgb(SELECTED)))
                    .when(!ready && sampler.bank != bank, |button| {
                        button.opacity(0.45)
                    })
                    .when(ready, |button| {
                        button.on_click(cx.listener(move |deck, _, _, cx| {
                            deck.load_sampler_bank(bank, cx);
                        }))
                    })
            }));
        let controls = div()
            .flex()
            .items_center()
            .gap_2()
            .child(banks)
            .child(div().text_xs().text_color(rgb(MUTED)).child("Level"))
            .child(
                div()
                    .w(px(76.0))
                    .child(self.mixer_slider(Fader::Sampler, sampler.level, cx)),
            )
            .child(
                div()
                    .min_w(px(30.0))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("{:.0}%", sampler.level * 100.0)),
            )
            .child(pad_button(
                "sampler-stop-all",
                "Stop all",
                "Stop all sampler pads",
                sampler.sequence.playing()
                    || sampler.sequence.recording()
                    || sampler.pads.iter().any(Pad::playing),
                |deck, cx| {
                    deck.performance.sampler.park();
                    cx.notify();
                },
                cx,
            ))
            .when_some(message, |row, message| {
                row.child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(WARNING))
                        .child(message),
                )
            });
        let pads =
            (0..PAD_COUNT).map(|pad| self.render_sampler_pad(pad, has_selection, has_loop, cx));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(rgb(LINE))
            .bg(rgb(WELL))
            .child(controls)
            .child(div().flex().gap_2().children(pads))
            .child(self.render_sequence(cx))
    }

    fn render_sampler_pad(
        &self,
        index: usize,
        has_selection: bool,
        has_loop: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let sampler = &self.performance.sampler;
        let pad = &sampler.pads[index];
        let assigned = pad.assignment.is_some();
        let ready = sampler.restored && !pad.busy;
        let playable = pad
            .assignment
            .as_ref()
            .is_some_and(|assignment| assignment.clip.is_ok());
        let name = match &pad.assignment {
            _ if pad.busy => "Loading…",
            Some(assignment) => assignment.title.as_str(),
            None => "Empty",
        };
        let mode = pad.mode();
        let (label, next, play_hint) = match mode {
            PlaybackMode::OneShot => (
                "One-shot",
                PlaybackMode::Gate,
                "Play the sample once. Click again to retrigger.",
            ),
            PlaybackMode::Gate => ("Gate", PlaybackMode::Loop, "Hold to play. Release to stop."),
            PlaybackMode::Loop => (
                "Loop",
                PlaybackMode::OneShot,
                "Click to start or stop repeating the sample.",
            ),
        };
        let hint = if playable {
            play_hint
        } else if assigned {
            "Sample unavailable. Assign a local track to replace it."
        } else {
            "Select a local catalog track and choose Assign."
        };
        let play_button = header_button(PLAY_IDS[index], format!("{} · {name}", index + 1))
            .flex_1()
            .min_w_0()
            .justify_start()
            .h_6()
            .px_2()
            .text_xs()
            .truncate()
            .when(pad.playing(), |button| {
                button.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
            })
            .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
            .when(!playable || !ready, |button| button.opacity(0.45))
            .when(playable && ready && mode == PlaybackMode::Gate, |button| {
                button.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |deck, _, _, cx| deck.play_sampler_pad(index, cx)),
                )
            })
            .when(mode == PlaybackMode::Gate, |button| {
                button
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |deck, _, _, cx| {
                            deck.release_sampler_pad(index, cx);
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |deck, _, _, cx| {
                            deck.release_sampler_pad(index, cx);
                        }),
                    )
            })
            .when(playable && ready && mode != PlaybackMode::Gate, |button| {
                button.on_click(cx.listener(move |deck, _, _, cx| deck.play_sampler_pad(index, cx)))
            });
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(play_button)
                    .child(pad_button(
                        ASSIGN_IDS[index],
                        "Assign",
                        "Assign the selected local catalog track",
                        ready && has_selection,
                        move |deck, cx| {
                            if let Some(track) = deck.sampler_selection() {
                                let assignment = PadAssignment::one_shot(track);
                                deck.edit_sampler_pad(
                                    index,
                                    PadEdit::Assignment(Some(assignment)),
                                    cx,
                                );
                            }
                        },
                        cx,
                    ))
                    .child(pad_button(
                        CLEAR_IDS[index],
                        "Clear",
                        "Remove this pad assignment",
                        ready && assigned,
                        move |deck, cx| deck.edit_sampler_pad(index, PadEdit::Assignment(None), cx),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(pad_button(
                        ("sample-mode", index),
                        label,
                        "Cycle the pad mode through One-shot, Gate, and Loop",
                        ready && assigned,
                        move |deck, cx| deck.edit_sampler_pad(index, PadEdit::Mode(next), cx),
                        cx,
                    ))
                    .child(pad_button(
                        ("sample-capture", index),
                        "Capture loop",
                        "Assign the active loop on the target deck, up to 10 seconds",
                        ready && has_loop,
                        move |deck, cx| {
                            if let Some(assignment) = deck.sampler_loop_selection() {
                                deck.edit_sampler_pad(
                                    index,
                                    PadEdit::Assignment(Some(assignment)),
                                    cx,
                                );
                            }
                        },
                        cx,
                    )),
            )
    }
}

const PLAY_IDS: [&str; PAD_COUNT] = ["sample-1", "sample-2", "sample-3", "sample-4"];
const ASSIGN_IDS: [&str; PAD_COUNT] = [
    "sample-assign-1",
    "sample-assign-2",
    "sample-assign-3",
    "sample-assign-4",
];
const CLEAR_IDS: [&str; PAD_COUNT] = [
    "sample-clear-1",
    "sample-clear-2",
    "sample-clear-3",
    "sample-clear-4",
];

fn pad_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    hint: &'static str,
    enabled: bool,
    on_click: impl Fn(&mut PreviewDeck, &mut Context<PreviewDeck>) + 'static,
    cx: &Context<PreviewDeck>,
) -> impl IntoElement {
    header_button(id, label)
        .h_6()
        .px_1p5()
        .flex_none()
        .text_xs()
        .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
        .when(!enabled, |button| button.opacity(0.45))
        .when(enabled, |button| {
            button.on_click(cx.listener(move |deck, _, _, cx| on_click(deck, cx)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_gates_preserves_looping_pads_and_switching_banks_stops_them() {
        let (mut output, mut master) = super::super::super::audio::AudioOutput::with_test_recording(
            rodio::nz!(2),
            rodio::nz!(8_000),
        );
        let mut sampler = Sampler::default();
        sampler.pads[0].assignment = Some(Assignment {
            title: "Gate".into(),
            mode: PlaybackMode::Gate,
            clip: Ok(SamplesBuffer::new(
                rodio::nz!(2),
                rodio::nz!(8_000),
                [0.25; 240],
            )),
        });
        assert!(sampler.pads[0].trigger(&mut output, 1.0).unwrap());
        sampler.pads[1].assignment = Some(Assignment {
            title: "Loop".into(),
            mode: PlaybackMode::Loop,
            clip: Ok(SamplesBuffer::new(
                rodio::nz!(2),
                rodio::nz!(8_000),
                [0.5; 2],
            )),
        });
        assert!(sampler.pads[1].trigger(&mut output, 1.0).unwrap());
        assert_eq!(master.next(), Some(0.75));
        assert_eq!(master.next(), Some(0.75));
        assert!(sampler.release_gates());
        assert!(!sampler.release_gates());
        assert!(!sampler.pads[0].playing());
        assert!(sampler.pads[1].playing());
        assert!(
            master
                .by_ref()
                .skip(80)
                .take(16)
                .all(|sample| sample == 0.5)
        );
        assert!(!sampler.pads[1].trigger(&mut output, 1.0).unwrap());
        assert!(
            master
                .by_ref()
                .skip(80)
                .take(16)
                .all(|sample| sample == 0.0)
        );
        assert!(sampler.pads[1].trigger(&mut output, 1.0).unwrap());
        assert_eq!(master.next(), Some(0.5));
        assert_eq!(master.next(), Some(0.5));
        assert!(sampler.begin_bank_load(1).is_some());
        assert!(
            master
                .by_ref()
                .skip(80)
                .take(16)
                .all(|sample| sample == 0.0)
        );
    }

    #[test]
    fn switching_banks_stops_pads_and_discards_a_late_load() {
        let mut sampler = Sampler::default();
        let (voice, _source) = Player::new();
        sampler.pads[0].voice = Some(voice);
        sampler.pads[0].busy = true;
        assert!(sampler.begin_bank_load(1).is_none());
        assert!(sampler.pads[0].voice.is_some());
        sampler.pads[0].busy = false;
        let second_bank = sampler.begin_bank_load(1).unwrap();
        let fourth_bank = sampler.begin_bank_load(3).unwrap();
        assert!(sampler.pads[0].voice.is_none());
        assert!(!sampler.finish_bank_load(second_bank, Err("Old bank failed".into())));
        assert!(!sampler.finish_bank_load(second_bank, Ok(std::array::from_fn(|_| None))));
        assert!(sampler.restoring);
        assert!(sampler.message.is_none());
        let mut pads = std::array::from_fn(|_| None);
        pads[0] = Some(Assignment {
            title: "Fourth bank clip".into(),
            mode: PlaybackMode::OneShot,
            clip: Err("fixture".into()),
        });
        assert!(sampler.finish_bank_load(fourth_bank, Ok(pads)));
        assert_eq!(
            sampler.pads[0].assignment.as_ref().unwrap().title,
            "Fourth bank clip"
        );
        assert_eq!(sampler.bank, 3);
        assert!(sampler.restored);
        assert!(!sampler.restoring);
    }
}
