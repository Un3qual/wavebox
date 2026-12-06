use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

#[derive(Default)]
pub(super) struct Peak(AtomicU32);

impl Peak {
    fn publish(&self, value: f32) {
        self.0.fetch_max(value.to_bits(), Ordering::Relaxed);
    }

    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::Relaxed))
    }
}

pub(super) struct PeakCapture {
    peak: Arc<Peak>,
    current: f32,
    samples: usize,
    interval: usize,
}

impl PeakCapture {
    pub fn new(peak: Arc<Peak>, rate: u32, channels: usize) -> Self {
        let interval = (rate / 250).max(1) as usize * channels;
        Self {
            peak,
            current: 0.0,
            samples: interval,
            interval,
        }
    }

    pub fn push(&mut self, sample: f32) {
        let magnitude = sample.abs();
        if !magnitude.is_nan() {
            self.current = self.current.max(magnitude.min(f32::MAX));
        }
        self.samples -= 1;
        if self.samples == 0 {
            self.publish();
            self.samples = self.interval;
        }
    }

    fn publish(&mut self) {
        if self.current > 0.0 {
            self.peak.publish(std::mem::take(&mut self.current));
        }
    }
}

impl Drop for PeakCapture {
    fn drop(&mut self) {
        self.publish();
    }
}
