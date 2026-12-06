use gpui::{Context, Div, Stateful, assets::IconName, prelude::*};

use crate::desktop::{LoadedTrack, PreviewDeck, audio::AudioOutput, wave_pointer::WaveDeck};

use super::{Performance, Side, icon_button};

impl Performance {
    fn double_source(&self, side: Side) -> Option<&LoadedTrack> {
        let source = &self.channels[side.other() as usize];
        if self.active
            && self.workspace.layout.enables(side)
            && source.deck.load.is_none()
            && source.deck.transport.can_double()
            && self.channels[side as usize].deck.load.is_none()
        {
            source.deck.loaded.as_ref()
        } else {
            None
        }
    }

    fn double_track(&mut self, side: Side, output: &mut AudioOutput) -> bool {
        if self.double_source(side).is_none() || !self.channels[side as usize].allow_load() {
            return false;
        }
        let source = &self.channels[side.other() as usize];
        let Some(loaded) = source.deck.loaded.as_ref() else {
            return false;
        };
        let playback = source.deck.transport.double_snapshot(loaded.audio.frames);
        let cue = source.cue.point;
        let speed = playback.speed;
        let (track, audio, preparation) = (
            loaded.track.clone(),
            loaded.audio.clone(),
            loaded.preparation.clone(),
        );

        self.handoff_automix();
        self.select_deck(side);
        if !self.replace_track(side, track, audio, preparation) {
            return false;
        }
        let channel = &mut self.channels[side as usize];
        channel.cue.point = cue;
        channel.tempo = speed - 1.0;
        if let Some(loaded) = &channel.deck.loaded {
            let result = channel
                .deck
                .transport
                .load_double(playback, &loaded.audio, output);
            if result.is_ok() && channel.deck.transport.is_playing() {
                self.output_error = None;
            }
            channel.deck.error = result
                .err()
                .map(|error| format!("Could not start Instant Doubles: {error}"));
        }
        true
    }
}

impl PreviewDeck {
    pub(in crate::desktop) fn instant_doubles_button(
        &self,
        side: Side,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let enabled = self.performance.double_source(side).is_some()
            && !self.performance.channels[side as usize]
                .deck
                .transport
                .is_playing();
        icon_button(
            "instant-doubles",
            IconName::Copy,
            "Instant Doubles · Copy the other deck's position",
        )
        .w_7()
        .when(!enabled, |button| button.opacity(0.45).cursor_default())
        .when(enabled, |button| {
            button.on_click(cx.listener(move |deck, _, window, cx| {
                deck.main.focus.focus(window, cx);
                if deck.performance.double_track(side, &mut deck.output) {
                    deck.recording.track_loaded(side as usize);
                    deck.clear_wave(WaveDeck::Performance(side));
                    deck.prepare_wave_colors_for(WaveDeck::Performance(side), cx);
                }
                cx.notify();
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rodio::{mixer::mixer, nz};

    use crate::{
        MusicalKey, PositionMark, TrackPreparation,
        desktop::{
            TrackRow,
            audio::{AudioOutput, LoopFrames, PreviewAudio},
        },
        fixture::FIXTURE_TRACKS,
    };

    use super::super::{Performance, Side};

    #[test]
    fn instant_doubles_shares_audio_and_preparation_and_starts_at_the_source_transport() {
        let mut performance = Performance {
            active: true,
            ..Performance::default()
        };
        let mut track = TrackRow::fixture(FIXTURE_TRACKS[0]);
        track.key = MusicalKey::from_code(0);
        let prep = Arc::new(TrackPreparation {
            marks: vec![PositionMark::hot_cue(0, 250_000)],
            ..Default::default()
        });
        assert!(performance.replace_track(
            Side::A,
            track,
            PreviewAudio::fixture(110),
            Some(prep.clone())
        ));
        let (mixer, mut samples) = mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let a = &mut performance.channels[0];
        let audio = &a.deck.loaded.as_ref().unwrap().audio;
        let range = LoopFrames::new(1_000, 19_000, audio.frames).unwrap();
        a.tempo = 0.175;
        a.deck.transport.set_speed(1.175);
        a.deck.transport.set_key_lock(true);
        a.deck.transport.set_key_shift(Some(-4));
        a.cue.point = 400;
        a.deck
            .transport
            .audition(range, audio, &mut output)
            .unwrap();
        samples.by_ref().take(200).for_each(drop);
        let from_frame = a.deck.transport.frame();

        assert!(performance.double_track(Side::B, &mut output));
        let [a, b, ..] = &performance.channels;
        assert!(b.deck.transport.is_playing());
        assert_eq!(b.deck.transport.frame(), from_frame);
        assert_eq!(b.deck.transport.loop_frames(), Some(range));
        assert_eq!(b.cue.point, 400);
        assert_eq!(b.deck.transport.key_shift(), Some(-4));
        assert!(b.deck.transport.key_locked());
        assert_eq!(
            performance.sounding_key(Side::A),
            performance.sounding_key(Side::B)
        );
        assert!((performance.speed(Side::B) - 1.175).abs() < f32::EPSILON);
        assert!(performance.tempo_limit(Side::B) >= 0.175 - f32::EPSILON);
        let a_loaded = a.deck.loaded.as_ref().unwrap();
        let b_loaded = b.deck.loaded.as_ref().unwrap();
        assert!(b_loaded.track.id == a_loaded.track.id);
        assert!(a_loaded.audio.shares_pcm(&b_loaded.audio));
        assert!(Arc::ptr_eq(b_loaded.preparation.as_ref().unwrap(), &prep));
        samples.by_ref().take(512).for_each(drop);
        assert!(a.deck.transport.frame().abs_diff(b.deck.transport.frame()) <= 4);

        let a = &mut performance.channels[0];
        a.deck
            .transport
            .seek_frame(12_000, &a.deck.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        a.deck.transport.set_speed(1.0);
        samples.by_ref().take(512).for_each(drop);
        let [a, b, ..] = &performance.channels;
        assert!(a.deck.transport.frame().abs_diff(b.deck.transport.frame()) > 1_000);
        assert!((performance.speed(Side::B) - 1.175).abs() < f32::EPSILON);
    }

    #[test]
    fn instant_doubles_keeps_a_playing_destination_and_copies_a_parked_source_as_parked() {
        let mut performance = Performance {
            active: true,
            ..Performance::default()
        };
        for (i, side) in [Side::A, Side::B].into_iter().enumerate() {
            assert!(performance.replace_track(
                side,
                TrackRow::fixture(FIXTURE_TRACKS[i]),
                PreviewAudio::fixture(110),
                None,
            ));
        }
        let (mixer, _samples) = mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        let b = &mut performance.channels[1];
        b.deck
            .transport
            .launch(2_000, &b.deck.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        assert!(!performance.double_track(Side::B, &mut output));
        let [a, b, ..] = &mut performance.channels;
        assert!(b.deck.transport.is_playing());
        assert_eq!(b.deck.transport.frame(), 2_000);
        assert!(
            a.deck.loaded.as_ref().unwrap().track.id != b.deck.loaded.as_ref().unwrap().track.id
        );
        b.deck.transport.park();
        a.deck.transport.park_at_cue(4_500);

        assert!(performance.double_track(Side::B, &mut output));
        let b = &performance.channels[1];
        assert_eq!(b.deck.transport.frame(), 4_500);
        assert!(!b.deck.transport.is_playing());
    }
}
