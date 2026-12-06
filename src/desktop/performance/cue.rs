use gpui::{Context, IntoElement, MouseButton, prelude::*, rgb};

use crate::desktop::{
    PreviewDeck, SELECTED, audio::AudioOutput, header_button, style::ControlHint,
    wave_pointer::WaveDeck,
};

use super::{Channel, Performance, Side};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum CueInput {
    Pointer,
    Keyboard,
    #[cfg(any(target_os = "macos", test))]
    Midi,
}

#[derive(Default)]
pub(super) struct Cue {
    pub(super) point: usize,
    held: Option<CueInput>,
}

impl Cue {
    pub(super) fn auditioning(&self) -> bool {
        self.held.is_some()
    }
}

impl Channel {
    fn press_cue(&mut self, input: CueInput, output: &mut AudioOutput) -> Result<(), String> {
        let Some(loaded) = self
            .deck
            .loaded
            .as_ref()
            .filter(|_| self.deck.load.is_none())
        else {
            return Ok(());
        };
        if self.cue.held.is_some() {
            return Ok(());
        }
        let audio = &loaded.audio;
        if self.deck.transport.is_playing() {
            self.deck.transport.park_at_cue(self.cue.point);
        } else if self.deck.transport.frame() != self.cue.point {
            self.cue.point = self
                .deck
                .transport
                .frame()
                .min(audio.frames.saturating_sub(1));
            self.deck.transport.park_at_cue(self.cue.point);
        } else {
            self.deck
                .transport
                .launch(self.cue.point, audio, output)
                .map_err(|error| format!("Could not preview cue: {error}"))?;
            self.cue.held = Some(input);
        }
        Ok(())
    }

    fn release_cue(&mut self, input: CueInput) -> bool {
        if self.cue.held != Some(input) {
            return false;
        }
        self.cancel_cue_preview()
    }

    pub(super) fn cancel_cue_preview(&mut self) -> bool {
        if self.cue.held.take().is_some() {
            self.deck.transport.park_at_cue(self.cue.point);
            true
        } else {
            false
        }
    }

    pub(super) fn continue_cue_playback(&mut self) -> bool {
        self.cue.held.take().is_some() && self.deck.transport.is_playing()
    }
}

impl Performance {
    #[cfg(target_os = "macos")]
    pub(in crate::desktop) fn deck_cue_lit(&self, side: Side) -> bool {
        let channel = &self.channels[side as usize];
        self.active
            && self.workspace.layout.enables(side)
            && channel.deck.ready_track().is_some()
            && (channel.cue.held.is_some()
                || (!channel.deck.transport.is_playing()
                    && channel.deck.transport.frame() == channel.cue.point))
    }

    pub(in crate::desktop) fn release_pointer_cues(&mut self) -> bool {
        let mut changed = false;
        for channel in &mut self.channels {
            changed |= channel.release_cue(CueInput::Pointer);
        }
        changed
    }

    pub(super) fn cancel_cue_previews(&mut self) -> bool {
        let mut changed = false;
        for channel in &mut self.channels {
            changed |= channel.cancel_cue_preview();
        }
        changed
    }
}

impl PreviewDeck {
    fn press_cue(&mut self, side: Side, input: CueInput, cx: &mut Context<Self>) {
        if !self.performance.active || !self.performance.workspace.layout.enables(side) {
            return;
        }
        self.performance.handoff_automix();
        self.performance.cancel_rehearsal();
        self.performance.select_deck(side);
        self.finish_wave_for(WaveDeck::Performance(side));
        self.performance.release_sync(side);
        let channel = &mut self.performance.channels[side as usize];
        channel.deck.error = channel.press_cue(input, &mut self.output).err();
        self.performance.release_stopped_master();
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub(in crate::desktop) fn press_deck_cue(&mut self, side: Side, cx: &mut Context<Self>) {
        self.press_cue(side, CueInput::Midi, cx);
    }

    pub(in crate::desktop) fn press_keyboard_cue(&mut self, side: Side, cx: &mut Context<Self>) {
        self.press_cue(side, CueInput::Keyboard, cx);
    }

    pub(in crate::desktop) fn release_keyboard_cue(&mut self, side: Side, cx: &mut Context<Self>) {
        if self.performance.channels[side as usize].release_cue(CueInput::Keyboard) {
            cx.notify();
        }
    }

    #[cfg(target_os = "macos")]
    pub(in crate::desktop) fn release_deck_cue(&mut self, side: Side, cx: &mut Context<Self>) {
        if self.performance.channels[side as usize].release_cue(CueInput::Midi) {
            cx.notify();
        }
    }

    pub(super) fn deck_cue_button(
        &self,
        side: Side,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let held = self.performance.channels[side as usize].cue.held.is_some();
        header_button("deck-cue", "CUE")
            .h_7()
            .px_2()
            .text_xs()
            .when(held, |button| button.bg(rgb(SELECTED)))
            .when(!enabled, |button| button.opacity(0.45))
            .tooltip(|_, cx| {
                cx.new(|_| {
                    ControlHint("Set or return to the deck cue. Hold at the cue to preview.")
                })
                .into()
            })
            .when(enabled, |button| {
                button.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |deck, _, window, cx| {
                        deck.main.focus.focus(window, cx);
                        deck.press_cue(side, CueInput::Pointer, cx);
                    }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{LoadedTrack, PreviewAudio, TrackRow};
    use super::*;
    use rodio::{mixer::mixer, nz};

    #[test]
    fn deck_cue_sets_previews_and_returns_without_stopping_other_cues() {
        let audio = PreviewAudio::fixture(110);
        let (mixer, mut samples) = mixer(nz!(1), audio.sample_rate);
        let mut output = AudioOutput::with_test_mixer(mixer);
        let mut channel = Channel::new(Side::A);
        channel.deck.loaded = Some(LoadedTrack {
            track: TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[0]),
            audio,
            preparation: None,
        });
        let audio = &channel.deck.loaded.as_ref().unwrap().audio;
        channel
            .deck
            .transport
            .seek_frame(500, audio, &mut output)
            .unwrap();

        channel.press_cue(CueInput::Pointer, &mut output).unwrap();
        assert!(!channel.deck.transport.is_playing());
        assert_eq!(channel.cue.point, 500);
        channel.press_cue(CueInput::Midi, &mut output).unwrap();
        samples.by_ref().take(256).for_each(drop);
        assert!(channel.deck.transport.frame() > 500);
        assert!(!channel.release_cue(CueInput::Pointer));
        assert!(channel.deck.transport.is_playing());
        assert!(channel.release_cue(CueInput::Midi));
        assert_eq!(channel.deck.transport.frame(), 500);
        assert!(!channel.deck.transport.is_playing());

        channel.press_cue(CueInput::Pointer, &mut output).unwrap();
        assert!(channel.continue_cue_playback());
        assert!(!channel.release_cue(CueInput::Pointer));
        assert!(channel.deck.transport.is_playing());
        channel.press_cue(CueInput::Pointer, &mut output).unwrap();
        assert_eq!(channel.deck.transport.frame(), 500);
        assert!(!channel.deck.transport.is_playing());
    }
}
