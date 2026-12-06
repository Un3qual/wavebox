use gpui::{Context, div, prelude::*, px, rgb};

use crate::{
    MusicalKey,
    desktop::{
        ACCENT, Icon, MUTED, PreviewDeck, audio::MAX_KEY_SHIFT, header_button, icon_button,
        style::ControlHint,
    },
};

use super::{Performance, Side};

impl Performance {
    pub(super) fn sounding_key(&self, side: Side) -> Option<MusicalKey> {
        let channel = &self.channels[side as usize];
        let key = channel.deck.loaded.as_ref()?.track.key?;
        let shift = channel.deck.transport.key_shift().unwrap_or_else(|| {
            if channel.deck.transport.key_locked() || self.speed(side) == 0.0 {
                0
            } else {
                (12.0 * self.speed(side).log2()).round() as i8
            }
        });
        Some(key.transposed(shift))
    }

    pub(super) fn set_key_shift(&mut self, side: Side, shift: Option<i8>) {
        let channel = &mut self.channels[side as usize];
        if channel.deck.ready_track().is_some() {
            channel.deck.transport.set_key_shift(shift);
            self.target = side;
        }
    }

    fn key_sync_shift(&self, side: Side) -> Option<i8> {
        let channel = &self.channels[side as usize];
        let partner = &self.channels[side.other() as usize];
        if channel.deck.load.is_some() || partner.deck.load.is_some() {
            return None;
        }
        let own_key = channel.deck.loaded.as_ref()?.track.key?;
        let partner_key = self.sounding_key(side.other())?;
        let shift = own_key.shift_to_match(partner_key);
        // The two tritone shifts reach the same key. Keep the nearer octave.
        Some(
            if shift == -MAX_KEY_SHIFT && channel.deck.transport.key_shift().unwrap_or(0) > 0 {
                MAX_KEY_SHIFT
            } else {
                shift
            },
        )
    }

    fn sync_key(&mut self, side: Side) {
        if let Some(shift) = self.key_sync_shift(side) {
            self.set_key_shift(side, Some(shift));
        }
    }
}

impl PreviewDeck {
    pub(super) fn render_key_controls(
        &self,
        side: Side,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let channel = &self.performance.channels[side as usize];
        let active = channel.deck.transport.key_shift();
        let shift = active.unwrap_or(0);
        let enabled = channel.deck.load.is_none();
        let can_sync = self.performance.key_sync_shift(side).is_some();
        let key_button = |id, glyph, label, enabled: bool, change: fn(i8) -> i8| {
            icon_button(id, glyph, label)
                .w_6()
                .h_6()
                .when(!enabled, |button| button.opacity(0.45).cursor_default())
                .when(enabled, |button| {
                    button.on_click(cx.listener(move |deck, _, window, cx| {
                        let shift = deck.performance.channels[side as usize]
                            .deck
                            .transport
                            .key_shift()
                            .unwrap_or(0);
                        let next = change(shift);
                        deck.performance
                            .set_key_shift(side, (next != 0).then_some(next));
                        deck.main.focus.focus(window, cx);
                        cx.notify();
                    }))
                })
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().text_xs().text_color(rgb(MUTED)).child("Key Shift"))
            .child(key_button(
                "key-shift-down",
                Icon::Minus,
                "Lower key one semitone",
                enabled && shift > -MAX_KEY_SHIFT,
                |shift| shift - 1,
            ))
            .child(
                div()
                    .text_center()
                    .text_xs()
                    .font_family("Menlo")
                    .flex_none()
                    .w(px(52.0))
                    .whitespace_nowrap()
                    .text_color(rgb(if active.is_some() { ACCENT } else { MUTED }))
                    .child(format!("{shift:+} st")),
            )
            .child(key_button(
                "key-shift-up",
                Icon::Plus,
                "Raise key one semitone",
                enabled && shift < MAX_KEY_SHIFT,
                |shift| shift + 1,
            ))
            .child(key_button(
                "key-shift-reset",
                Icon::Reset,
                "Reset key shift",
                enabled && active.is_some(),
                |_| 0,
            ))
            .child(
                header_button("key-sync", "Key Sync")
                    .h_6()
                    .px_1()
                    .text_xs()
                    .tooltip(move |_, cx| {
                        cx.new(|_| {
                            ControlHint(if can_sync {
                                "Match the other deck's key or relative key"
                            } else {
                                "Both decks need tracks with known keys"
                            })
                        })
                        .into()
                    })
                    .when(!can_sync, |button| button.opacity(0.45).cursor_default())
                    .when(can_sync, |button| {
                        button.on_click(cx.listener(move |deck, _, window, cx| {
                            deck.performance.sync_key(side);
                            deck.main.focus.focus(window, cx);
                            cx.notify();
                        }))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        desktop::{TrackRow, audio::PreviewAudio},
        fixture::FIXTURE_TRACKS,
    };

    use super::*;

    #[test]
    fn key_sync_matches_the_partner_shift_and_leaves_unknown_keys_alone() {
        let mut performance = Performance::default();
        let mut a = TrackRow::fixture(FIXTURE_TRACKS[0]);
        a.key = MusicalKey::from_code(21);
        let mut b = TrackRow::fixture(FIXTURE_TRACKS[1]);
        b.key = None;
        assert!(performance.replace_track(Side::A, a, PreviewAudio::fixture(110), None));
        assert!(performance.replace_track(Side::B, b.clone(), PreviewAudio::fixture(110), None));

        performance.set_key_shift(Side::A, Some(-1));
        performance.sync_key(Side::A);
        assert_eq!(performance.channels[0].deck.transport.key_shift(), Some(-1));

        performance.apply_track_update(&crate::desktop::track_update::TrackUpdate::Key(
            b.id,
            MusicalKey::from_code(0).unwrap(),
        ));
        performance.set_key_shift(Side::B, Some(2));
        performance.sync_key(Side::A);
        assert_eq!(performance.channels[0].deck.transport.key_shift(), Some(2));
        assert_eq!(performance.harmonic_reference().unwrap().to_string(), "10A");
        assert_eq!(
            performance.sounding_key(Side::B).unwrap().to_string(),
            "10B"
        );

        performance.set_key_shift(Side::B, None);
        performance.channels[1].tempo = 0.08;
        performance.sync_key(Side::A);
        assert_eq!(performance.channels[0].deck.transport.key_shift(), Some(1));

        performance.set_key_shift(Side::B, Some(0));
        performance.sync_key(Side::A);
        assert_eq!(performance.channels[0].deck.transport.key_shift(), Some(0));
        assert!(!performance.channels[0].deck.transport.key_locked());

        assert!(performance.replace_track(Side::A, b, PreviewAudio::fixture(110), None));
        assert_eq!(performance.channels[0].deck.transport.key_shift(), None);
    }
}
