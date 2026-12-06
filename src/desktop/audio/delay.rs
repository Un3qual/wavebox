pub(super) struct DelayLine {
    samples: Vec<f32>,
    frames: usize,
    channels: usize,
    head: usize,
    valid: usize,
}

impl DelayLine {
    pub(super) fn new(frames: usize, channels: usize) -> Self {
        Self {
            samples: vec![0.0; frames * channels],
            frames,
            channels,
            head: 0,
            valid: 0,
        }
    }

    pub(super) fn capacity(&self) -> usize {
        self.frames
    }

    pub(super) fn has_history(&self) -> bool {
        self.valid != 0
    }

    pub(super) fn clear(&mut self) {
        // Invalidate prior samples without clearing or moving the buffer.
        self.valid = 0;
    }

    pub(super) fn read(&self, channel: usize, delay: usize) -> f32 {
        if delay > self.valid {
            return 0.0;
        }
        self.read_wrapped(channel, delay)
    }

    pub(super) fn read_wrapped(&self, channel: usize, delay: usize) -> f32 {
        let frame = if delay <= self.head {
            self.head - delay
        } else {
            self.frames - (delay - self.head)
        };
        self.samples[frame * self.channels + channel]
    }

    pub(super) fn current(&mut self, channel: usize) -> &mut f32 {
        &mut self.samples[self.head * self.channels + channel]
    }

    pub(super) fn push(&mut self, channel: usize, sample: f32) {
        *self.current(channel) = sample;
        self.advance(channel);
    }

    pub(super) fn advance(&mut self, channel: usize) -> bool {
        if channel + 1 != self.channels {
            return false;
        }
        self.head += 1;
        if self.head == self.frames {
            self.head = 0;
        }
        self.valid = (self.valid + 1).min(self.frames);
        true
    }
}
