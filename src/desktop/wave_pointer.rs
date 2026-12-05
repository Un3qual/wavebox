use gpui::{
    Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollWheelEvent, WeakEntity, Window, px,
};

use super::{
    LoadedTrack, PreviewDeck, Side,
    audio::{AudioOutput, PreviewAudio, Transport, WaveMotion},
    waveform::{WaveArea, WaveRange},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum WaveDeck {
    Preview,
    Performance(Side),
}

pub(super) struct WaveDeckAudio<'a> {
    pub audio: &'a PreviewAudio,
    pub transport: &'a mut Transport,
    pub error: &'a mut Option<String>,
}

#[derive(Clone, Copy)]
pub(super) struct WaveAnchor {
    frame: usize,
    rate: u32,
    pub frames: usize,
}

impl WaveAnchor {
    pub fn new(audio: &PreviewAudio, transport: &Transport) -> Self {
        Self {
            frame: transport.frame(),
            rate: audio.sample_rate.get(),
            frames: audio.frames,
        }
    }

    fn seconds(self, frame: usize) -> f64 {
        (frame as f64 - self.frame as f64) / f64::from(self.rate)
    }

    fn shifted(self, seconds: f64) -> usize {
        (self.frame as f64 + seconds * f64::from(self.rate))
            .round()
            .clamp(0.0, self.frames as f64) as usize
    }
}

pub(super) fn linked_wave_frames(
    source: WaveAnchor,
    peer: WaveAnchor,
    target: usize,
) -> (usize, usize) {
    let seconds = source.seconds(target).clamp(
        source.seconds(0).max(peer.seconds(0)),
        source.seconds(source.frames).min(peer.seconds(peer.frames)),
    );
    (source.shifted(seconds), peer.shifted(seconds))
}

#[derive(Clone, Copy)]
struct LinkedWave {
    source: WaveAnchor,
    peer_deck: WaveDeck,
    peer: WaveAnchor,
    acquired: bool,
}

#[derive(Clone, Copy)]
pub(super) struct WavePointer {
    deck: WaveDeck,
    area: WaveArea,
    range: WaveRange,
    pressed_at: Pixels,
    last_position: Pixels,
    frame: f64,
    anchor: usize,
    frames: usize,
    motion: WaveMotion,
    dragging: bool,
    acquired: bool,
    linked: Option<LinkedWave>,
}

impl WavePointer {
    fn includes(self, deck: WaveDeck) -> bool {
        self.deck == deck || self.linked.is_some_and(|linked| linked.peer_deck == deck)
    }

    fn target(&mut self, x: Pixels) -> Option<usize> {
        if !self.dragging && (x - self.pressed_at).abs() < px(3.0) {
            return None;
        }
        self.dragging = true;
        let dx = f64::from((x - self.last_position) / self.area.time_extent());
        self.last_position = x;
        self.frame =
            (self.frame - dx * self.range.span * self.frames as f64).clamp(0.0, self.frames as f64);
        Some(self.frame.round() as usize)
    }
}

pub(super) fn bind_wave_pointer(
    window: &mut Window,
    entity: WeakEntity<PreviewDeck>,
    bounds: impl Into<WaveArea>,
    deck: WaveDeck,
    range: WaveRange,
    motion: WaveMotion,
) {
    let area = bounds.into();
    let press = entity.clone();
    let movement = entity.clone();
    let wheel = entity.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble
            && event.button == MouseButton::Left
            && area.contains(event.position)
            && area.time_extent() > px(0.0)
        {
            let _ = press.update(cx, |view, cx| {
                view.press_wave(deck, area, range, area.position(event.position), motion, cx);
            });
        }
    });
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            let _ = movement.update(cx, |view, cx| {
                if view.waveform_grabbed(deck) {
                    if event.dragging() {
                        view.drag_wave(area.position(event.position), cx);
                    } else if view.finish_wave() {
                        cx.notify();
                    }
                }
            });
        }
    });
    window.on_mouse_event(move |event: &ScrollWheelEvent, phase, _, cx| {
        let delta = f64::from(f32::from(event.delta.pixel_delta(px(24.0)).y));
        if phase == DispatchPhase::Bubble && delta != 0.0 && area.contains(event.position) {
            let factor = (-delta / 120.0).clamp(-1.0, 1.0).exp2();
            let _ = wheel.update(cx, |view, cx| {
                view.zoom_wave(deck, factor, cx);
                cx.stop_propagation();
            });
        }
    });
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            let _ = entity.update(cx, |view, cx| {
                if view.waveform_grabbed(deck) {
                    view.drag_wave(area.position(event.position), cx);
                    if view.finish_wave() {
                        cx.notify();
                    }
                }
            });
        }
    });
}

impl PreviewDeck {
    fn wave_audio(&mut self, deck: WaveDeck) -> Option<(WaveDeckAudio<'_>, &mut AudioOutput)> {
        let state = match deck {
            WaveDeck::Preview if !self.performance.active => {
                let LoadedTrack { audio, .. } = self.loaded.as_ref()?;
                WaveDeckAudio {
                    audio,
                    transport: &mut self.transport,
                    error: &mut self.error,
                }
            }
            WaveDeck::Performance(side) if self.performance.active => {
                self.performance.wave_audio(side)?
            }
            _ => return None,
        };
        Some((state, &mut self.output))
    }

    pub(super) fn waveform_grabbed(&self, deck: WaveDeck) -> bool {
        self.wave_pointer
            .is_some_and(|pointer| pointer.deck == deck)
    }

    fn zoom_wave(&mut self, deck: WaveDeck, factor: f64, cx: &mut Context<Self>) {
        if self.waveform_grabbed(deck) {
            return;
        }
        match deck {
            WaveDeck::Preview if !self.performance.active => {
                let Some(loaded) = &self.loaded else { return };
                let audio = &loaded.audio;
                let playhead = self.transport.frame() as f64 / audio.frames as f64;
                let duration = audio.duration_at(audio.frames).as_secs_f64();
                let min_span = (0.5 / duration).min(1.0);
                self.preview_wave = self
                    .preview_wave
                    .follow(playhead)
                    .zoom(factor, playhead, min_span);
            }
            WaveDeck::Performance(side) if self.performance.active => {
                self.performance.zoom_wave(side, factor);
                if let Some(peer) = self.performance.dual_linked_peer(side) {
                    self.performance.zoom_wave(peer, factor);
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn press_wave(
        &mut self,
        deck: WaveDeck,
        area: WaveArea,
        range: WaveRange,
        x: Pixels,
        motion: WaveMotion,
        cx: &mut Context<Self>,
    ) {
        self.finish_wave();
        #[cfg(target_os = "macos")]
        if let WaveDeck::Performance(side) = deck {
            self.release_midi_jog(side);
        }
        let peer = match deck {
            WaveDeck::Performance(side) => self.performance.dual_linked_peer(side),
            WaveDeck::Preview => None,
        };
        if let Some((state, output)) = self.wave_audio(deck) {
            let source = WaveAnchor::new(state.audio, state.transport);
            let frame = source.frame;
            let acquired = state.transport.is_playing();
            if acquired
                && let Err(error) = state
                    .transport
                    .begin_wave(state.audio, output, motion, frame)
            {
                *state.error = Some(format!("Waveform audition failed: {error}"));
                cx.notify();
                return;
            }
            let linked = peer.and_then(|side| {
                #[cfg(target_os = "macos")]
                self.release_midi_jog(side);
                let peer_deck = WaveDeck::Performance(side);
                let (state, output) = self.wave_audio(peer_deck)?;
                let peer = WaveAnchor::new(state.audio, state.transport);
                let acquired = state.transport.is_playing();
                if acquired
                    && let Err(error) =
                        state
                            .transport
                            .begin_wave(state.audio, output, motion, peer.frame)
                {
                    *state.error = Some(format!("Waveform audition failed: {error}"));
                    return None;
                }
                Some(LinkedWave {
                    source,
                    peer_deck,
                    peer,
                    acquired,
                })
            });
            self.wave_pointer = Some(WavePointer {
                deck,
                area,
                range,
                pressed_at: x,
                last_position: x,
                frame: frame as f64,
                anchor: frame,
                frames: source.frames,
                motion,
                dragging: false,
                acquired,
                linked,
            });
            if let WaveDeck::Performance(side) = deck {
                self.performance.select_deck(side);
                self.performance.release_bend();
            }
            cx.notify();
        }
    }

    fn drag_wave(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(mut pointer) = self.wave_pointer else {
            return;
        };
        let Some(mut frame) = pointer.target(x) else {
            return;
        };
        let peer_frame = pointer.linked.map(|linked| {
            let (target, peer_target) = linked_wave_frames(linked.source, linked.peer, frame);
            if target != frame {
                pointer.frame = target as f64;
                frame = target;
            }
            peer_target
        });
        let Some((state, output)) = self.wave_audio(pointer.deck) else {
            self.finish_wave();
            return;
        };
        if pointer.acquired {
            state.transport.move_wave(pointer.motion, frame);
        } else {
            if let Err(error) =
                state
                    .transport
                    .begin_wave(state.audio, output, pointer.motion, frame)
            {
                *state.error = Some(format!("Waveform audition failed: {error}"));
                self.finish_wave();
                cx.notify();
                return;
            }
            *state.error = None;
            pointer.acquired = true;
            cx.notify();
        }

        if let (Some(linked), Some(frame)) = (&mut pointer.linked, peer_frame)
            && let Some((state, output)) = self.wave_audio(linked.peer_deck)
        {
            if linked.acquired {
                state.transport.move_wave(pointer.motion, frame);
            } else {
                match state
                    .transport
                    .begin_wave(state.audio, output, pointer.motion, frame)
                {
                    Ok(()) => {
                        linked.acquired = true;
                        *state.error = None;
                    }
                    Err(error) => {
                        *state.error = Some(format!("Waveform audition failed: {error}"));
                    }
                }
                cx.notify();
            }
        }

        if pointer.deck == WaveDeck::Preview {
            self.preview_wave = pointer.range.dragged(pointer.anchor, frame, pointer.frames);
        }
        self.wave_pointer = Some(pointer);
    }

    pub(super) fn finish_wave(&mut self) -> bool {
        let Some(pointer) = self.wave_pointer.take() else {
            return false;
        };
        if pointer.acquired
            && let Some((state, _)) = self.wave_audio(pointer.deck)
        {
            state.transport.finish_wave();
        }
        if let Some(linked) = pointer.linked.filter(|linked| linked.acquired)
            && let Some((state, _)) = self.wave_audio(linked.peer_deck)
        {
            state.transport.finish_wave();
        }
        true
    }

    pub(super) fn clear_wave(&mut self, deck: WaveDeck) {
        #[cfg(target_os = "macos")]
        if let WaveDeck::Performance(side) = deck {
            self.midi.jogging[side as usize] = false;
        }
        if self
            .wave_pointer
            .is_some_and(|pointer| pointer.includes(deck))
        {
            self.finish_wave();
        }
    }

    pub(super) fn finish_wave_for(&mut self, deck: WaveDeck) {
        #[cfg(target_os = "macos")]
        if let WaveDeck::Performance(side) = deck {
            self.release_midi_jog(side);
        }
        if matches!(deck, WaveDeck::Performance(_)) {
            self.performance.cancel_rehearsal();
        }
        if self
            .wave_pointer
            .is_some_and(|pointer| pointer.includes(deck))
        {
            self.finish_wave();
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, size};

    use super::*;

    #[test]
    fn linked_wave_positions_stay_relative_across_sample_rates_and_edges() {
        let primary = WaveAnchor {
            frame: 44_100,
            rate: 44_100,
            frames: 441_000,
        };
        let partner = WaveAnchor {
            frame: 96_000,
            rate: 48_000,
            frames: 144_000,
        };
        assert_eq!(
            linked_wave_frames(primary, partner, 66_150),
            (66_150, 120_000)
        );
        assert_eq!(
            linked_wave_frames(primary, partner, 220_500),
            (88_200, 144_000)
        );
        assert_eq!(linked_wave_frames(primary, partner, 0), (0, 48_000));
    }

    #[test]
    fn both_wave_modes_follow_pointer_motion_without_a_jump_at_press() {
        for motion in [WaveMotion::Scrub, WaveMotion::Scratch] {
            let mut pointer = WavePointer {
                deck: WaveDeck::Performance(Side::A),
                area: Bounds::new(point(px(40.0), px(0.0)), size(px(800.0), px(48.0))).into(),
                range: WaveRange {
                    start: 0.4,
                    span: 0.2,
                },
                last_position: px(240.0),
                frame: 5_030.0,
                anchor: 5_030,
                pressed_at: px(240.0),
                frames: 10_000,
                motion,
                dragging: false,
                acquired: false,
                linked: None,
            };
            assert_eq!(pointer.target(px(240.0)), None);
            assert_eq!(pointer.target(px(242.0)), None);
            assert_eq!(pointer.target(px(440.0)), Some(4_530));
            assert_eq!(pointer.target(px(40.0)), Some(5_530));
            assert_eq!(pointer.target(px(-10_000.0)), Some(10_000));
            assert_eq!(pointer.target(px(-9_980.0)), Some(9_950));
            assert_eq!(pointer.target(px(10_000.0)), Some(0));
            assert_eq!(pointer.target(px(9_980.0)), Some(50));
        }
    }
}
