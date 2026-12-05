# Local catalog recovery, playlist interchange, cue banks, and sampler

## USB and SD

Open **Import USB playlist…** on a device containing both formats.
Wavebox compares the ordered device audio references for matching
playlist paths. The browser flags reordered entries, playlists found
in a single format, duplicate paths, and media unavailable for comparison.
Open the desired version or subtree and import it into the catalog.
Choose the playlists to keep when previewing the existing backed-up
adoption workflow. This comparison uses the resolved audio paths on
the device. Copies at separate paths are reported as different.

## Collection

Use **Import M3U…** and choose an M3U or M3U8 file. Relative media paths
resolve beside the playlist. Open a saved playlist and use **Organize
playlist → Export M3U…**. Both directions preserve entry order and
repeated entries. Import lists skipped entries and their reasons.
Export validates all audio before publishing a new file.

Choose **Catalog backup… → Back up…** to copy the current SQLite
collection, including committed writes in its WAL. **Restore…** verifies
the selected backup and writes a new catalog file. The copy retains
existing media paths, and a destination file is published only after
verification. Open the result with `wavebox --catalog <path>`.
Audio and the separate MIDI mappings file are outside this backup.

## Preparation

Open **Cue banks** from the mode bar, name a bank, and select one of
the eight slots. **Set from deck** captures a playhead cue or active
loop from the current deck. **Audition** loads and recalls it. For a
different track, stop the destination deck before auditioning.
Cue banks are stored in the catalog. In the **Loops** tab, the selected
loop can also be given a label and color without changing its endpoints.

## Performance

Open **Sampler**, select a local catalog track, and assign it to one of
four pads. The pad plays or retriggers a one-shot up to ten seconds long.
The sample bank is saved in the catalog. The shared level and **Stop all**
control pad output. Samples are included in the stereo master and WAV
recording. The recording setlist continues to describe deck plays.

## Verification

- The macOS desktop imported and exported Élan, Intro, Élan through M3U8.
  The exported audio paths resolved to the same files in the same order.
  Playlist search displayed and opened the full matching playlist name.
- Catalog backup and restore completed in the macOS app. Both copies passed
  SQLite verification and contained the same four playlists. The automated
  test includes a committed change still in an active WAL.
- A macOS cue bank saved Intro in slot A, loaded another track, and auditioned
  Intro from the saved start. The sampler triggered Élan into the master
  with both decks empty. Automated checks cover the sampler recording path.
- The locked workspaces passed 102 headless tests and 206 desktop tests on
  macOS. Formatting and strict desktop Clippy passed.
