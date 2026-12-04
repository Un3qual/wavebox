# Collection browsing, recording, key controls, and USB resync

## Collection browsing

- [x] Query each catalog track once, including tracks outside playlists.
- [x] Add All Tracks in Preparation and Performance with sortable columns
  and combined text, BPM, and harmonic filters.
- [x] Verify track loading and selection after changing sort and filters.

In the macOS preview, sorted the complete catalog, combined a text query with a
BPM minimum and a Camelot key, and loaded tracks into both decks.

## Set recording

- [x] Capture the stereo master after the deck mix. Buffer bounded audio blocks
  to a background WAV writer and report interrupted capture.
- [x] Timestamp each deck's first audible use of a loaded track against the
  sample clock. Save a reopenable setlist beside the WAV and create an ordered
  native playlist from the recorded catalog IDs.
- [x] Verify WAV signal, frame order and count, timestamps, duplicate plays,
  and playlist creation. Exercise Start, Stop, and Make Playlist in Performance.

The macOS preview saved a 20.421-second stereo recording at 96 kHz and two
timestamped plays. Read the WAV, JSON, and catalog back independently and
confirmed the sample count and track order. The WAV uses the output device's
sample rate and 32-bit floating-point samples. Quitting during a second
recording finalized both files before the app exited.
When the standard WAV size limit is reached, Wavebox finalizes the captured
audio and reports that recording ended early.

## Deck pitch

- [x] Transpose each deck in semitones with a fixed transport rate.
- [x] Show the shifted key and match the other deck's key or its relative
  major/minor. Check pitch, timing, and resting behavior.

Matched two loaded keys in the desktop preview. Audio tests measure transposed
frequencies and confirm transport timing with a reverse loop and Beat Sync.
The stretcher briefly blends toward direct audio around protected transients
and loop boundaries.

## Legacy Device Library resync

- [x] Reproduce the export, booth edit, import, and resync workflow on disposable
  media. Keep the ownership and interruption-recovery checks.
- [x] Document the physical RX3 verification and any limits on preserving player
  history on the device.

The round-trip fixture passed on a disposable journaled HFS+ image. It includes
two playlists, a saved loop, hot and memory
cues, two plays of the same track, and the same history ID reused after a rebuild.
It checks that a changed drive requires a new preview, unrelated changes are
rejected safely, and an interrupted sync can restore the reviewed edits.

## RX3 round trip

Use a spare stick and the same Wavebox catalog for both syncs.

1. In Preparation, create a folder with two playlists and include one track in
   both. Use **Export or sync playlists**, select the folder, choose **Sync**,
   and choose the filesystem and USB root. On the RX3, open both playlists and
   confirm the shared track plays with its prepared marks.
2. On the RX3, save a memory cue and a loop, and play a track twice. Confirm
   both plays appear in the RX3's History before ejecting the stick.
3. Back in Wavebox, use **Inspect USB…** and **Import matches**. Verify both
   plays under **USB History** and check the cue and loop in Preparation. If
   there is a hot-cue conflict you intend to keep from the RX3, choose
   **Replace slot conflicts** in the review.
4. Sync the same folder again. The preview reports when the libraries will be
   rebuilt and device history cleared. Choose **Resync both libraries** and
   verify on the RX3 that both playlists load and the imported marks work.
   The history you imported remains under **USB History** in Wavebox.

Physical RX3 verification of this round trip is pending.
