# Waveform transport implementation

- Test peak queries against a direct scan, including partial ranges and the last peak. Build the hierarchy during decode and share a width-bounded painter across the overview and Performance lanes.
- Exercise scrub and scratch through the audio source and offline stereo mixer. Verify reverse audio, silence on hold, track edges, loop behavior, exact release, and independent decks. Make a desktop gesture reuse one audio source.
- Freeze the pointer mapping at press. Add drag scrubbing in Preparation and Performance, a per-deck Vinyl control in Performance, and release handling across playback and workspace transitions.
- Verify the locked headless and desktop test suites, Clippy, formatting, and both waveform surfaces using the stable Wavebox test app and generated audio.

## Verification

- The locked headless suite passed 37 tests. The locked desktop suite passed 68, including signed stereo motion, a large scratch reposition, two-deck continuity, paused release, loop disengagement, track-end reversal, stationary release, and independent zoom. Formatting and strict desktop Clippy passed.
- An optimized microbenchmark used the equivalent peak data for a 12-minute track and 440 visible columns. Median peak calculation time per redraw went from 1.87 to 1.08 µs for the overview and 3.54 to 2.51 µs for the eight-second lane across three runs. The benchmark excluded GPUI painting, decoding, and hardware audio latency.
- To try the controls on macOS, launch with `scripts/run-desktop-test.sh` and load a track in Preparation. Press and release away from the playhead to check that it stays in place, then drag and release during play and pause. Scroll over the waveform to zoom in and out. In Performance, enable **Vinyl** on Deck A and drag both ways while Deck B plays. Hold still, drag back toward the track after reaching either edge, and release outside the waveform. The held deck should settle to silence, respond immediately to reversal, and resume its previous play or pause state on release.
