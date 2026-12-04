# USB round trip, library browsing, and Performance reliability

## USB playlists and backup restore

Browse each library on a Rekordbox USB without writing to it. Preview one
playlist against the catalog by matching audio bytes. Keep playlist order and
repeated entries. Review unresolved tracks and conflicting cues and loops
before importing. Use a Wavebox backup verified against a saved inventory to
restore the original libraries and Contents to a spare drive. Stage the
restore and verify the copy before publishing. Test both library formats and
reject changed backups and conflicting destinations.

In Preparation, choose **Import USB playlist…** in the sidebar. Choose the
drive and a playlist, then review the ordered entries and preparation changes.
Wavebox matches existing catalog audio by file contents. Add a local copy to
the catalog for each unmatched entry and review again. Resolve ambiguous
matches before importing. Existing cue slots are kept by default.

Create a backup through **Adopt Rekordbox USB… → Choose backup folder…**.
Once the backup is verified, you can cancel adoption and keep the backup.
Choose **Restore USB backup…** in the sidebar, select that backup folder, and
choose a spare drive. Select the same backup and drive to resume after an
interruption. Restore requires the inventory saved by this version of
Wavebox. Earlier adoption backups still contain the original files for a
manual copy.

## Library metadata

Show sortable Genre and Rating columns. Search Comments from the main track
search and provide separate Genre, minimum stars, and Comments filters. Use
the same rules for browsing, saved smart playlists, and USB export. Verify
membership changes after a metadata edit and support existing saved rules.

Use the **Genre** and **Rating** column headers to sort. Open **Filters**
to combine genre, minimum stars, comments, BPM, and key, and save that
combination with **Save as smart playlist…**.

## Duplicate tracks

Find byte-identical local files, preview which catalog record to retain, and
preserve playlist occurrences and preparation in one transaction. Refuse a
merge if it would discard conflicting preparation. Track audio stays on disk.
Exercise a merge, a conflict, and a file changed after review.

Choose **Find duplicates…** in Preparation and select which record to keep.
The review shows the paths and existing preparation. Wavebox blocks conflicting
preparation and preserves original catalog identities for subsequent imports.

## Performance reliability

Exercise two playing decks, recording, looping, and waveform scratching
while local analysis runs. Capture timings and distinguish engine continuity
from device output. Reproduce the biggest observed regression before fixing
it and rerun the same workload to measure the result.

Key Lock now calculates the pitch-adjusted correlation offsets once for
each grain join and shares them across candidates. With Key Lock or pitch
processing on both decks, the 95th-percentile render time decreased from
227–229 µs to 196–200 µs per 256-frame block in the release profile.
Two matched 12-minute runs rendered identical PCM across 700 transport
actions, 88 scratches, and a deck replacement. Scratch targets reached the
transport within one render block in that engine test.
The matched runs hashed mixer samples directly after two accelerated
recording attempts filled the bounded writer queue. The real-time runs
below exercised the WAV writer and loopback together.

## Verification

- The desktop test saved a smart playlist combining genre, rating, and
  comments. Duplicate review reduced two byte-identical catalog records to
  one while keeping both audio files and both positions in the source
  playlist.
- The desktop test imported an ordered OneLibrary playlist with three
  entries and nine cues and loops. The disposable fixture also exercised
  Device Library, repeated entries, and conflicting slots.
- A backup created in the desktop app restored byte-identical libraries and
  audio to a spare destination. Mounted FAT32 and journaled HFS+ test images
  exercised interruption, changed backups, and existing destination libraries.
  Physical XDJ-RX3 playback remains pending.
- A ten-minute release baseline on CoreAudio BlackHole 2ch recorded the mix
  through 73 scratch sequences while the catalog saved 1,024 beatgrids. The
  virtual loopback observed 103,360 input callbacks with zero stream errors,
  zero timestamp gaps above 150 µs, and zero callback blocks below −60 dBFS.
  The WAV contained all tracked frames. The loopback measures the virtual
  audio path independently of GPUI input latency and physical output.
- A 45-second run of the optimized build on the same route replaced deck B
  during playback and saved 203 beatgrids. It recorded all tracked frames
  with zero stream errors, timestamp gaps above 150 µs, or quiet callbacks
  after startup.
