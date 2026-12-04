# Cue and beatgrid preparation

Give the GPUI deck a preparation panel for the loaded catalog track. A DJ can find a position on the waveform, store or update a cue, and correct a beatgrid anchor. The loaded track is the edit target even when the browser highlights a different track.

- Show hot and memory cue positions, saved loop ranges, and grid anchors on the waveform. The preparation controls show hot slots A–H, let the user jump to an assigned cue, and let the user set, move, or remove a cue. Support adding, selecting, moving, and removing memory cues. Keep saved loops visible with their endpoints intact.
- Let the user navigate anchors, add a downbeat at the playhead, move the selected anchor to the playhead, and set its BPM. Retain the other anchors and the selected anchor's meter. Keep new and moved anchors in time order.
- Commit a cue or grid edit to the local catalog before changing the controls. Store edits for each of the two data sets separately, keyed by Wavebox track ID. Reimport keeps the source preparation separately and refreshes the data sets that have no Wavebox edits. An editor with an outdated snapshot reloads the current values and reports a conflict.
- Open existing version 1 catalogs. Create the edit table when needed inside the existing SQLite write transaction. Source audio and XML stay read-only.

The first pass edits cues and beatgrid anchors at the playhead. Loop creation and playback controls, beatgrid analysis, and USB export of preparation edits remain later increments. Verify the update by closing and reopening the catalog and checking that the cue and grid edits reload in the deck.
