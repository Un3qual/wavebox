# Performance beat loops and beat jump

- Share tempo-segment rules between waveform rendering and beat actions.
  Test tempo changes, backward jumps, and sub-beat phase.
- Extend the existing transport to move the playhead and an active loop
  together. Let the audio source release a queued exit at the selected frame
  and check stereo continuity at Loop Out.
- Add per-deck controls and connect them to the current waveform, saved loop
  controls, and transport.
- Run the locked desktop and headless suites and strict Clippy. Verify the
  two-deck workflow with the stable Wavebox launcher and a generated catalog.

## Verification

- The locked desktop suite passed 85 tests and the locked headless suite passed
  38. Formatting and strict Clippy passed.
- Audio tests cover loop exit across fractional stereo frames, a callback
  occurring during a jump, and the mixed signal after one playing deck moves
  its loop and exits while the other keeps playing. A grid-to-transport test
  covers anchor rounding across a tempo change.
- The macOS preview used two generated 120 BPM tracks. Two 32-beat jumps
  moved paused Deck B to 0:32.000. During playback a four-beat loop held Deck B
  around 0:34. A 32-beat backward jump moved the still-active loop to around
  0:17. After exit, both clocks and channel meters showed playback, and
  Deck B passed the marked Out point. Sample timing was checked offline.
