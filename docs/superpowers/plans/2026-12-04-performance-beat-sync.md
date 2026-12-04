# Performance Beat Sync

- Exercise two playing decks with a generated 120/124 BPM click track pair.
  Check beat alignment and playback speed through master tempo changes,
  follower loops and jumps, and sync release.
- Read the master deck’s source phase and tempo inside the follower’s
  playback source. Reuse the beatgrid, existing playback crossfade, and
  mixer. Keep sync configuration out of the audio thread’s blocking path.
- Add Master and Sync controls and wire up paused and playing decks, manual
  fader handoff, and master stop or track replacement.
- Run the desktop and headless tests and strict Clippy. Verify the same
  workflow in the stable Wavebox bundle with a generated catalog.

## Verification

- The locked desktop suite passed 89 tests and the headless suite passed
  38. Formatting and strict Clippy passed.
- The offline mixer matched the leading edges of separate 120 and 124 BPM
  click tracks through a master tempo change, a four-beat loop, and a
  32-beat backward jump. The checked transients were within 1.25 ms after
  allowing 8 ms for each transport action. Further checks cover a paused
  start at a different sample rate, a master seek, and loop alignment
  across a tempo anchor.
- In the macOS preview, generated 48 kHz and 44.1 kHz tracks ran at a
  matched 124.88 BPM during the loop and phrase jump. After disabling
  Sync, Deck B held 124.88 BPM as Deck A reset to 120.00 BPM. The follower's
  tempo reset worked manually. A separate pass confirmed that a hot cue
  saved while Sync stayed active and that pausing the master released
  Sync at the matched tempo. Native verification used the controls and
  waveform display. The offline mixer checked the sound samples.
