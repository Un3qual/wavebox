# Native preparation and performance workflows

## My Settings

Choose **USB → Package → Add My Settings…** and select a source
profile. **Edit** opens Auto Cue, Quantize, Master Tempo, Jog Mode,
and Tempo Range. The package uses the edited snapshot. The source
profile stays available with its saved settings.

Byte-level comparisons with Rekordbox 6 and 7 settings fixtures
confirmed the changed field, valid checksum, and unchanged companion
files. The player model and firmware determine which fields it applies.

## MIDI profiles

In **Performance → MIDI**, export the current mapping to a profile.
Import a profile and assign each source to the connected input it
should use. Applying merges the learned controls into the current
catalog's mapping. **More mappings** includes memory cues, loop
transport, beat sync and master, pad mode switches, and pad controls.

## Sampler

Each sampler pad can play in **One-shot**, **Gate**, or **Loop** mode.
Hold a Gate pad to play it and release to stop. Click a Loop pad again
to stop it. Capture a local track's active loop from the selected
deck into an assigned pad. The sampler accepts up to ten seconds per
clip. The one-bar sequencer triggers pads as one-shots.

## Linked deck starts

Open **Rehearsal** in Performance. Pick the **Out** and **In** decks
and capture their mix positions while paused. **Audition** starts the
outgoing deck before its exit and launches the incoming deck at its
entry. While playing toward the exit in forward mode with Beat Sync
released, **Arm live entry** schedules the incoming deck without
moving the outgoing playhead or crossfader. Save or recall the points
for those two catalog tracks in that direction. Wavebox checks the playhead
from the Performance update loop, so the entry can arrive after the exit beat.

## Audio output

Open **Audio settings** and select the system default or a specific
output. Pick the host default buffer or a fixed size in frames. Apply
while playback and recording are idle. Wavebox remembers the choice
for the current catalog. If the saved device is unavailable, playback
uses the system default and the settings panel shows the fallback.
A native macOS smoke test opened a BlackHole 16ch stream with the device
default buffer and played two decks through it.

## Beat FX

Cycle the mixer’s effect selector to **Trans** for rhythmic gating or
**Flanger** for a swept short delay. Choose the effect length in beats,
enable the desired decks, and adjust the shared wet/dry slider. Both
effects follow the loaded track’s beatgrid and playback speed. For a
track with BPM alone, beat phase starts at the beginning of the file.

## Slicer

Select **Slicer** on a playing deck with a beatgrid and no active loop.
Hold one of the eight pads to repeat the corresponding beat of the current
eight-beat phrase. Releasing the pad resumes the underlying playhead. Pads
can be operated with the pointer or the deck’s number-key shortcuts.

## Recording browser

Open **Recordings** in the recording strip to browse completed sets for
the current catalog. Wavebox remembers folders used for new recordings.
Use **Add Folder** for earlier recordings, **Refresh** to rescan, or
**Open Setlist** and **Show Files** on an individual export.
