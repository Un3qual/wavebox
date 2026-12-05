# XDJ-RX3 MIDI control check

Run the [managed USB round trip](rx3-managed-round-trip.md) first. This separate
check uses the RX3 as MIDI input and Wavebox for playback, mixing, and meters.
Use a test catalog since applying a profile replaces conflicting mappings in that
catalog.

## Setup

1. Connect the RX3 rear computer USB port to the Mac. On the RX3, set
   **UTILITY → MIXER MODE → MIDI CONTROL** to test the channel faders and
   crossfader through Wavebox.
2. On the RX3, select **SOURCE → SOFTWARE CONTROL**, then press **LOAD 1** and
   **LOAD 2** to put both decks in software control. Use decks 1 and 2 for this
   check. Launch Wavebox. [RX3 manual, pages 110–111](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=110) ·
   [Mixer Mode, page 116](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=116)
3. In Wavebox, open **Performance → MIDI → Import profile** and select
   [xdj-rx3.json](../../profiles/midi/xdj-rx3.json). Choose the connected RX3
   input beside the profile source and click **Apply profile**. Click **Enable
   input** if shown.
4. Use Wavebox’s Master output for monitoring. Select the RX3 under **Feedback**
   and choose **Off sends Note On 0**. Find tracks with hot cues and beatgrids in
   the Wavebox library. For the crossfader check, assign deck A to **A** and
   deck B to **B** in Wavebox’s mixer.

## Checks

| RX3 control | Expected Wavebox response |
| --- | --- |
| **Rotary selector**, then **LOAD 1** and **LOAD 2** | Turn both ways to move the Wavebox library selection. Load prepared tracks on A and B. A playing deck asks you to pause before loading. |
| **PLAY/PAUSE**, both decks | A press toggles the matching deck once. Releasing the button leaves the state where it was. |
| **CUE**, both decks | Set a cue while paused away from the point, play, then press CUE to return. Hold CUE while parked at the point to audition and release to return. Press Play during an audition and confirm playback continues after you release CUE. |
| **HOT CUE** mode, then a pad with a saved cue | The matching Wavebox deck jumps to that cue. Check at least one pad on each deck and compare the LEDs for assigned and empty pads. |
| Outer edge of either jog wheel | From away from the track edges, turn clockwise, then counterclockwise. The corresponding Wavebox playhead moves in each direction. |
| Platter touch and turn | Touch the top and turn in both directions during playback, then release to resume. Repeat while paused and confirm the deck parks where you release it. Mute or unplug the MIDI input during a hold and confirm the gesture ends. |
| Both tempo faders | With Sync off, move through the center and to both endpoints. Check fine changes, the centered rate, and movement only on the intended deck. |
| Play, CUE, Load, and Master LEDs | Check the lights as the corresponding Wavebox state changes. |
| **LOOP IN**, then **LOOP OUT** during playback | A loop starts between the two points. **RELOOP/EXIT** exits the loop in this profile. |
| **CUE/LOOP CALL** arrows on a prepared track | The corresponding deck steps through the saved memory points. |
| **MASTER** on one prepared deck, **SYNC** on the other | Wavebox shows one master and the other deck following it. |
| Channel faders and crossfader | The matching faders move in Wavebox. The crossfader moves left to A and right to B. |

The profile uses MIDI 1.0 messages on group 0. Wavebox remaps its source
reference to the connected input you select. The tempo fader uses a fresh
MSB followed by its LSB on the same input and channel. The profile uses a
single pad color number for assigned hot cues. [Pioneer DJ MIDI Message List, pages 2–4](https://www.pioneerdj.com/-/media/pioneerdj/software-info/system/xdj-rx3/xdj-rx3_midi_message_list_e1.pdf#page=2)

Software tests verified profile import, source remapping, and dispatch. The
physical check is pending. Record the firmware version, the input name shown in
Wavebox, and the first control whose response differs. Restore your usual mixer
mode after the test.

## Rear USB connection

In **Preparation → Devices**, run **Check RX3 USB connection** near the
bottom of the sidebar with the cable disconnected and connected. It reports
whether macOS enumerates an RX3.
Use the [hardware test session](rx3-batch.md) for the audio check. Wavebox's
network discovery listens for IP announcements. USB Link Export playback
currently uses rekordbox Export mode with the vendor's supported setup.
[XDJ-RX3 Link Export setup](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=32)
