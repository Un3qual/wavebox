# DJ layout overhaul

- Place the existing Performance deck controls on either side of a
  central mixer. Move the gain, EQ, filter, meters, and crossfader into
  that mixer and keep the waveforms aligned above the decks.
- Compact the Preparation header, connect its editor to the player,
  and use the same denser library in both modes.
- Run the locked suites and strict Clippy. In the macOS preview, check
  both modes at the normal and minimum window sizes. Use the existing
  playback, mixer, and preparation controls in their new locations.

## Verification

- The locked headless suite passed 38 tests. The locked desktop suite
  passed 100 tests. Formatting, strict desktop Clippy, and the Git
  whitespace check passed.
- The macOS preview was checked at 1120 × 720 and 760 × 560 with a test
  catalog. In Performance, both decks loaded and played, the channel
  gain and crossfader moved, the meters responded, and the EQ readouts
  stayed legible at −24 dB. The filter, hot cue, and saved loop controls
  responded in their new locations.
- In Preparation, the compact player loaded and scrubbed a track. The
  attached editor saved a memory cue and loop, both of which persisted
  after relaunch. The playlist and track table remained visible with the
  editor open at minimum size.
