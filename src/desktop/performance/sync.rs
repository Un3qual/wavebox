use gpui::{Context, div, prelude::*, rgb};

use crate::desktop::{
    PreviewDeck, SELECTED, WARNING,
    audio::{BeatLink, SyncRate},
    beatgrid::bpm_at,
    header_button,
};

use super::{Channel, Performance, Side};

pub(super) fn grid_bpm(channel: &Channel) -> Option<f64> {
    let loaded = channel.deck.loaded.as_ref()?;
    let grid = &loaded.preparation.as_ref()?.grid;
    let time = loaded.audio.duration_at(channel.deck.transport.frame());
    bpm_at(grid, time.as_micros() as i64).filter(|bpm| bpm.is_finite() && *bpm > 0.0)
}

impl Performance {
    fn sync_ratio(&self, side: Side) -> Option<f32> {
        let channel = &self.channels[side as usize];
        let follow = grid_bpm(channel)? / channel.sync_rate.factor();
        #[cfg(target_os = "macos")]
        if let Some(link) = self.link {
            return Some((link.bpm / follow) as f32);
        }
        let master = self.sync_master.filter(|&master| master != side)?;
        let lead = grid_bpm(&self.channels[master as usize])?;
        let speed = self.manual_speed(master);
        (speed > 0.0).then_some((lead / follow) as f32 * speed)
    }

    pub(super) fn following(&self, side: Side) -> bool {
        self.channels[side as usize].deck.transport.is_synced()
    }

    pub(super) fn speed(&self, side: Side) -> f32 {
        let channel = &self.channels[side as usize];
        let transport = &channel.deck.transport;
        let limits = channel.sync_rate.limits();
        if transport.is_synced() {
            return transport
                .synced_speed()
                .or_else(|| {
                    self.sync_ratio(side)
                        .map(|ratio| ratio.clamp(*limits.start(), *limits.end()))
                })
                .unwrap_or_else(|| self.manual_speed(side));
        }
        self.manual_speed(side)
    }

    pub(super) fn release_sync(&mut self, side: Side) -> bool {
        if !self.following(side) {
            return false;
        }
        let speed = self.speed(side);
        let channel = &mut self.channels[side as usize];
        channel.tempo = speed - 1.0;
        channel.deck.transport.set_beat_sync(None, speed);
        true
    }

    pub(super) fn release_all_sync(&mut self) {
        for side in Side::ALL {
            self.release_sync(side);
        }
    }

    pub(super) fn release_stopped_master(&mut self) -> bool {
        self.sync_master.is_some_and(|master| {
            let leader = &self.channels[master as usize].deck.transport;
            let release = Side::ALL.map(|side| {
                side != master
                    && self.following(side)
                    && (!leader.is_playing()
                        || !self.channels[side as usize]
                            .deck
                            .transport
                            .follows_source(leader))
            });
            let mut changed = false;
            for (side, release) in Side::ALL.into_iter().zip(release) {
                if release {
                    changed |= self.release_sync(side);
                }
            }
            changed
        })
    }

    pub(super) fn update_sync_preparation(&mut self, side: Side) {
        if self.sync_master == Some(side) {
            self.release_all_sync();
            if grid_bpm(&self.channels[side as usize]).is_none() {
                self.sync_master = None;
            }
        } else {
            self.release_sync(side);
        }
    }

    fn sync_link(&self, side: Side) -> Option<BeatLink> {
        let channel = &self.channels[side as usize];
        if channel.deck.load.is_some() || channel.deck.transport.reversing() {
            return None;
        }
        let follower_grid = channel.deck.loaded.as_ref()?.preparation.clone()?;
        #[cfg(target_os = "macos")]
        if self.link.is_some() {
            return Some(BeatLink::output_link(follower_grid).with_rate(channel.sync_rate));
        }
        let master = self.sync_master.filter(|&master| master != side)?;
        let leader = &self.channels[master as usize];
        let master = leader.deck.loaded.as_ref()?;
        let master_grid = master.preparation.clone()?;
        leader
            .deck
            .transport
            .beat_link(&master.audio, master_grid, follower_grid)
            .map(|link| link.with_rate(channel.sync_rate))
    }

    fn can_follow(&self, side: Side) -> bool {
        self.sync_ratio(side).is_some() && self.sync_link(side).is_some()
    }

    fn can_lead(&self, side: Side) -> bool {
        #[cfg(target_os = "macos")]
        if self.link.is_some() {
            return false;
        }
        let channel = &self.channels[side as usize];
        !channel.deck.transport.reversing() && grid_bpm(channel).is_some()
    }

    pub(super) fn select_master(&mut self, side: Side) {
        if !self.can_lead(side) {
            return;
        }
        self.release_all_sync();
        self.sync_master = (self.sync_master != Some(side)).then_some(side);
        self.target = side;
    }

    pub(super) fn toggle_sync(&mut self, side: Side) {
        if self.release_sync(side) {
            self.target = side;
            return;
        }
        let Some((link, speed)) = self.sync_link(side).zip(self.sync_ratio(side)) else {
            return;
        };
        self.target = side;
        if self.bending.is_some_and(|(deck, _)| deck == side) {
            self.release_bend();
        }
        if self.drag == Some(super::MixerDrag::Slider(super::Fader::Tempo(side))) {
            self.drag = None;
        }
        self.apply_sync(side, link, speed);
    }

    fn apply_sync(&mut self, side: Side, link: BeatLink, speed: f32) {
        let channel = &mut self.channels[side as usize];
        let limits = channel.sync_rate.limits();
        channel
            .deck
            .transport
            .set_beat_sync(Some(link), speed.clamp(*limits.start(), *limits.end()));
    }

    fn set_sync_rate(&mut self, side: Side, rate: SyncRate) {
        self.channels[side as usize].sync_rate = rate;
        if self.following(side)
            && let Some((link, speed)) = self.sync_link(side).zip(self.sync_ratio(side))
        {
            self.apply_sync(side, link, speed);
        }
    }

    pub(super) fn reset_tempo(&mut self, side: Side) {
        if !self.following(side) {
            self.set_fader(super::Fader::Tempo(side), 0.5);
        }
    }
}

impl PreviewDeck {
    pub(super) fn render_sync_controls(
        &self,
        side: Side,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let master = self.performance.sync_master == Some(side);
        let can_lead = self.performance.can_lead(side);
        let following = self.performance.following(side);
        let can_follow = following || self.performance.can_follow(side);
        let rate = self.performance.channels[side as usize].sync_rate;
        let limited = following
            && self.performance.channels[side as usize]
                .deck
                .transport
                .sync_limited()
                .unwrap_or_else(|| {
                    self.performance
                        .sync_ratio(side)
                        .is_some_and(|ratio| !rate.limits().contains(&ratio))
                });

        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                header_button("beat-master", "Master")
                    .h_6()
                    .px_1()
                    .text_xs()
                    .when(master, |button| button.bg(rgb(SELECTED)))
                    .when(!can_lead, |button| button.opacity(0.45).cursor_default())
                    .when(can_lead, |button| {
                        button.on_click(cx.listener(move |deck, _, window, cx| {
                            deck.main.focus.focus(window, cx);
                            deck.performance.select_master(side);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                header_button("beat-sync", if limited { "Sync limited" } else { "Sync" })
                    .h_6()
                    .px_1()
                    .text_xs()
                    .when(following, |button| button.bg(rgb(SELECTED)))
                    .when(limited, |button| button.text_color(rgb(WARNING)))
                    .when(!can_follow, |button| button.opacity(0.45).cursor_default())
                    .when(can_follow, |button| {
                        button.on_click(cx.listener(move |deck, _, window, cx| {
                            deck.main.focus.focus(window, cx);
                            deck.performance.toggle_sync(side);
                            cx.notify();
                        }))
                    }),
            )
            .when(can_follow, |row| {
                row.child(
                    header_button("sync-rate", rate.label())
                        .h_6()
                        .px_1()
                        .text_xs()
                        .tooltip(|_, cx| {
                            cx.new(|_| {
                                crate::desktop::style::ControlHint(
                                    "Cycle Sync rate through normal, double, and half tempo",
                                )
                            })
                            .into()
                        })
                        .on_click(cx.listener(move |deck, _, _, cx| {
                            deck.performance.set_sync_rate(side, rate.next());
                            cx.notify();
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rodio::{mixer::mixer, nz};

    use crate::{
        GridAnchor, TrackPreparation,
        desktop::{
            LoadedTrack, TrackRow,
            audio::{AudioOutput, PreviewAudio},
        },
        fixture::FIXTURE_TRACKS,
    };

    use super::*;

    #[test]
    fn four_decks_follow_one_master_at_half_and_double_tempo() {
        let mut performance = Performance::default();
        performance.set_four_decks(true);
        let grid = Arc::new(TrackPreparation {
            grid: vec![GridAnchor {
                start_us: 0,
                bpm: 120.0,
                meter: "4/4".into(),
                beat: 1,
            }],
            ..TrackPreparation::default()
        });
        for side in [Side::A, Side::B, Side::C] {
            performance.channels[side as usize].deck.loaded = Some(LoadedTrack {
                track: TrackRow::fixture(FIXTURE_TRACKS[0]),
                audio: PreviewAudio::fixture(110),
                preparation: Some(grid.clone()),
            });
        }
        let (mixer, mut samples) = mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        performance.select_master(Side::A);
        performance.set_sync_rate(Side::B, SyncRate::Double);
        performance.set_sync_rate(Side::C, SyncRate::Half);
        for side in [Side::A, Side::B, Side::C] {
            if side != Side::A {
                performance.toggle_sync(side);
            }
            let channel = &mut performance.channels[side as usize];
            channel
                .deck
                .transport
                .toggle(&channel.deck.loaded.as_ref().unwrap().audio, &mut output)
                .unwrap();
        }
        samples.by_ref().take(512).for_each(drop);
        assert!(performance.following(Side::B) && performance.following(Side::C));
        assert_eq!(performance.speed(Side::B), 2.0);
        assert_eq!(performance.speed(Side::C), 0.5);
        performance.channels[0].deck.transport.park();
        assert!(performance.release_stopped_master());
        assert!(!performance.following(Side::B) && !performance.following(Side::C));
    }

    #[test]
    fn sync_survives_a_cue_refresh_and_releases_when_the_master_stops() {
        let mut performance = Performance::default();
        for (index, bpm) in [120.0, 124.0].into_iter().enumerate() {
            performance.channels[index].deck.loaded = Some(LoadedTrack {
                track: TrackRow::fixture(FIXTURE_TRACKS[index]),
                audio: PreviewAudio::fixture(110),
                preparation: Some(Arc::new(TrackPreparation {
                    grid: vec![GridAnchor {
                        start_us: 0,
                        bpm,
                        meter: "4/4".into(),
                        beat: 1,
                    }],
                    ..TrackPreparation::default()
                })),
            });
        }
        let (mixer, mut samples) = mixer(nz!(1), nz!(44_100));
        let mut output = AudioOutput::with_test_mixer(mixer);
        performance.select_master(Side::A);
        assert!(!performance.can_follow(Side::B));
        let a = &mut performance.channels[0];
        a.deck
            .transport
            .toggle(&a.deck.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        performance.toggle_sync(Side::B);
        assert!(performance.following(Side::B));
        assert!(!performance.channels[1].deck.transport.is_playing());
        let b = &mut performance.channels[1];
        b.deck
            .transport
            .toggle(&b.deck.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        samples.by_ref().take(512).for_each(drop);
        let speed = performance.speed(Side::B);
        assert!((speed * 124.0 - 120.0).abs() < 0.001);

        for index in [0, 1] {
            let loaded = performance.channels[index].deck.loaded.as_ref().unwrap();
            let id = loaded.track.id;
            let mut preparation = loaded.preparation.as_deref().unwrap().clone();
            preparation
                .marks
                .push(crate::PositionMark::hot_cue(0, 250_000));
            performance.refresh_preparation(id, &preparation);
            assert!(performance.following(Side::B));
        }

        performance.channels[0].deck.transport.park();
        performance.tick(0.0);
        assert!(!performance.following(Side::B));
        assert!((performance.speed(Side::B) - speed).abs() < f32::EPSILON);
        assert!(performance.channels[1].deck.transport.is_playing());
    }
}
