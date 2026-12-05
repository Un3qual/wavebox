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
#[derive(Default)]
pub(super) struct CensorInbox {
    ready: AtomicBool,
    pending: Mutex<Arc<[CensorFrames]>>,
}

impl CensorInbox {
    pub fn send(&self, regions: Arc<[CensorFrames]>) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *pending = regions;
        self.ready.store(true, Ordering::Release);
    }

    pub fn receive(&self, cached: &mut Arc<[CensorFrames]>) {
        if self.ready.load(Ordering::Acquire)
            && let Ok(mut pending) = self.pending.try_lock()
        {
            std::mem::swap(cached, &mut pending);
            self.ready.store(false, Ordering::Relaxed);
        }
    }
}
