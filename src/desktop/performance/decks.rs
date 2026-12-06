use gpui::{Context, IntoElement, div, prelude::*, rgb};

use super::{
    super::{
        MUTED, PreviewDeck, SELECTED, header_button, style::ControlHint, wave_pointer::WaveDeck,
    },
    Performance, Side,
};

#[derive(Clone, Copy, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DeckLayout {
    #[default]
    Two,
    FourMain,
    FourExtra,
}

impl DeckLayout {
    pub(super) fn four(self) -> bool {
        self != Self::Two
    }

    pub(super) fn pair(self) -> [Side; 2] {
        match self {
            Self::Two | Self::FourMain => Side::MAIN,
            Self::FourExtra => Side::EXTRA,
        }
    }

    pub(super) fn enables(self, side: Side) -> bool {
        self.four() || Side::MAIN.contains(&side)
    }

    pub(super) fn decks(self) -> &'static [Side] {
        if self.four() { &Side::ALL } else { &Side::MAIN }
    }
}

impl Performance {
    pub(in crate::desktop) fn shown_decks(&self) -> [Side; 2] {
        self.layout.pair()
    }

    pub(in crate::desktop) fn available_decks(&self) -> &'static [Side] {
        self.layout.decks()
    }

    pub(super) fn mixer_decks(&self) -> &'static [Side] {
        self.layout.decks()
    }

    pub(super) fn select_control_pair(&mut self, layout: DeckLayout) {
        if !self.layout.four() || !layout.four() {
            return;
        }
        self.cancel_interaction();
        self.layout = layout;
        let pair = layout.pair();
        if !pair.contains(&self.target) {
            self.target = pair[0];
        }
    }

    pub(in crate::desktop) fn select_deck(&mut self, side: Side) {
        if self.layout.enables(side) {
            if self.layout.four() && !self.layout.pair().contains(&side) {
                self.layout = if Side::MAIN.contains(&side) {
                    DeckLayout::FourMain
                } else {
                    DeckLayout::FourExtra
                };
            }
            self.target = side;
        }
    }

    pub(in crate::desktop) fn set_four_decks(&mut self, enabled: bool) {
        if enabled == self.layout.four() {
            return;
        }
        self.cancel_interaction();
        if enabled {
            self.handoff_automix();
            self.layout = DeckLayout::FourMain;
        } else {
            for side in Side::EXTRA {
                self.release_sync(side);
                let channel = &mut self.channels[side as usize];
                channel.deck.load = None;
                channel.deck.transport.park();
                channel.deck.transport.reset_peak();
                channel.recorded_peak = 0.0;
                channel.level = Default::default();
            }
            if self
                .sync_master
                .is_some_and(|side| Side::EXTRA.contains(&side))
            {
                self.release_all_sync();
                self.sync_master = None;
            }
            self.layout = DeckLayout::Two;
            if !self.layout.enables(self.target) {
                self.target = Side::A;
            }
        }
    }
}

impl PreviewDeck {
    pub(super) fn render_deck_layout_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = self.performance.layout;
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                header_button(
                    "four-decks-toggle",
                    if layout.four() { "4 decks" } else { "2 decks" },
                )
                .h_7()
                .px_2()
                .text_xs()
                .when(layout.four(), |button| button.bg(rgb(SELECTED)))
                .tooltip(move |_, cx| {
                    cx.new(|_| {
                        ControlHint(if layout.four() {
                            "Return to two decks and pause C and D"
                        } else {
                            "Switch to four decks"
                        })
                    })
                    .into()
                })
                .on_click(cx.listener(move |deck, _, _, cx| {
                    if layout.four() {
                        for side in Side::EXTRA {
                            deck.finish_wave_for(WaveDeck::Performance(side));
                        }
                    }
                    deck.performance.set_four_decks(!layout.four());
                    deck.save_performance_workspace();
                    cx.notify();
                })),
            )
            .when(layout.four(), |row| {
                row.children(
                    [
                        (
                            DeckLayout::FourMain,
                            "view-decks-ab",
                            "A / B",
                            "Show controls for A and B",
                        ),
                        (
                            DeckLayout::FourExtra,
                            "view-decks-cd",
                            "C / D",
                            "Show controls for C and D",
                        ),
                    ]
                    .map(|(pair, id, label, hint)| {
                        header_button(id, label)
                            .h_6()
                            .px_2()
                            .text_xs()
                            .when(layout == pair, |button| button.bg(rgb(SELECTED)))
                            .when(layout != pair, |button| button.text_color(rgb(MUTED)))
                            .tooltip(move |_, cx| cx.new(|_| ControlHint(hint)).into())
                            .on_click(cx.listener(move |deck, _, _, cx| {
                                deck.performance.select_control_pair(pair);
                                deck.save_performance_workspace();
                                cx.notify();
                            }))
                    }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use rodio::nz;

    use super::*;
    use crate::{
        desktop::{
            TrackRow,
            audio::{AudioOutput, OutputRoute, PreviewAudio, recording},
            performance::{CrossfaderAssignment, CrossfaderCurve, Fader},
        },
        fixture::FIXTURE_TRACKS,
    };

    fn stereo_track(directory: &std::path::Path, side: Side, frame: [f32; 2]) -> PreviewAudio {
        let path = directory.join(format!("{}.wav", side.label()));
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 8_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for _ in 0..8_000 {
            for sample in frame {
                writer.write_sample(sample).unwrap();
            }
        }
        writer.finalize().unwrap();
        PreviewAudio::from_file(&path).unwrap()
    }

    #[test]
    fn external_mixer_keeps_four_playing_decks_on_their_own_pairs_at_unity() {
        let rate = nz!(8_000);
        let (mut output, routed) =
            AudioOutput::with_test_external(OutputRoute::ExternalFour, nz!(10), rate).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut performance = Performance::default();
        performance.set_four_decks(true);
        performance.set_fader(Fader::Crossfader, 0.0);
        performance.set_fader(Fader::Gain(Side::A), 0.0);

        for (side, pair) in Side::ALL.into_iter().zip([
            [0.125, -0.0625],
            [-0.25, 0.125],
            [0.375, -0.25],
            [-0.5, 0.25],
        ]) {
            let audio = stereo_track(directory.path(), side, pair);
            let channel = &mut performance.channels[side as usize];
            channel
                .deck
                .transport
                .launch(0, &audio, &mut output)
                .unwrap();
        }

        let expected = [
            0.125, -0.0625, -0.25, 0.125, 0.375, -0.25, -0.5, 0.25, 0.0, 0.0,
        ];
        let mut routed = routed;
        let mut next_frame = || std::array::from_fn::<_, 10, _>(|_| routed.next().unwrap());
        assert_eq!(next_frame(), expected);

        performance.set_fader(Fader::Crossfader, 1.0);
        performance.set_fader(Fader::Gain(Side::C), 0.0);
        performance.channels[Side::B as usize]
            .deck
            .transport
            .toggle_cue();
        for _ in 0..128 {
            assert_eq!(next_frame(), expected);
        }
    }

    #[test]
    fn four_decks_share_the_crossfader_master_and_recorded_signal() {
        let dir = tempfile::tempdir().unwrap();
        let track = TrackRow::fixture(FIXTURE_TRACKS[0]);
        let mut performance = Performance::default();
        assert_eq!(performance.available_decks(), &Side::MAIN);
        performance.set_four_decks(true);
        assert_eq!(performance.available_decks(), &Side::ALL);

        let (mut output, mut master) = AudioOutput::with_test_recording(nz!(2), nz!(8_000));
        let (capture, progress, blocks) = recording::capture();
        output.recording_source().unwrap().start(capture).unwrap();
        for (side, sample) in Side::ALL.into_iter().zip([0.0625, 0.125, 0.25, 0.5]) {
            let audio = stereo_track(dir.path(), side, [sample, -sample]);
            assert!(performance.replace_track(side, track.clone(), audio, None));
            let channel = &mut performance.channels[side as usize];
            channel
                .deck
                .transport
                .launch(0, &channel.deck.loaded.as_ref().unwrap().audio, &mut output)
                .unwrap();
        }

        assert_eq!(master.next(), Some(0.46875));
        assert_eq!(master.next(), Some(-0.46875));
        master.by_ref().take(510).for_each(drop);
        performance.tick(0.0);
        assert!(
            performance
                .recording_tracks(false)
                .iter()
                .all(Option::is_some)
        );
        assert_eq!(performance.row_status(track.id), "A + B + C + D");
        assert!(!performance.replace_track(
            Side::C,
            track.clone(),
            PreviewAudio::from_file(&dir.path().join("D.wav")).unwrap(),
            None,
        ));

        performance.select_control_pair(DeckLayout::FourExtra);
        assert_eq!(performance.shown_decks(), Side::EXTRA);
        assert_eq!(master.by_ref().nth(128), Some(0.46875));
        assert_eq!(master.next(), Some(-0.46875));
        performance.set_fader(Fader::Crossfader, 0.0);
        assert!(performance.recording_tracks(false)[Side::B as usize].is_none());
        assert!(
            performance
                .recording_tracks(true)
                .iter()
                .all(Option::is_some)
        );
        assert_eq!(master.by_ref().nth(128), Some(0.3125));
        assert_eq!(master.next(), Some(-0.3125));
        performance.set_fader(Fader::Crossfader, 1.0);
        assert_eq!(master.by_ref().nth(128), Some(0.625));
        assert_eq!(master.next(), Some(-0.625));

        performance.set_curve(CrossfaderCurve::Cut);
        performance.set_assignment(Side::A, CrossfaderAssignment::Thru);
        performance.set_fader(Fader::Gain(Side::A), 0.5);
        master.by_ref().take(128).for_each(drop);
        performance.tick(0.0);
        assert_eq!(
            performance
                .recording_tracks(false)
                .map(|track| track.is_some()),
            [true, true, false, true]
        );
        assert_eq!(
            [master.next(), master.next()],
            [Some(0.65625), Some(-0.65625)]
        );
        performance.set_curve(CrossfaderCurve::Linear);
        performance.set_assignment(Side::A, CrossfaderAssignment::A);
        performance.set_fader(Fader::Gain(Side::A), 1.0);

        let c_frame = performance.channels[2].deck.transport.frame();
        performance.set_four_decks(false);
        assert_eq!(performance.shown_decks(), Side::MAIN);
        assert!(performance.channels[0].deck.transport.is_playing());
        assert!(performance.channels[1].deck.transport.is_playing());
        assert!(!performance.channels[2].deck.transport.is_playing());
        assert!(!performance.channels[3].deck.transport.is_playing());
        assert_eq!(performance.row_status(track.id), "A + B");
        assert_eq!(master.by_ref().nth(128), Some(0.125));
        assert_eq!(master.next(), Some(-0.125));
        performance.set_four_decks(true);
        assert_eq!(performance.channels[2].deck.transport.frame(), c_frame);
        assert!(performance.channels[2].deck.loaded.is_some());
        assert!(!performance.channels[2].deck.transport.is_playing());

        progress.stop();
        assert!(master.next().is_some());
        let recorded: Vec<_> = blocks
            .iter()
            .flat_map(|block| block.samples().to_vec())
            .collect();
        assert_eq!(&recorded[..2], &[0.46875, -0.46875]);
        assert!(recorded.chunks_exact(2).any(|pair| pair == [0.625, -0.625]));
        assert!(
            recorded
                .chunks_exact(2)
                .any(|pair| pair == [0.65625, -0.65625])
        );
    }
}
