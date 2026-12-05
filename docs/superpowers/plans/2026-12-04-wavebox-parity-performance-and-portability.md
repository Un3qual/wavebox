# Automix, My Settings, and collection portability

## USB and SD

In **USB → Package**, choose **Add My Settings…** and select a Rekordbox
settings folder or USB root. Wavebox validates the files and keeps their
captured bytes for the current session. The fresh package includes the
supported files in the selected PIONEER layout, alongside both device
libraries. **Clear** removes the selection. The managed update workflow
has separate ownership checks.

Fixture tests cover both package layouts and exact settings bytes.
A physical player run is still needed to verify that the player applies
the selected profile.

## Collection

Open **Metadata** and select one or more tracks. Choose a track color,
or type a My Tag name and choose **Assign** or **Remove**. Apply the
changes with **Save Metadata**. Filters and smart playlist rules accept
tag names and the supported color palette. XML import recognizes
Rekordbox track colors. The supported palette exports to both USB
formats and is restored when importing new device audio. My Tag is
stored in the Wavebox catalog.

Use **Catalog backup… → Back up with audio…** and choose a parent folder.
Wavebox verifies the catalog and audio files and creates a portable
backup directory. **Restore…** accepts either that directory or a
metadata-only SQLite backup. A full restore copies and verifies its
audio, then reconnects catalog tracks to those copies. Relink missing
music before making a full backup. The backup excludes separate MIDI
mappings and other files outside the catalog and its audio references.

## Performance

Build an ordered **Set queue**, leave both decks paused, and enter
Performance. **Start Automix** preloads one upcoming track and alternates
between A and B, using up to four seconds of crossfade. The queue
preserves repeats and skips unavailable tracks. **Stop Automix** pauses
the decks and restores the original fader position. Manual transport
and crossfader inputs return control to the DJ. When a decode takes longer
than the remaining playback, the next track starts once it is ready.

Automated audio checks exercise three-track playback, the crossfade
level, missing media, and cancelled preloads. The first pass follows
queue order. Repeat and shuffle, adjustable transitions, and mix-point
scheduling in Automix are separate work.

## Hardware and Windows

The macOS desktop discovered a temporary CoreMIDI source, learned
Deck A Play/Pause, and played and paused the fixture track on successive
test notes. Physical controller delivery and RX3 and OneLibrary device
workflows need their respective equipment.

The Windows smoke script covers the locked desktop workspace suite and
native release build. A Windows host run is pending.
[Windows verification](../../testing/windows.md)

## Verification

- The macOS Automix walkthrough played Finale, Intro, and Élan in queue
  order. The UI showed both decks playing during a crossfade.
- The macOS library applied Warmup and Blue to Intro. Combining the
  two filters returned Intro alone.
- The macOS app wrote an HFS+ package with both USB databases and
  copied all four fixture settings files byte for byte.
- The app backed up and restored the local catalog with audio.
  The restored catalog passed SQLite verification, referenced three
  verified local copies, and retained the saved tag and color.
- The locked workspaces passed 106 headless and 213 desktop tests on
  macOS. Formatting and strict desktop Clippy passed.
