mod sequence;

use std::{path::Path, time::Instant};

use gpui::{Context, IntoElement, div, prelude::*, px, rgb};
use rodio::{Player, buffer::SamplesBuffer};

use crate::catalog::{
    Result, catalog_track_by_id,
    sampler::{PAD_COUNT, assign, read},
};

use super::{
    super::{
        ACCENT, LINE, MUTED, Media, SELECTED, WARNING, WELL,
        audio::sampler::{decode, play},
        style::ControlHint,
    },
    Fader, PreviewDeck, TrackId, TrackRow, header_button,
};

struct Assignment {
    title: String,
    clip: Result<SamplesBuffer>,
}

fn load_assignment(path: &Path, id: i64) -> Result<Assignment> {
    let track = catalog_track_by_id(path, id)?.ok_or("Catalog track no longer exists")?;
    let title = track.display_title().to_owned();
    let clip = track
        .local_path
        .as_deref()
        .ok_or_else(|| "Catalog track has no local audio".into())
        .and_then(|path| decode(Path::new(path)));
    Ok(Assignment { title, clip })
}

fn restore(path: &Path) -> Result<[Option<Assignment>; PAD_COUNT]> {
    Ok(read(path)?.map(|track| {
        track.map(|id| {
            load_assignment(path, id).unwrap_or_else(|error| Assignment {
                title: "Unavailable track".into(),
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

    fn stop(&mut self) {
        if let Some(voice) = self.voice.take() {
            voice.stop();
        }
    }
}

pub(super) struct Sampler {
    pads: [Pad; PAD_COUNT],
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
    pub(super) fn park(&mut self) {
        self.sequence.park();
        for pad in &mut self.pads {
            pad.stop();
        }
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
        if sampler.open && !sampler.restored && !sampler.restoring {
            let catalog = self.library.path.clone();
            sampler.restoring = true;
            sampler.message = None;
            cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { restore(&catalog) })
                    .await;
                let _ = view.update(cx, |deck, cx| {
                    let sampler = &mut deck.performance.sampler;
                    sampler.restoring = false;
                    match result {
                        Ok(assignments) => {
                            sampler.restored = true;
                            for (pad, assignment) in sampler.pads.iter_mut().zip(assignments) {
                                pad.assignment = assignment;
                            }
                        }
                        Err(error) => {
                            sampler.message = Some(format!("Could not read sampler: {error}"))
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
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

    fn assign_sampler_pad(&mut self, index: usize, track: Option<i64>, cx: &mut Context<Self>) {
        let sampler = &mut self.performance.sampler;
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
                    let assignment = track.map(|id| load_assignment(&catalog, id)).transpose()?;
                    if let Some(ref assignment) = assignment {
                        assignment.clip.as_ref().map_err(|error| {
                            format!("Could not decode {}: {error}", assignment.title)
                        })?;
                    }
                    assign(&catalog, index, track)?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(assignment)
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let sampler = &mut deck.performance.sampler;
                let pad = &mut sampler.pads[index];
                pad.busy = false;
                match result {
                    Ok(assignment) => {
                        pad.stop();
                        pad.assignment = assignment;
                        sampler.sequence.park();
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
        let Some(Ok(clip)) = pad.assignment.as_ref().map(|assignment| &assignment.clip) else {
            return;
        };
        match play(clip, &mut self.output, sampler.level) {
            Ok(voice) => {
                pad.stop();
                pad.voice = Some(voice);
                sampler.sequence.hit(index, Instant::now());
                self.performance.output_error = None;
                sampler.message = None;
            }
            Err(error) => sampler.message = Some(format!("Sampler playback failed: {error}")),
        }
        cx.notify();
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
        let message = if sampler.restoring {
            Some("Loading saved pads…".into())
        } else {
            sampler.message.clone()
        };
        let controls = div()
            .flex()
            .items_center()
            .gap_2()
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
        let pads = (0..PAD_COUNT).map(|pad| self.render_sampler_pad(pad, has_selection, cx));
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
        let hint = if playable {
            "Play up to 10 seconds from the start. Click again to retrigger."
        } else if assigned {
            "Sample unavailable. Assign a local track to replace it."
        } else {
            "Select a local catalog track and choose Assign."
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1()
            .child(
                header_button(PLAY_IDS[index], format!("{} · {name}", index + 1))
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
                    .when(playable && ready, |button| {
                        button.on_click(
                            cx.listener(move |deck, _, _, cx| deck.play_sampler_pad(index, cx)),
                        )
                    }),
            )
            .child(pad_button(
                ASSIGN_IDS[index],
                "Assign",
                "Assign the selected local catalog track",
                ready && has_selection,
                move |deck, cx| {
                    if let Some(track) = deck.sampler_selection() {
                        deck.assign_sampler_pad(index, Some(track), cx);
                    }
                },
                cx,
            ))
            .child(pad_button(
                CLEAR_IDS[index],
                "Clear",
                "Remove this pad assignment",
                ready && assigned,
                move |deck, cx| deck.assign_sampler_pad(index, None, cx),
                cx,
            ))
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
    id: &'static str,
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
