# Local DJ workflows implementation plan

The [workflow spec](../specs/2026-12-04-wavebox-local-dj-workflows.md)
covers four independently usable changes.

- [x] Extract and test the AutoLight constant-grid fitter, then add a PCM
  frontend and a Preparation action. Confirm a detected grid survives reopening
  and that an imported or concurrent edit remains authoritative.
- [x] Add native playlist creation, local audio intake and transactional ordering
  to the catalog, with corresponding library controls. Test folder import,
  reopen, and reordering of repeated entries.
- [x] Connect the catalog snapshot to the existing USB writers and wire the
  desktop export picker. Read both databases and analysis files independently
  and confirm publication refuses invalid input. Keep RX3 playback as a
  separate hardware check.
- [x] Add the beat echo to the channel processing path. Verify disabled samples,
  delay time and wet/dry behavior, then exercise the controls in the mixer.
- [x] Run locked workspace tests with and without the desktop feature and strict
  desktop Clippy. Check Preparation and Performance in the stable macOS preview.

## Verification

- Locked workspace tests passed with the desktop feature (111 tests) and
  without it (46 tests). Strict Clippy and formatting passed.
- The stable macOS preview created a playlist, imported two WAVs from a folder
  and its subfolder, reordered them, and detected steady tempos of 123 and 124
  BPM. The order and grids survived relaunch. Both decks played and Echo's deck
  selection, beat length and mix worked at the minimum window size.
- The same catalog produced both visible and hidden library layouts from the
  desktop. Independent Device Library and OneLibrary readers agreed on the
  playlist order and tempo. The ANLZ reader found waveforms and cue sections.
  A separate six-codec HFS+ smoke test covered WAV, AIFF, FLAC, MP3, AAC and
  ALAC. Physical playback of a catalog export on the RX3 remains open.
- The extracted fitter passed all 14 of AutoLight's original fitter tests in a
  temporary crate, including its two stored model outputs. Wavebox's PCM detector
  was exercised on synthetic steady pulse tracks. It estimates constant tempo
  and beat phase. Review bar alignment and variable-tempo tracks in Preparation.

## First RX3 check

1. In Preparation, open a small playlist of tracks the RX3 already plays.
   Include a track with a hot cue, a memory cue, and a saved loop.
2. Choose **Export playlist to USB** and select the spare drive's filesystem.
   Save the package to a local folder, then choose **Show export folder**.
3. Copy `Contents` and `PIONEER` to the root of an empty spare drive. For HFS+,
   copy `Contents` and `.PIONEER`. Press Command–Shift–Period in Finder to show
   the hidden folder before copying it.
4. On the RX3, check playlist name and order, track metadata, loaded playback,
   waveform and grid alignment, the saved cues, and the saved loop boundaries.
