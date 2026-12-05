# USB audio import and desktop parity

## USB playlist audio migration

Extend the reviewed Device Library and OneLibrary imports. List the catalog
tracks that match by content and the USB audio files that will be copied.
Ask for a local folder only when the playlist needs new audio. Preserve the
original playlist order, repeated entries, catalog metadata, and reviewed
cues and loops. Preview and import leave the source device untouched.

Verify copied bytes against the review before publishing them. Use stable
filenames that cannot overwrite a different file, and apply the catalog
updates in a transaction. A retry reuses verified copies. Report missing and
ambiguous tracks before import.

Verify both library formats, importing into a new catalog, a mixed playlist
with repeated entries, a changed source, and a retry.

Choose **Import USB playlist…**, select a playlist, and review the copy
count, size, and preparation. **Copy audio and import…** prompts for a
destination outside the source USB. New names are based on the audio file
fingerprint so interrupted attempts can reuse copies. Wavebox applies the
reviewed cues, loops, and compatible fixed 4/4 grids.

## Set queue

In Preparation or Performance, open **Set queue** and choose **Add selected**
to collect the highlighted rows in their current order. Use the queue to
reorder, remove, or load tracks. **Save playlist…** keeps the reviewed order
and repeated tracks in a native playlist. The open queue lasts for the
current app session.

## Transition rehearsal

In Performance, load tracks on A and B. Position the decks at the outgoing
and incoming cues, using the existing cue or waveform controls. Open
**Rehearsal** and choose **Set A exit** and **Set B entry**. **Audition**
runs A with up to four seconds of preroll and starts B at the entry when A
reaches the exit. It follows the existing 16 ms transport poll plus normal
audio buffering. Save and recall the points for the ordered pair of loaded
catalog tracks.

## Auto Gain

Toggle **Auto Gain** in the Performance mixer. Wavebox estimates level from
decoded samples away from the audio callback, excludes silent sections, and
reserves sample-peak headroom. Changes ramp over 10 ms during playback.
Manual trim stays available and the toggle starts off each session.

## USB sync readiness

The existing managed sync preview lists the playlists and entry counts it
will publish, planned audio transfers, and available space on macOS.
Unavailable or unsupported tracks are collected into a single read-only
result. Both device libraries are verified during staging and the installed
files are checked again before the sync is recorded as complete.

## Verification

- The desktop preview imported three OneLibrary tracks into an empty
  catalog. All three pointed to local copies, with fixed beatgrids and
  nine original cues and loops. Automated fixtures cover Device Library
  too, including repeats, mixed local and copied audio, metadata, retries,
  and files changed after preview.
- The desktop preview queued the imported tracks, reordered and saved them
  as a playlist, then loaded both Performance decks from the queue.
- The desktop preview toggled Auto Gain and auditioned and recalled a saved
  transition. Focused engine checks cover gain and playback protection.
- An export fixture verifies that a missing file, unsupported extension,
  and corrupt audio file are reported together without writes to the USB.
