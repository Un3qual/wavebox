# Native preparation and performance workflows

## My Settings

Choose **USB → Package → Add My Settings…** and select a source
profile. **Edit** opens Auto Cue, Quantize, Master Tempo, Jog Mode,
and Tempo Range. The package uses the edited snapshot. The source
profile stays available with its saved settings.

Byte-level comparisons with Rekordbox 6 and 7 settings fixtures
confirmed the changed field, valid checksum, and unchanged companion
files. The macOS app also opened the profile editor and changed Quantize and
Jog Mode in the test package. The player model and firmware determine
which fields it applies.

## MIDI profiles

In **Performance → MIDI**, export the current mapping to a profile.
Import a profile and assign each source to the connected input it
should use. Applying merges the learned controls into the current
catalog's mapping. **More mappings** includes memory cues, loop
transport, beat sync and master, pad mode switches, and pad controls.
Momentary Slicer mappings release on the matching Note Off, zero-velocity
Note On, or CC value below 64. Losing the input cancels the held slice.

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

Select **Master + headphones** for a device with at least four output
channels. Use each deck’s **Cue** switch and the mixer’s **Cue–Master**
blend and **Phones** level. Master stays on 1/2 and is the only signal
captured by the stereo WAV recorder. If the selected device is missing,
reconnect it or turn off headphone routing before opening a fallback.

A 44.1 kHz BlackHole loopback measured isolated master and cue signals
on 1/2 and 3/4 respectively, including while the crossfader fully muted
the cued deck in the master. Moving the blend to Master sent it to both
pairs at the selected headphone level. Channels 5–16 stayed silent.

Choose **External mixer · 2 decks** for A on 1/2 and B on 3/4.
Choose **External mixer · 4 decks** to add C on 5/6 and D on 7/8.
Enable **4 Decks** and select **C / D** to access those controls.
Select a compatible output device and apply the change while playback is
paused. Reconnect that device or choose another compatible device if it
disconnects. Library Preview plays on 1/2.

Wavebox sends each deck before the channel fader and crossfader. The
deck EQ, filters, and effects still process its signal. Use the hardware
mixer for levels and headphone cueing. Automix and standalone sampler
playback require Wavebox’s internal mix. Sample Scratch plays through the
selected deck’s stereo pair.

To record the hardware mix, connect its stereo return to an audio input
and select that device and input pair under **Mixer return input** in
**Audio settings**. Apply the settings, then use **Record…** as usual.
Wavebox captures that pair to WAV. The setlist follows Wavebox deck
activity before the hardware mixer’s faders. The return input is active
only while recording.

## Beat FX

Cycle the mixer’s effect selector to **Trans** for rhythmic gating,
**Flanger** for a swept short delay, or **Phaser** for a swept phase
effect. Choose the effect length in beats, enable the desired decks, and
adjust the shared wet/dry slider. These effects follow the loaded track’s
beatgrid and playback speed. For a track with BPM alone, beat phase starts
at the beginning of the file.

Cycle a mixer channel’s color effect to **Noise** or **Dub Echo**. Turn
the Color control left for a darker tone or right for a brighter tone.
Center bypasses the effect.

## Slicer

Select **Slicer** on a playing deck with a beatgrid and no active loop.
Hold one of the eight pads to repeat the corresponding beat of the current
eight-beat phrase. Releasing the pad resumes the underlying playhead. Pads
can be operated with the pointer or the deck’s number-key shortcuts.

## Recording browser

Open **Recordings** in the recording strip to browse completed sets for
the current catalog. Wavebox remembers folders used for new recordings.
Use **Add Folder** for earlier recordings, **Refresh** to rescan, or
**Open Setlist** and **Show Files** on an individual export. The macOS
smoke test recorded a WAV through BlackHole, showed the saved set with one
play, and reopened its setlist from the browser.

## Network compatibility checks

A disposable PRO DJ LINK probe served the legacy database and WAV byte
ranges from a Wavebox transfer package on loopback. Stock player discovery
needs UDP port 111. The standard bind failed on the test Mac because port
111 was occupied, and an independent non-root bind was denied. Player
publication still needs a compatible device and an available discovery
port.

## Ableton Link

In macOS Performance, turn on **Ableton Link**, then select **Sync** on
each deck you want to follow the session. Load tracks with beatgrids.
The link control displays the session tempo and peer count. Select a deck
with Sync off and use **Use Deck A tempo** (or the matching deck letter)
to set the session tempo from that deck. Track starts and stops stay
under local control.

The macOS build uses CMake and the Xcode toolchain to build the Link
library. Phase following uses CoreAudio’s host timestamp and the selected
device’s reported output latency. In a solo Link session, BlackHole 16ch
measured the settled beat within 0.6 ms at both 128 and 1,024 frames.
Physical output and cross-device phase still need testing.
[Link developer guide](https://ableton.github.io/link/)
