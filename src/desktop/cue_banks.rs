use std::path::Path;

use gpui::{Context, Entity, div, prelude::*, px, rgb};

use crate::{
    CueBank, CueBankEntry, CueBankPoint, catalog::Result, catalog_cue_banks, create_cue_bank,
    save_cue_bank_slot,
};

use super::{
    ACCENT, LINE, LoadedTrack, MUTED, PreviewDeck, SELECTED, TextField, TrackId, TrackRow, WARNING,
    audio::{AudioOutput, LoopFrames, PreviewAudio, Transport},
    header_button,
    preparation::{HOT_SLOTS, position_label},
    wave_pointer::WaveDeck,
};

pub(super) struct CueBanks {
    pub open: bool,
    pub name: Entity<TextField>,
    pub playback_generation: u64,
    banks: Vec<CueBank>,
    selected_bank: usize,
    selected_slot: usize,
    slot_title: Option<String>,
    saving: bool,
    notice: Option<String>,
}

impl CueBanks {
    pub fn new(cx: &mut Context<PreviewDeck>) -> Self {
        Self {
            open: false,
            name: cx.new(|cx| TextField::new("cue-bank-name", "CueBankName", "New bank name", cx)),
            playback_generation: 0,
            banks: Vec::new(),
            selected_bank: 0,
            selected_slot: 0,
            slot_title: None,
            saving: false,
            notice: None,
        }
    }

    fn selected(&self) -> Option<&CueBank> {
        self.banks.get(self.selected_bank)
    }

    fn entry(&self) -> Option<CueBankEntry> {
        self.selected()?.slots[self.selected_slot]
    }
}

pub(super) fn capture_bank_entry(
    loaded: &LoadedTrack,
    transport: &Transport,
) -> Option<CueBankEntry> {
    let TrackId::Catalog(track_id) = loaded.track.id else {
        return None;
    };
    let audio = &loaded.audio;
    let position_at = |frame| i64::try_from(audio.duration_at(frame).as_micros()).ok();
    let point = if let Some(range) = transport.loop_frames() {
        CueBankPoint {
            start_us: position_at(range.start)?,
            end_us: Some(position_at(range.end)?),
        }
    } else {
        let frame = transport.frame().min(audio.frames.checked_sub(1)?);
        CueBankPoint {
            start_us: position_at(frame)?,
            end_us: None,
        }
    };
    Some(CueBankEntry { track_id, point })
}

pub(super) fn play_bank_point(
    transport: &mut Transport,
    audio: &PreviewAudio,
    output: &mut AudioOutput,
    point: CueBankPoint,
) -> Result<()> {
    if let Some(end) = point.end_us {
        transport.audition(
            LoopFrames::from_us(audio, point.start_us, end)?,
            audio,
            output,
        )
    } else {
        if point.start_us < 0 {
            return Err("Cue is outside the track".into());
        }
        transport.launch(audio.frame_at_us(point.start_us), audio, output)
    }
}

impl PreviewDeck {
    pub(super) fn cue_bank_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        header_button("toggle-cue-banks", "Cue banks")
            .h_7()
            .when(self.cue_banks.open, |button| button.bg(rgb(SELECTED)))
            .on_click(cx.listener(|deck, _, window, cx| {
                deck.cue_banks.open = !deck.cue_banks.open;
                if deck.cue_banks.open && !deck.cue_banks.saving {
                    let selected = deck.cue_banks.selected().map(|bank| bank.id);
                    match catalog_cue_banks(&deck.library.path) {
                        Ok(banks) => deck.show_cue_banks(banks, selected),
                        Err(error) => deck.cue_banks.notice = Some(error.to_string()),
                    }
                } else if deck.cue_banks.name.read(cx).focus.is_focused(window) {
                    deck.table_focus.focus(window);
                }
                cx.notify();
            }))
    }

    fn show_cue_banks(&mut self, banks: Vec<CueBank>, selected: Option<i64>) {
        self.cue_banks.notice = None;
        self.cue_banks.selected_bank = selected
            .and_then(|id| banks.iter().position(|bank| bank.id == id))
            .unwrap_or_default();
        self.cue_banks.banks = banks;
        self.refresh_cue_bank_title();
    }

    fn refresh_cue_bank_title(&mut self) {
        self.cue_banks.slot_title = self.cue_banks.entry().and_then(|entry| {
            crate::catalog::catalog_track_by_id(&self.library.path, entry.track_id)
                .ok()
                .flatten()
                .map(TrackRow::from)
                .map(|track| track.title)
        });
    }

    pub(super) fn add_cue_bank(&mut self, cx: &mut Context<Self>) {
        if !self.cue_banks.open || self.cue_banks.name.read(cx).composing() {
            return;
        }
        let submitted = self.cue_banks.name.read(cx).text.clone();
        let name = submitted.clone();
        self.update_cue_banks(
            cx,
            move |path| {
                super::library::prepare_catalog(path)?;
                create_cue_bank(path, &name)
            },
            Some(submitted),
        );
    }

    fn update_cue_banks(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&Path) -> Result<i64> + Send + 'static,
        submitted_name: Option<String>,
    ) {
        if self.cue_banks.saving {
            return;
        }
        self.cue_banks.saving = true;
        self.cue_banks.notice = None;
        let old_id = self.cue_banks.selected().map(|bank| bank.id);
        let path = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let (result, banks) = cx
                .background_executor()
                .spawn(async move {
                    let result = edit(&path);
                    let banks = catalog_cue_banks(&path);
                    (result, banks)
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.cue_banks.saving = false;
                let selected = result.as_ref().ok().copied().or(old_id);
                match banks {
                    Ok(banks) => deck.show_cue_banks(banks, selected),
                    Err(error) => deck.cue_banks.notice = Some(error.to_string()),
                }
                match result {
                    Ok(_) => {
                        if let Some(name) = submitted_name {
                            deck.cue_banks.selected_slot = 0;
                            deck.refresh_cue_bank_title();
                            deck.cue_banks.name.update(cx, |field, cx| {
                                if field.text == name && !field.composing() {
                                    field.set_text(String::new(), cx);
                                }
                            });
                        }
                    }
                    Err(error) => deck.cue_banks.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn set_cue_bank_slot(&mut self, clear: bool, cx: &mut Context<Self>) {
        let Some(bank) = self.cue_banks.selected() else {
            return;
        };
        let id = bank.id;
        let slot = self.cue_banks.selected_slot;
        let before = bank.slots[slot];
        let after = if clear {
            None
        } else {
            let entry = if self.performance.active {
                self.performance_cue_bank_entry()
            } else {
                self.preview
                    .ready_track()
                    .and_then(|loaded| capture_bank_entry(loaded, &self.preview.transport))
            };
            let Some(entry) = entry else {
                self.cue_banks.notice =
                    Some("Load a local catalog track on the selected deck".into());
                cx.notify();
                return;
            };
            Some(entry)
        };
        self.update_cue_banks(
            cx,
            move |path| {
                save_cue_bank_slot(path, id, slot, before, after)?;
                Ok(id)
            },
            None,
        );
    }

    fn audition_cue_bank(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.cue_banks.entry() else {
            return;
        };
        self.cue_banks.notice = None;
        let track = match crate::catalog::catalog_track_by_id(&self.library.path, entry.track_id) {
            Ok(Some(track)) => TrackRow::from(track),
            Ok(None) => {
                self.cue_banks.notice =
                    Some("This cue bank track is no longer in the catalog".into());
                cx.notify();
                return;
            }
            Err(error) => {
                self.cue_banks.notice = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        if self.performance.active {
            self.recall_performance_bank_point(track, entry.point, cx);
        } else if self.preview.load.is_some() || self.editor.saving {
            self.cue_banks.notice =
                Some("Wait for the current preparation action to finish".into());
        } else if self
            .preview
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.track.id == track.id)
        {
            self.launch_preview_bank_point(entry.point);
        } else if self.preview.transport.is_playing() {
            self.cue_banks.notice = Some("Pause the deck before loading another track".into());
        } else {
            self.load_preview_track_at(track, Some(entry.point), cx);
        }
        cx.notify();
    }

    pub(super) fn launch_preview_bank_point(&mut self, point: CueBankPoint) {
        self.finish_wave_for(WaveDeck::Preview);
        if let Some(loaded) = self.preview.loaded.as_ref() {
            self.preview.error = play_bank_point(
                &mut self.preview.transport,
                &loaded.audio,
                &mut self.output,
                point,
            )
            .err()
            .map(|error| format!("Could not play cue bank point: {error}"));
        }
    }

    pub(super) fn render_cue_banks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let bank = self.cue_banks.selected();
        let entry = self.cue_banks.entry();
        let slot = self.cue_banks.selected_slot;
        let saving = self.cue_banks.saving;
        let summary = match entry {
            Some(entry) => {
                let title = self
                    .cue_banks
                    .slot_title
                    .as_deref()
                    .unwrap_or("Unavailable track");
                let start = position_label(entry.point.start_us);
                if let Some(end) = entry.point.end_us {
                    format!("{title} · Loop {start}–{}", position_label(end))
                } else {
                    format!("{title} · {start}")
                }
            }
            None => "Empty slot".into(),
        };
        let previous = self.cue_banks.selected_bank.checked_sub(1);
        let next = (self.cue_banks.selected_bank + 1 < self.cue_banks.banks.len())
            .then_some(self.cue_banks.selected_bank + 1);
        let bank_step_button = |direction: Option<usize>, id: &'static str, label: &'static str| {
            let button = header_button(id, label).px_2().h_7();
            if let Some(index) = direction.filter(|_| !saving) {
                button.on_click(cx.listener(move |deck, _, _, cx| {
                    deck.cue_banks.selected_bank = index;
                    deck.cue_banks.selected_slot = 0;
                    deck.cue_banks.notice = None;
                    deck.refresh_cue_bank_title();
                    cx.notify();
                }))
            } else {
                button.text_color(rgb(MUTED))
            }
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(bank_step_button(previous, "previous-cue-bank", "‹"))
                    .child(bank_step_button(next, "next-cue-bank", "›"))
                    .child(
                        div().min_w_0().flex_1().truncate().text_sm().child(
                            bank.map_or("No saved banks", |bank| bank.name.as_str())
                                .to_owned(),
                        ),
                    )
                    .child(div().w(px(164.0)).child(self.cue_banks.name.clone()))
                    .child(
                        header_button("create-cue-bank", "Create")
                            .h_7()
                            .on_click(cx.listener(|deck, _, _, cx| deck.add_cue_bank(cx))),
                    ),
            )
            .when(bank.is_some(), |panel| {
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .children(HOT_SLOTS.iter().enumerate().map(|(index, &label)| {
                            let color =
                                bank.and_then(|bank| bank.slots[index])
                                    .map_or(MUTED, |entry| {
                                        if entry.point.end_us.is_some() {
                                            0xffb36f
                                        } else {
                                            ACCENT
                                        }
                                    });
                            let id = [
                                "bank-a", "bank-b", "bank-c", "bank-d", "bank-e", "bank-f",
                                "bank-g", "bank-h",
                            ][index];
                            header_button(id, label)
                                .w_7()
                                .h_7()
                                .px_0()
                                .text_color(rgb(color))
                                .when(slot == index, |button| button.bg(rgb(SELECTED)))
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    if !deck.cue_banks.saving {
                                        deck.cue_banks.selected_slot = index;
                                        deck.cue_banks.notice = None;
                                        deck.refresh_cue_bank_title();
                                        cx.notify();
                                    }
                                }))
                        }))
                        .child(
                            div()
                                .px_2()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(summary),
                        )
                        .when(!saving, |row| {
                            row.child(
                                header_button(
                                    "set-cue-bank-slot",
                                    if entry.is_some() {
                                        "Replace from deck"
                                    } else {
                                        "Set from deck"
                                    },
                                )
                                .h_7()
                                .on_click(
                                    cx.listener(|deck, _, _, cx| deck.set_cue_bank_slot(false, cx)),
                                ),
                            )
                            .when(entry.is_some(), |row| {
                                row.child(
                                    header_button("clear-cue-bank-slot", "Clear")
                                        .h_7()
                                        .on_click(cx.listener(|deck, _, _, cx| {
                                            deck.set_cue_bank_slot(true, cx)
                                        })),
                                )
                                .child(
                                    header_button("play-cue-bank-slot", "Audition")
                                        .h_7()
                                        .on_click(
                                            cx.listener(|deck, _, _, cx| {
                                                deck.audition_cue_bank(cx)
                                            }),
                                        ),
                                )
                            })
                        }),
                )
            })
            .when(saving, |panel| {
                panel.child(div().text_xs().text_color(rgb(MUTED)).child("Saving…"))
            })
            .when_some(self.cue_banks.notice.clone(), |panel, notice| {
                panel.child(div().text_xs().text_color(rgb(WARNING)).child(notice))
            })
    }
}
