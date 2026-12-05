use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use crate::{CensorEffect, CensorRegion};

use super::{LoopFrames, PreviewAudio};

#[derive(Clone, Copy)]
pub(super) struct CensorFrames {
    pub(super) bounds: LoopFrames,
    pub effect: CensorEffect,
}

impl CensorFrames {
    pub fn from_region(audio: &PreviewAudio, region: CensorRegion) -> Option<Self> {
        let bounds = LoopFrames::new(
            audio.frame_at_us(region.start_us),
            audio.frame_at_us(region.end_us),
            audio.frames,
        )?;
        Some(Self {
            bounds,
            effect: region.effect,
        })
    }

    pub fn at(regions: &[Self], frame: usize) -> Option<Self> {
        let index = regions.partition_point(|region| region.bounds.end <= frame);
        regions
            .get(index)
            .copied()
            .filter(|region| region.bounds.contains(frame))
    }

    pub fn reversed_frame(self, frame: usize) -> usize {
        self.bounds.end - 1 - (frame - self.bounds.start)
    }
}

// Edits are coalesced and latched once per interleaved frame. Playback never waits for the GUI.
pub(super) struct PlaybackInbox<T: ?Sized> {
    ready: AtomicBool,
    pending: Mutex<Option<Arc<T>>>,
}

impl<T: ?Sized> Default for PlaybackInbox<T> {
    fn default() -> Self {
        Self {
            ready: AtomicBool::new(false),
            pending: Mutex::new(None),
        }
    }
}

impl<T: ?Sized> PlaybackInbox<T> {
    pub fn send(&self, value: Arc<T>) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *pending = Some(value);
        self.ready.store(true, Ordering::Release);
    }

    pub fn receive(&self, cached: &mut Arc<T>) -> bool {
        if self.ready.load(Ordering::Acquire)
            && let Ok(mut pending) = self.pending.try_lock()
            && let Some(value) = pending.as_mut()
        {
            std::mem::swap(cached, value);
            self.ready.store(false, Ordering::Relaxed);
            return true;
        }
        false
    }
}
