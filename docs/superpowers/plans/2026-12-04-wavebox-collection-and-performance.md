# Collection, USB sync, and Performance implementation plan

[Workflow scope](../specs/2026-12-04-wavebox-collection-and-performance.md)

- [x] Implement and exercise collection migration with ordered nested playlists,
  a missing-media view, and safe folder relink. Verify refresh and preparation.
- [x] Measure both detectors against the same local excerpts. Wire background
  batch analysis and verify model identity, cancellation and edit protection.
- [x] Use the managed USB journal for preview and incremental apply. Verify both
  formats, stale preview and retry behavior, and interruption recovery.
- [x] Exercise manual loops, memory cue navigation and playing-deck protection
  using transport tests and the stable GPUI preview.
- [x] Run locked workspace tests, strict Clippy, and formatting. Record hardware
  checks separately from desktop and software verification.

## Analysis comparison

The same first 65 seconds of 12 local tracks went to both detectors. Three
tracks came from each reference tempo band of 65–105, 106–120, 121–131, and
132–195 BPM. References came from the existing single-anchor 4/4 grids in the
Rekordbox XML. They represent that catalog's preparation, with no independent
manual annotation. The optimized timing starts after input preparation. AutoLight
ran its existing embedded model including model load; Wavebox reuses its
validated model instance in a batch.

| Detector | Saved grid candidates | Within 2% of reference BPM | Median per excerpt |
| --- | ---: | ---: | ---: |
| Wavebox pulse detector | 8 / 12 | 5 / 12 | 0.035 s |
| AutoLight Beat This full model | 10 / 12 | 9 / 12 | 2.17 s |

Among the nine model results within 2% BPM, eight bar references agreed with
the catalog to within 70 ms. This is a small local comparison, and both modes
fit a single tempo. Wavebox's **BPM + downbeats…** accepts the same pinned pair
from AutoLight's `crates/autolight-models/assets/beat-this` directory.
[Model setup](../../../crates/beat-grid/README.md#model-based-downbeats)

## Verification

- Locked workspace tests passed with desktop (122 tests) and headless (53 tests).
  Strict workspace Clippy and formatting passed.
- A scratch import of the supplied XML loaded 7,045 tracks and 213 playlists.
  Reimport retained every playlist ID. The report found 30 unavailable entries.
  A separate native fixture verified nested navigation and relinked a moved file.
- The same native fixture verified fast BPM, model-based downbeats and persistence
  across restart. Automated checks verified a stale audio path or manually saved
  grid prevents an analysis write.
- Manual In/Out, Reloop, memory-cue navigation, and refusal to load over a playing
  deck were exercised at the minimum desktop window size. Transport tests cover
  both decks and protection after asynchronous decoding.
- Desktop sync previewed and published both formats to a scratch directory. A
  second preview reported both files unchanged and zero bytes to copy. Mounted
  disposable FAT32 and journaled HFS+ tests covered add, replace, remove, and reuse.
  Independent readers verified matching library order and ANLZ data, and an
  unrelated file and unchanged audio identity survived both updates. Interruption
  tests cover recovery at each audio move. Playback on an actual RX3 is pending.

## First managed USB sync

Open a playlist in Preparation and choose the export button, then **Sync** and
the USB filesystem. Choose the root of an empty spare drive. Review additions,
replacements, removals, and bytes before selecting **Sync both libraries**.
Later syncs use the same destination ownership record. The current scope is
one playlist per volume. Wavebox refuses to replace an existing unowned library
or one whose managed files changed outside Wavebox. For interruptions, use
**Recover USB…** in the same panel and run a fresh preview.
