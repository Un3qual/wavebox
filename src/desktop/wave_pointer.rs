use gpui::{
    Bounds, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, WeakEntity, Window, px,
};

use super::{
    LoadedTrack, PreviewDeck, Side,
    audio::{AudioOutput, PreviewAudio, Transport, WaveMotion},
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
struct Geometry {
    bounds: Bounds<Pixels>,
    range: (f64, f64),
}

impl Geometry {
    fn track_frame(self, x: Pixels, frames: usize) -> f64 {
        let fraction = f64::from((x - self.bounds.left()) / self.bounds.size.width);
        (self.range.0 + fraction * (self.range.1 - self.range.0)) * frames as f64
    }
}

#[derive(Clone, Copy)]
pub(super) struct WavePointer {
    deck: WaveDeck,
    geometry: Geometry,
    pressed_at: Pixels,
    last_x: Pixels,
    scratch_frame: f64,
    frames: usize,
    motion: WaveMotion,
    dragging: bool,
    acquired: bool,
}

impl WavePointer {
    fn seek_frame(self, x: Pixels) -> usize {
        self.geometry
            .track_frame(x, self.frames)
            .round()
            .clamp(0.0, self.frames as f64) as usize
    }

    fn drag_frame(&mut self, x: Pixels) -> usize {
        if self.motion == WaveMotion::Scrub {
            return self.seek_frame(x);
        }
        let at = self.geometry.track_frame(x, self.frames);
        let last = self.geometry.track_frame(self.last_x, self.frames);
        self.last_x = x;
        self.scratch_frame = (self.scratch_frame - (at - last)).clamp(0.0, self.frames as f64);
        self.scratch_frame.round() as usize
    }
}

pub(super) fn bind_wave_pointer(
    window: &mut Window,
    entity: WeakEntity<PreviewDeck>,
    bounds: Bounds<Pixels>,
    deck: WaveDeck,
    range: (f64, f64),
    motion: WaveMotion,
) {
    let geometry = Geometry { bounds, range };
    let press = entity.clone();
    let movement = entity.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble
            && event.button == MouseButton::Left
            && bounds.contains(&event.position)
            && bounds.size.width > px(0.0)
        {
            let _ = press.update(cx, |view, cx| {
                view.press_wave(deck, geometry, event.position.x, motion, cx);
            });
        }
    });
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            let _ = movement.update(cx, |view, cx| {
                if view
                    .wave_pointer
                    .is_some_and(|pointer| pointer.deck == deck)
                {
                    if event.dragging() {
                        view.drag_wave(event.position.x, cx);
                    } else if view.finish_wave() {
                        cx.notify();
                    }
                }
            });
        }
    });
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            let _ = entity.update(cx, |view, cx| {
                if let Some(pointer) = view.wave_pointer.filter(|pointer| pointer.deck == deck) {
                    view.release_wave(pointer, event.position.x, cx);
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

    fn press_wave(
        &mut self,
        deck: WaveDeck,
        geometry: Geometry,
        x: Pixels,
        motion: WaveMotion,
        cx: &mut Context<Self>,
    ) {
        self.finish_wave();
        if let Some((state, output)) = self.wave_audio(deck) {
            let frame = state.transport.frame();
            let acquired = motion == WaveMotion::Scratch && state.transport.is_playing();
            if acquired
                && let Err(error) = state
                    .transport
                    .begin_wave(state.audio, output, motion, frame)
            {
                *state.error = Some(format!("Waveform audition failed: {error}"));
                cx.notify();
                return;
            }
            self.wave_pointer = Some(WavePointer {
                deck,
                geometry,
                pressed_at: x,
                last_x: x,
                scratch_frame: frame as f64,
                frames: state.audio.frames,
                motion,
                dragging: false,
                acquired,
            });
            if let WaveDeck::Performance(side) = deck {
                self.performance.target = side;
                self.performance.release_bend();
            }
            cx.notify();
        }
    }

    fn drag_wave(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(mut pointer) = self.wave_pointer else {
            return;
        };
        if !pointer.dragging && (x - pointer.pressed_at).abs() < px(3.0) {
            return;
        }
        let Some((state, output)) = self.wave_audio(pointer.deck) else {
            self.wave_pointer = None;
            return;
        };
        let frame = pointer.drag_frame(x);
        if pointer.acquired {
            state.transport.move_wave(pointer.motion, frame);
            self.wave_pointer = Some(WavePointer {
                dragging: true,
                ..pointer
            });
        } else {
            match state
                .transport
                .begin_wave(state.audio, output, pointer.motion, frame)
            {
                Ok(()) => {
                    *state.error = None;
                    self.wave_pointer = Some(WavePointer {
                        dragging: true,
                        acquired: true,
                        ..pointer
                    });
                }
                Err(error) => {
                    *state.error = Some(format!("Waveform audition failed: {error}"));
                    self.wave_pointer = None;
                }
            }
            cx.notify();
        }
    }

    fn release_wave(&mut self, pointer: WavePointer, x: Pixels, cx: &mut Context<Self>) {
        if pointer.dragging {
            self.drag_wave(x, cx);
            self.finish_wave();
        } else {
            self.wave_pointer = None;
            if let Some((state, output)) = self.wave_audio(pointer.deck) {
                let frame = pointer.seek_frame(pointer.pressed_at);
                *state.error = state
                    .transport
                    .seek_frame(frame, state.audio, output)
                    .err()
                    .map(|error| format!("Seek failed: {error}"));
            }
        }
        cx.notify();
    }

    pub(super) fn finish_wave(&mut self) -> bool {
        if let Some(pointer) = self.wave_pointer.take()
            && pointer.acquired
            && let Some((state, _)) = self.wave_audio(pointer.deck)
        {
            state.transport.finish_wave();
            return true;
        }
        false
    }

    pub(super) fn clear_wave(&mut self, deck: WaveDeck) {
        if self
            .wave_pointer
            .is_some_and(|pointer| pointer.deck == deck)
        {
            self.wave_pointer = None;
        }
    }

    pub(super) fn finish_wave_for(&mut self, deck: WaveDeck) {
        if self
            .wave_pointer
            .is_some_and(|pointer| pointer.deck == deck)
        {
            self.finish_wave();
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, size};

    use super::*;

    #[test]
    fn scrubbing_uses_the_pressed_view_and_scratch_tracks_relative_motion() {
        let mut pointer = WavePointer {
            deck: WaveDeck::Performance(Side::A),
            geometry: Geometry {
                bounds: Bounds::new(point(px(40.0), px(0.0)), size(px(800.0), px(48.0))),
                range: (0.4, 0.6),
            },
            last_x: px(240.0),
            scratch_frame: 5_030.0,
            pressed_at: px(240.0),
            frames: 10_000,
            motion: WaveMotion::Scratch,
            dragging: true,
            acquired: true,
        };
        assert_eq!(pointer.seek_frame(px(240.0)), 4_500);
        assert_eq!(pointer.seek_frame(px(440.0)), 5_000);
        assert_eq!(pointer.drag_frame(px(240.0)), 5_030);
        assert_eq!(pointer.drag_frame(px(440.0)), 4_530);
        assert_eq!(pointer.drag_frame(px(40.0)), 5_530);
        assert_eq!(pointer.drag_frame(px(-10_000.0)), 10_000);
        assert_eq!(pointer.drag_frame(px(-9_980.0)), 9_950);
        assert_eq!(pointer.drag_frame(px(10_000.0)), 0);
        assert_eq!(pointer.drag_frame(px(9_980.0)), 50);
    }
}
