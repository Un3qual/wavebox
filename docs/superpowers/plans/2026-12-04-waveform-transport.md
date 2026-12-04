# Waveform transport implementation

- Test peak queries against a direct scan, including partial ranges and the last peak. Build the hierarchy during decode and share a width-bounded painter across the overview and Performance lanes.
- Exercise scrub and scratch through the audio source and offline stereo mixer. Verify reverse audio, silence on hold, track edges, loop behavior, exact release, and independent decks. Make a desktop gesture reuse one audio source.
- Freeze the pointer mapping at press. Add drag scrubbing in Preparation and Performance, a per-deck Vinyl control in Performance, and release handling across playback and workspace transitions.
- Verify the locked headless and desktop test suites, Clippy, formatting, and both waveform surfaces using the stable Wavebox test app and generated audio.
