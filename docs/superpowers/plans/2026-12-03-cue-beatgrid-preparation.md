# Cue and beatgrid preparation implementation plan

**Goal.** Edit cues and beatgrid anchors on a loaded track and recover the edits when reopening Wavebox.

**Architecture.** Read the existing preparation rows and layer saved Wavebox edits on top by track ID. Validate and store changed data in a SQLite transaction. Reuse the GPUI deck and playhead for auditioning and positioning.

**Spec.** [Cue and beatgrid preparation](../specs/2026-12-03-wavebox-cue-beatgrid-preparation-design.md)

- [x] Test reopening a version 1 catalog, saving cue and grid changes independently, stable track IDs, stale edit rejection, and source refresh after a Wavebox edit.
- [x] Add typed preparation reads and a transactional save API to the catalog. Keep import and export formats at their current entry points.
- [x] Bind markers and the preparation panel to the loaded track. Test slot collisions, exact playhead positions, sorted grid anchors, and preservation of imported loops and other anchors.
- [x] Run the desktop and headless checks. Use a generated catalog for a native smoke test of playhead edits and reopening. Record observed results in the roadmap.

## Verification

Load a catalog track and choose **Prepare** above the waveform. In **Cues**, choose a hot slot and set it at the playhead, or add a memory cue. In **Beatgrid**, place a downbeat and apply a BPM to the selected anchor. A filled hot slot jumps to its position, and the preparation controls follow the loaded track while browsing.

On macOS, the deck showed the imported cue and both saved loop ranges on the generated track. I set hot cue B and a downbeat at 4.000 seconds, changed that anchor to 126.75 BPM, and reloaded the track. It showed the saved cue and tempo. Opening the edited SQLite catalog independently confirmed those values, both original loop ranges, and both original grid anchors. SQLite integrity and foreign key checks passed.

Automated checks covered source refresh after an edit, independent cue and grid saves, stale writes, fractional BPM precision across reopen, and cue/loop slot collisions.
