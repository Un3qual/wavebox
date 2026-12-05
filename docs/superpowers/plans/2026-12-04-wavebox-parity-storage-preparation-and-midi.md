# USB readback, collection rules, preparation controls, and MIDI Learn

## USB and SD

Choose **Import USB playlist…**, then a playlist or **Import folder** row
under the desired device format. Folder review shows each playlist in
its original path and all audio to copy. Import retains repeated entries
and writes the group to the catalog together. One local copy serves all
playlists that reference the same audio and preparation.

Choose **Inspect USB…** for play histories and supported cue and loop edits.
The panel shows the active format and offers a format switch when both
exist. OneLibrary uses a temporary read-only copy of the database,
lists history entries in player order, and combines supported database
cues with the analysis files. Import matches an exact local audio copy.
OneLibrary histories are saved under **OneLibrary History**.

Fixture tests cover nested playlists and shared audio in both formats,
ordered OneLibrary history, a database hot-loop edit, and unchanged
source bytes. OneLibrary edits can be reviewed and imported into the
catalog. Acceptance of changed OneLibrary databases during managed
resync still needs its own implementation and hardware checks.

## Collection

Use **Find playlists** in the sidebar to search names and folder paths.
In **Filters**, choose **New smart playlist…**, or convert current
filters via **Save as smart playlist…**. Add conditions and choose whether
all or any must match. Open an existing smart playlist and use **Edit
rules** to change its conditions. Existing saved filters retain their
behavior. Date Added is the first UTC day stored by Wavebox for a track.
Earlier catalog records keep an unknown date. Relative date rules
recalculate when the playlist is evaluated, including before USB export.

Focused tests cover conversion of existing rules, All and Any matching,
legacy and relative date behavior, and current results in both USB
library formats.

## Preparation

Use **Analysis Lock** in the Beatgrid panel to protect the current grid
and key from automatic analysis and accidental grid edits. Use
**Save details** or press Return in the cue label field to save the
selected hot or memory cue’s label and palette color.

Catalog tests cover lock persistence, skipped analysis, and the
supported cue palette, labels, and saved loops in both USB formats.

In **Preferences**, enable **BPM**, **Key**, or both under **Analyze
after import**. Analysis fills missing values for the imported local
tracks and skips tracks protected by **Analysis Lock**.

In **Dual Player**, turn on **Link movement** to move both waveforms
by the same amount of track time and jump by the same beat count
on each deck’s grid. **Play both** and **Pause both** are available
with either link setting.

In **Preparation → Phrases**, review 32-beat guides based on the current
beatgrid. **Find audio changes** suggests bar boundaries where the
loaded waveform shows a sustained rise or drop in level. **Import
labels…** accepts UTF-8 text with three tab-separated columns per row. Enter the start and end in seconds and begin the label
with `Phrase:` or `Vocal:`. For a point, use the same time in both
columns.

```tsv
0.500	0.500	Phrase: Intro
13.250	29.000	Vocal: First verse
```

Wavebox stores these labels with the catalog track. Choose **Preview**
to listen from a suggested position, then **Save memory cue** to save
that individual cue.

## Controllers

In macOS Performance, open **MIDI**. Select a target and move the
controller or press its assigned button. Learn Deck A or B Play/Pause,
assigned hot cues and loops, gain, tempo, or the crossfader. The mapping
lives beside the catalog. **Mute input** suspends controller actions.

Automated checks cover Learn, persistence, repeated button events,
disconnect, and conversion from a CoreMIDI event list. Real controller
enumeration and physical delivery need a controller run.
