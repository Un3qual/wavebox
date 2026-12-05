use gpui::{Context, div, prelude::*, rgb};

use crate::desktop::{
    PreviewDeck, SELECTED, WARNING,
    audio::{BeatLink, MAX_SYNC_SPEED, MIN_SYNC_SPEED},
    beatgrid::bpm_at,
    header_button,
};

use super::{Channel, Performance, Side, TEMPO_RANGE};

pub(super) fn grid_bpm(channel: &Channel) -> Option<f64> {
    let loaded = channel.loaded.as_ref()?;
    let grid = &loaded.preparation.as_ref()?.grid;
    let time = loaded.audio.duration_at(channel.transport.frame());
    bpm_at(grid, time.as_micros() as i64).filter(|bpm| bpm.is_finite() && *bpm > 0.0)
}

impl Performance {
    fn sync_ratio(&self, side: Side) -> Option<f32> {
        let follow = grid_bpm(&self.channels[side as usize])?;
        #[cfg(target_os = "macos")]
        if let Some(link) = self.link {
            return Some((link.bpm / follow) as f32);
        }
        let master = self.sync_master.filter(|&master| master == side.other())?;
        let lead = grid_bpm(&self.channels[master as usize])?;
        Some((lead / follow) as f32 * self.manual_speed(master))
    }

    pub(super) fn following(&self, side: Side) -> bool {
        self.channels[side as usize].transport.is_synced()
    }

    pub(super) fn speed(&self, side: Side) -> f32 {
        let transport = &self.channels[side as usize].transport;
        if transport.is_synced() {
            return transport
                .synced_speed()
                .or_else(|| {
                    self.sync_ratio(side)
                        .map(|ratio| ratio.clamp(MIN_SYNC_SPEED, MAX_SYNC_SPEED))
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
        channel.tempo_range = channel.tempo_range.max(channel.tempo.abs());
        channel.transport.set_beat_sync(None, speed);
        true
    }

    pub(super) fn release_all_sync(&mut self) {
        for side in Side::ALL {
            self.release_sync(side);
        }
    }

    pub(super) fn release_stopped_master(&mut self) -> bool {
        self.sync_master.is_some_and(|master| {
            let follower = master.other();
            let leader = &self.channels[master as usize].transport;
            let partner = &self.channels[follower as usize].transport;
            (!leader.is_playing() || !partner.follows_source(leader)) && self.release_sync(follower)
        })
    }

    pub(super) fn update_sync_preparation(&mut self, side: Side) {
        if self.sync_master == Some(side) {
            self.release_sync(side.other());
            if grid_bpm(&self.channels[side as usize]).is_none() {
                self.sync_master = None;
            }
        } else {
            self.release_sync(side);
        }
    }

    fn sync_link(&self, side: Side) -> Option<BeatLink> {
        let channel = &self.channels[side as usize];
        if channel.load.is_some() || channel.transport.reversing() {
            return None;
        }
        let follower_grid = channel.loaded.as_ref()?.preparation.clone()?;
        #[cfg(target_os = "macos")]
        if self.link.is_some() {
            return Some(BeatLink::output_link(follower_grid));
        }
        let leader = &self.channels[side.other() as usize];
        let master = leader.loaded.as_ref()?;
        let master_grid = master.preparation.clone()?;
        leader
            .transport
            .beat_link(&master.audio, master_grid, follower_grid)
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
        !channel.transport.reversing() && grid_bpm(channel).is_some()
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
        self.channels[side as usize]
            .transport
            .set_beat_sync(Some(link), speed.clamp(MIN_SYNC_SPEED, MAX_SYNC_SPEED));
    }

    pub(super) fn reset_tempo(&mut self, side: Side) {
        if !self.following(side) {
            self.channels[side as usize].tempo_range = TEMPO_RANGE;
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
        let limited = following
            && self.performance.channels[side as usize]
                .transport
                .sync_limited()
                .unwrap_or_else(|| {
                    self.performance
                        .sync_ratio(side)
                        .is_some_and(|ratio| !(MIN_SYNC_SPEED..=MAX_SYNC_SPEED).contains(&ratio))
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
                            deck.table_focus.focus(window);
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
                            deck.table_focus.focus(window);
                            deck.performance.toggle_sync(side);
                            cx.notify();
                        }))
                    }),
            )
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
    fn sync_survives_a_cue_refresh_and_releases_when_the_master_stops() {
        let mut performance = Performance::default();
        for (index, bpm) in [120.0, 124.0].into_iter().enumerate() {
            performance.channels[index].loaded = Some(LoadedTrack {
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
        a.transport
            .toggle(&a.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        performance.toggle_sync(Side::B);
        assert!(performance.following(Side::B));
        assert!(!performance.channels[1].transport.is_playing());
        let b = &mut performance.channels[1];
        b.transport
            .toggle(&b.loaded.as_ref().unwrap().audio, &mut output)
            .unwrap();
        samples.by_ref().take(512).for_each(drop);
        let speed = performance.speed(Side::B);
        assert!((speed * 124.0 - 120.0).abs() < 0.001);

        for index in [0, 1] {
            let loaded = performance.channels[index].loaded.as_ref().unwrap();
            let id = loaded.track.id;
            let mut preparation = loaded.preparation.as_deref().unwrap().clone();
            preparation
                .marks
                .push(crate::PositionMark::hot_cue(0, 250_000));
            performance.refresh_preparation(id, &preparation);
            assert!(performance.following(Side::B));
        }

        performance.channels[0].transport.park();
        performance.tick(0.0);
        assert!(!performance.following(Side::B));
        assert!((performance.speed(Side::B) - speed).abs() < f32::EPSILON);
        assert!(performance.channels[1].transport.is_playing());
    }
}
