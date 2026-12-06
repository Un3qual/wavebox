use std::{
    cell::Cell,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use rodio::cpal::StreamInstant;
use rusty_link::{AblLink, SessionState};

const DEFAULT_BPM: f64 = 120.0;
const QUANTUM: f64 = 4.0;

#[derive(Clone, Copy)]
pub(super) struct LinkFrame {
    pub beat: f64,
    pub span_us: f64,
}

thread_local! {
    static FRAME: Cell<Option<LinkFrame>> = const { Cell::new(None) };
}

pub(super) fn link_frame() -> Option<LinkFrame> {
    FRAME.get()
}

#[cfg(test)]
pub(super) fn with_link_frame<T>(frame: LinkFrame, render: impl FnOnce() -> T) -> T {
    let previous = FRAME.replace(Some(frame));
    let result = render();
    FRAME.set(previous);
    result
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::desktop) struct LinkStatus {
    pub bpm: f64,
    pub peers: u64,
}

pub(super) struct LinkBlock {
    first: LinkFrame,
    beats_per_frame: f64,
}

impl LinkBlock {
    pub fn render<T>(&self, frames: impl Iterator<Item = T>, mut render_frame: impl FnMut(T)) {
        for (index, frame) in frames.enumerate() {
            FRAME.set(Some(LinkFrame {
                beat: self.first.beat + index as f64 * self.beats_per_frame,
                ..self.first
            }));
            render_frame(frame);
        }
        FRAME.set(None);
    }
}

pub(in crate::desktop) struct LinkClock {
    connection: OnceLock<AblLink>,
    // Replacing the idle output can briefly have two callbacks. Serialize
    // Link's audio session capture without blocking either audio thread.
    state: Mutex<SessionState>,
    tempo: AtomicU64,
    pending_tempo: AtomicU64,
}

impl Default for LinkClock {
    fn default() -> Self {
        Self {
            connection: OnceLock::new(),
            state: Mutex::new(SessionState::new()),
            tempo: AtomicU64::new(DEFAULT_BPM.to_bits()),
            pending_tempo: AtomicU64::new(0),
        }
    }
}

impl LinkClock {
    pub fn enable(&self, enabled: bool) {
        if enabled {
            self.connection
                .get_or_init(|| AblLink::new(DEFAULT_BPM))
                .enable(true);
        } else if let Some(connection) = self.connection.get() {
            connection.enable(false);
            self.pending_tempo.store(0, Ordering::Relaxed);
        }
    }

    pub fn status(&self) -> Option<LinkStatus> {
        let connection = self.connection.get().filter(|link| link.is_enabled())?;
        Some(LinkStatus {
            bpm: f64::from_bits(self.tempo.load(Ordering::Relaxed)),
            peers: connection.num_peers(),
        })
    }

    pub fn set_tempo(&self, bpm: f64) {
        if (20.0..=999.0).contains(&bpm) {
            self.pending_tempo.store(bpm.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn block(&self, playback: StreamInstant, sample_rate: u32) -> Option<LinkBlock> {
        let connection = self.connection.get().filter(|link| link.is_enabled())?;
        let time = playback
            .duration_since(&StreamInstant::new(0, 0))?
            .as_micros()
            .try_into()
            .ok()?;
        let mut state = self.state.try_lock().ok()?;
        connection.capture_audio_session_state(&mut state);
        let requested = self.pending_tempo.swap(0, Ordering::Relaxed);
        if requested != 0 {
            state.set_tempo(f64::from_bits(requested), time);
            connection.commit_audio_session_state(&state);
        }
        self.tempo.store(state.tempo().to_bits(), Ordering::Relaxed);
        let beat = state.beat_at_time(time, QUANTUM);
        // Link compensates for clock drift, so use the timeline slope for
        // rendering and its nominal tempo for the user-facing display.
        let beats_per_second = state.beat_at_time(time.checked_add(1_000_000)?, QUANTUM) - beat;
        (beat.is_finite() && beats_per_second.is_finite() && beats_per_second > 0.0).then_some(
            LinkBlock {
                first: LinkFrame {
                    beat,
                    span_us: 1_000_000.0 / beats_per_second,
                },
                beats_per_frame: beats_per_second / f64::from(sample_rate),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use rodio::{mixer::mixer, nz};

    use crate::{GridAnchor, TrackPreparation};

    use super::{
        super::{BeatLink, PreviewAudio, Transport},
        *,
    };

    #[test]
    #[ignore = "opens the BlackHole 16ch virtual device and an Ableton Link session"]
    fn link_output_remains_locked_on_blackhole() -> super::super::AudioResult<()> {
        use crate::desktop::audio::OutputBuffer;
        for buffer in [OutputBuffer::Frames128, OutputBuffer::Frames1024] {
            check_blackhole_phase(buffer)?;
        }
        Ok(())
    }

    fn check_blackhole_phase(
        buffer: crate::desktop::audio::OutputBuffer,
    ) -> super::super::AudioResult<()> {
        use std::{sync::mpsc, time::Duration};

        use super::super::{AudioOutput, OutputPreferences, device::AudioDevice};
        use rodio::cpal::{
            DeviceId, SampleFormat,
            traits::{DeviceTrait, HostTrait, StreamTrait},
        };

        let id: DeviceId = "coreaudio:BlackHole16ch_UID".parse()?;
        let device = rodio::cpal::default_host()
            .device_by_id(&id)
            .ok_or("BlackHole 16ch is required")?;
        let mut output = AudioOutput::with_preferences(OutputPreferences {
            device: Some(AudioDevice {
                id: id.to_string(),
                name: "BlackHole 16ch".into(),
            }),
            buffer,
            ..OutputPreferences::default()
        });
        output.enable_link(true)?;
        assert_eq!(
            output.active_output().ok_or("No output stream")?.buffer,
            buffer.setting(),
        );
        let input = device.default_input_config()?;
        assert_eq!(input.sample_format(), SampleFormat::F32);
        let channels = usize::from(input.channels());
        let rate = input.sample_rate();
        let (send, receive) = mpsc::sync_channel(32);
        let mut last = false;
        let capture = device.build_input_stream::<f32, _, _>(
            &input.config(),
            move |data, info| {
                let Some(time) = info
                    .timestamp()
                    .callback
                    .duration_since(&StreamInstant::new(0, 0))
                else {
                    return;
                };
                let first_us = time.as_micros() as i64;
                for (index, frame) in data.chunks_exact(channels).enumerate() {
                    let on = frame[0] > 0.2;
                    if on && !last {
                        let time = first_us + (index as i64 * 1_000_000 / i64::from(rate));
                        let _ = send.try_send(time);
                    }
                    last = on;
                }
            },
            |error| eprintln!("BlackHole capture: {error}"),
            None,
        )?;
        capture.play()?;
        let clock = output.link_clock.clone();
        let connection = clock.connection.get().ok_or("Link was not enabled")?;
        let mut state = SessionState::new();
        connection.capture_app_session_state(&mut state);
        assert_eq!(
            connection.num_peers(),
            0,
            "Run the phase measurement in a local solo session"
        );
        let input_rate = nz!(44_100);
        let mut samples = vec![0.0; 5 * input_rate.get() as usize];
        for start in (0..samples.len()).step_by(input_rate.get() as usize / 2) {
            samples[start..start + 100].fill(0.7);
        }
        let audio = PreviewAudio::new(samples, nz!(1), input_rate);
        let prepared = TrackPreparation {
            grid: vec![GridAnchor {
                bpm: 120.0,
                start_us: 0,
                beat: 1,
                meter: "4/4".into(),
            }],
            ..TrackPreparation::default()
        };
        let mut deck = Transport::for_performance(crate::desktop::performance::Side::A);
        deck.set_beat_sync(Some(BeatLink::output_link(prepared.into())), 1.0);
        deck.launch(0, &audio, &mut output)?;
        let mut offsets = Vec::new();
        for _ in 0..6 {
            let time = receive.recv_timeout(Duration::from_secs(2))?;
            let beat = state.beat_at_time(time, QUANTUM);
            offsets.push((beat - beat.round()) * 500.0);
        }
        deck.park();
        drop(capture);
        output.enable_link(false)?;
        println!("BlackHole phase offsets in ms at {buffer:?}: {offsets:?}");
        assert!(offsets[2..].iter().all(|offset| offset.abs() < 2.0));
        Ok(())
    }

    #[test]
    fn linked_audio_pulses_follow_the_output_clock_through_resampling() {
        let input_rate = nz!(44_100);
        let output_rate = nz!(48_000);
        let span = 60_000_000.0 / 132.0;
        let mut samples = vec![0.0; 4 * input_rate.get() as usize];
        for start in (0..samples.len()).step_by(input_rate.get() as usize / 2) {
            samples[start..start + 40].fill(0.7);
        }
        let audio = PreviewAudio::new(samples, nz!(1), input_rate);
        let (mixer, mut output) = mixer(nz!(2), output_rate);
        let grid = GridAnchor {
            start_us: 0,
            bpm: 120.0,
            meter: "4/4".into(),
            beat: 1,
        };
        let preparation = TrackPreparation {
            grid: vec![grid],
            ..TrackPreparation::default()
        };
        let mut deck = Transport::for_performance(crate::desktop::performance::Side::A);
        deck.set_beat_sync(Some(BeatLink::output_link(preparation.into())), 1.1);
        deck.start_source(&mixer, &audio);
        let beats_per_frame = 132.0 / 60.0 / f64::from(output_rate.get());
        let mut onsets = Vec::new();
        let mut audible = false;
        for start in (0..96_000).step_by(239) {
            let block = LinkBlock {
                first: LinkFrame {
                    beat: f64::from(start) * beats_per_frame,
                    span_us: span,
                },
                beats_per_frame,
            };
            block.render(start..(start + 239).min(96_000), |index| {
                let active = output.next().unwrap_or_default() > 0.2;
                output.next();
                if active && !audible {
                    onsets.push(index);
                }
                audible = active;
            });
        }
        assert_eq!(onsets.len(), 5, "{onsets:?}");
        for (beat, onset) in onsets.into_iter().enumerate() {
            let ideal = (beat as f64 / beats_per_frame).round() as i32;
            assert!((onset - ideal).abs() <= 24, "{onset} vs {ideal}");
        }
        assert!(link_frame().is_none());
    }
}
