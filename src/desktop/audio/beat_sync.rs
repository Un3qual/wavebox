use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};

use crate::TrackPreparation;

use super::{LoopFrames, PlaybackControl};
use crate::desktop::beatgrid::BeatGrid;

pub(in crate::desktop) const MIN_SYNC_SPEED: f32 = 0.5;
pub(in crate::desktop) const MAX_SYNC_SPEED: f32 = 1.5;

// The GUI replaces the pending configuration. The audio thread only tries
// the lock when a new configuration is waiting, and retries on a later frame
// if the GUI still owns it.
#[derive(Default)]
pub(super) struct SyncInbox {
    ready: AtomicBool,
    pending: Mutex<Option<Option<BeatLink>>>,
}

impl SyncInbox {
    pub fn send(&self, link: Option<BeatLink>) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *pending = Some(link);
        self.ready.store(true, Ordering::Release);
    }

    fn receive(&self) -> Option<Option<BeatLink>> {
        if !self.ready.load(Ordering::Acquire) {
            return None;
        }
        let mut pending = self.pending.try_lock().ok()?;
        self.ready.store(false, Ordering::Relaxed);
        pending.take()
    }
}

#[derive(Clone)]
pub(in crate::desktop) struct BeatLink {
    master: Weak<PlaybackControl>,
    master_grid: Arc<TrackPreparation>,
    follower_grid: Arc<TrackPreparation>,
    master_frame_us: f64,
    master_frames: usize,
}

impl BeatLink {
    pub(super) fn new(
        master: &Arc<PlaybackControl>,
        master_grid: Arc<TrackPreparation>,
        follower_grid: Arc<TrackPreparation>,
        master_rate: u32,
        master_frames: usize,
    ) -> Self {
        Self {
            master: Arc::downgrade(master),
            master_grid,
            follower_grid,
            master_frame_us: 1_000_000.0 / f64::from(master_rate),
            master_frames,
        }
    }

    pub(super) fn points_to(&self, master: &Arc<PlaybackControl>) -> bool {
        std::ptr::eq(self.master.as_ptr(), Arc::as_ptr(master))
    }
}

struct BeatPosition {
    start: f64,
    span: f64,
    progress: f64,
}

impl BeatPosition {
    fn at(grid: &BeatGrid<'_>, time: f64) -> Option<Self> {
        let start = grid.at_or_before(time)?;
        let span = grid.next(start)? - start;
        (span > 0.0).then(|| Self {
            start,
            span,
            progress: ((time - start) / span).clamp(0.0, 1.0),
        })
    }
}

struct Follower {
    link: BeatLink,
    speed: Option<f64>,
    realign: bool,
    master_epoch: usize,
}

impl Follower {
    fn update(
        &mut self,
        phase: f64,
        frame_us: f64,
        end: usize,
        looping: Option<LoopFrames>,
    ) -> Option<(f64, Option<f64>)> {
        let master = self.link.master.upgrade()?;
        let master_phase = master.phase();
        if master.command.load(Ordering::Acquire) != 0
            || master_phase >= self.link.master_frames as f64
        {
            self.realign = true;
            return None;
        }

        let epoch = master.seek_epoch.load(Ordering::Relaxed);
        self.realign |= self.master_epoch != epoch;
        self.master_epoch = epoch;

        let master_grid = BeatGrid(&self.link.master_grid.grid);
        let follower_grid = BeatGrid(&self.link.follower_grid.grid);
        let lead = BeatPosition::at(&master_grid, master_phase * self.link.master_frame_us)?;
        let follow = BeatPosition::at(&follower_grid, phase * frame_us)?;
        let speed = master.speed() * (follow.span / lead.span);
        let nominal = speed.clamp(f64::from(MIN_SYNC_SPEED), f64::from(MAX_SYNC_SPEED));
        let valid = nominal == speed;
        self.realign |= !valid;
        let delta = lead.progress - follow.progress;
        // Pick the closest matching beat, across the previous or next beat if needed.
        let nearest = delta.round();
        let error_us = (delta - nearest) * follow.span;
        let mut target = None;
        let mut corrected = nominal;
        if valid && self.realign {
            let (first, last) = looping.map_or((0, end), |range| (range.start, range.end));
            let allowed = first as f64..last as f64;
            let position_in_beat = |start| {
                let span = follower_grid.next(start)? - start;
                Some((start + lead.progress * span) / frame_us)
            };
            let start = follower_grid.offset(follow.start, -(nearest as i32), true)?;
            let aligned = position_in_beat(start)?;
            // At an edge, choose another beat inside the playing range and
            // interpolate within its own span. A tempo change can make the
            // beat on the opposite side of a loop a different length.
            let aligned = if aligned < allowed.start {
                let last_beat = follower_grid.at_or_before((allowed.end - 0.5) * frame_us)?;
                position_in_beat(if looping.is_some() {
                    last_beat
                } else {
                    follower_grid.next(start)?
                })?
            } else if aligned >= allowed.end {
                let first_beat = follower_grid.at_or_before((allowed.start + 0.5) * frame_us)?;
                position_in_beat(if looping.is_some() {
                    first_beat
                } else {
                    follower_grid.offset(start, -1, true)?
                })?
            } else {
                aligned
            };
            if allowed.contains(&aligned) && error_us.abs() > 600.0 {
                target = Some(aligned);
            }
            self.realign = false;
        } else if valid && error_us.abs() > 600.0 {
            // Smooth out drift over a few beats without repeated seeks or
            // chasing the mixer's sub-millisecond resampling lookahead.
            corrected += (error_us / 180_000.0).clamp(-nominal * 0.03, nominal * 0.03);
        }
        self.speed = Some(corrected.clamp(f64::from(MIN_SYNC_SPEED), f64::from(MAX_SYNC_SPEED)));
        // The rate is always positive. Use its sign bit to publish the
        // out-of-range indicator alongside the reported tempo.
        Some((if valid { nominal } else { -nominal }, target))
    }
}

#[derive(Default)]
pub(super) struct BeatFollower {
    follower: Option<Follower>,
    frames_until_update: u8,
}

impl BeatFollower {
    pub fn advance(
        &mut self,
        control: &PlaybackControl,
        phase: f64,
        rate: u32,
        frames: usize,
        looping: Option<LoopFrames>,
        resumed: bool,
    ) -> Option<f64> {
        if resumed {
            self.frames_until_update = 0;
            if let Some(follower) = &mut self.follower {
                follower.realign = true;
            }
        }
        if self.frames_until_update != 0 {
            self.frames_until_update -= 1;
            return None;
        }
        self.frames_until_update = 63;
        if let Some(link) = control.sync_inbox.receive() {
            self.follower = link.map(|link| Follower {
                link,
                speed: None,
                realign: true,
                master_epoch: 0,
            });
        }
        let follower = self.follower.as_mut()?;
        let frame_us = 1_000_000.0 / f64::from(rate);
        if let Some((nominal, target)) = follower.update(phase, frame_us, frames, looping) {
            control
                .follow_speed
                .store((nominal as f32).to_bits(), Ordering::Relaxed);
            if target.is_some() {
                self.frames_until_update = 0;
            }
            target
        } else {
            let nominal = f32::from_bits(control.follow_speed.load(Ordering::Relaxed)).abs();
            follower.speed = (nominal > 0.0).then_some(f64::from(nominal));
            None
        }
    }

    pub fn speed(&self) -> Option<f64> {
        self.follower.as_ref()?.speed
    }
}

#[cfg(test)]
mod tests {
    use crate::GridAnchor;

    use super::*;

    #[test]
    fn realigning_across_loop_out_uses_the_destination_beats_span() {
        let anchor = |start_us, bpm| GridAnchor {
            start_us,
            bpm,
            meter: "4/4".into(),
            beat: 1,
        };
        let leader_grid = Arc::new(TrackPreparation {
            grid: vec![anchor(0, 120.0)],
            ..TrackPreparation::default()
        });
        let follower_grid = Arc::new(TrackPreparation {
            grid: vec![anchor(0, 120.0), anchor(1_000_000, 150.0)],
            ..TrackPreparation::default()
        });
        let rate = 8_000;
        let master = Arc::new(PlaybackControl::new(3_000, 1.0));
        let mut follower = Follower {
            link: BeatLink::new(&master, leader_grid, follower_grid, rate, 48_000),
            speed: None,
            realign: true,
            master_epoch: 0,
        };
        let range = LoopFrames::new(8_000, 20_800, 48_000);
        let (_, position) = follower.update(8_000.0, 125.0, 48_000, range).unwrap();
        assert!((position.unwrap() - 20_000.0).abs() < 0.001);
    }
}
