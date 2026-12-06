use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::Duration,
};

const BLOCK_SAMPLES: usize = 2048;
const MAX_FRAMES: u64 = (u32::MAX as u64 - 4096) / 8;

pub(in crate::desktop) struct Block {
    samples: [f32; BLOCK_SAMPLES],
    len: usize,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            samples: [0.0; BLOCK_SAMPLES],
            len: 0,
        }
    }
}

impl Block {
    pub fn samples(&self) -> &[f32] {
        &self.samples[..self.len]
    }
}

#[derive(Default)]
pub(in crate::desktop) struct Progress {
    frames: AtomicU64,
    stop: AtomicBool,
    ended: AtomicBool,
    interrupted: AtomicBool,
}

impl Progress {
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    pub fn elapsed(&self, rate: u32) -> Duration {
        Duration::from_secs_f64(self.frames() as f64 / f64::from(rate))
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    pub fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Relaxed)
    }
}

pub(in crate::desktop) struct Capture {
    progress: Arc<Progress>,
    blocks: SyncSender<Block>,
    pending: Block,
    frames: u64,
    left: f32,
}

pub(in crate::desktop) fn capture() -> (Capture, Arc<Progress>, Receiver<Block>) {
    let (blocks, receive) = sync_channel(64);
    let progress = Arc::new(Progress::default());
    (
        Capture {
            progress: progress.clone(),
            blocks,
            pending: Block::default(),
            frames: 0,
            left: 0.0,
        },
        progress,
        receive,
    )
}

impl Capture {
    fn append(&mut self, right: f32) -> bool {
        self.pending.samples[self.pending.len..self.pending.len + 2]
            .copy_from_slice(&[self.left, right]);
        self.pending.len += 2;
        self.frames += 1;
        self.progress.frames.store(self.frames, Ordering::Relaxed);
        (self.pending.len < BLOCK_SAMPLES || self.flush()) && self.frames < MAX_FRAMES
    }

    fn flush(&mut self) -> bool {
        if self.pending.len != 0
            && self
                .blocks
                .try_send(std::mem::take(&mut self.pending))
                .is_err()
        {
            self.progress.interrupted.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.flush();
        if !self.progress.stop.load(Ordering::Acquire) {
            self.progress.interrupted.store(true, Ordering::Relaxed);
        }
        self.progress.ended.store(true, Ordering::Release);
    }
}

pub(super) struct Recorder {
    commands: Receiver<Capture>,
    active: Option<Capture>,
    channel: u16,
    channels: u16,
}

impl Recorder {
    pub fn new(channels: u16) -> (Self, SyncSender<Capture>) {
        let (port, commands) = sync_channel(1);
        (
            Self {
                commands,
                active: None,
                channel: 0,
                channels,
            },
            port,
        )
    }

    pub fn push(&mut self, sample: f32) {
        if self.channel == 0 {
            if self.active.is_none() {
                self.active = self.commands.try_recv().ok();
            }
            if self
                .active
                .as_ref()
                .is_some_and(|capture| capture.progress.stop.load(Ordering::Acquire))
            {
                self.active = None;
            }
        }
        if let Some(capture) = &mut self.active {
            if self.channel == 0 {
                capture.left = sample;
            }
            if (self.channels == 1 || self.channel == 1) && !capture.append(sample) {
                self.active = None;
            }
        }
        self.channel = (self.channel + 1) % self.channels;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rodio::{buffer::SamplesBuffer, nz};

    use super::super::metered_mixer;
    use super::*;

    #[test]
    fn capture_taps_the_first_pair_of_a_wide_master_and_flushes_complete_frames() {
        let rate = nz!(48_000);
        let channels = nz!(4);
        let (mixer, mut mix, port) = metered_mixer(channels, rate, Arc::default());
        let (capture, progress, blocks) = capture();
        assert!(port.try_send(capture).is_ok());
        mixer.add(SamplesBuffer::new(
            channels,
            rate,
            [0.25, -0.5, 0.5, -0.75].repeat(2),
        ));
        mixer.add(SamplesBuffer::new(
            channels,
            rate,
            [0.125, 0.25, -0.25, 0.5].repeat(2),
        ));
        assert_eq!(
            mix.by_ref().take(8).collect::<Vec<_>>(),
            [0.375, -0.25, 0.25, -0.25].repeat(2)
        );
        progress.stop();
        assert_eq!(mix.next(), Some(0.0));
        let block = blocks.recv().unwrap();
        assert_eq!(block.samples(), &[0.375, -0.25, 0.375, -0.25]);
        assert!(blocks.recv().is_err());
        assert_eq!(progress.frames(), 2);
    }
}
