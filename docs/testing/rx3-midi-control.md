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
4. Use Wavebox’s Master output for monitoring. From the Wavebox library, load
   tracks on decks A and B with hot cues and beatgrids. For the crossfader check,
   assign deck A to **A** and deck B to **B** in Wavebox’s mixer.

## Checks

| RX3 control | Expected Wavebox response |
| --- | --- |
| **PLAY/PAUSE**, both decks | A press toggles the matching deck once. Releasing the button leaves the state where it was. |
| **HOT CUE** mode, then a pad with a saved cue | The matching Wavebox deck jumps to that cue. Check at least one pad on each deck. |
| Outer edge of either jog wheel | From away from the track edges, turn clockwise, then counterclockwise. The corresponding Wavebox playhead moves in each direction. |
| **LOOP IN**, then **LOOP OUT** during playback | A loop starts between the two points. **RELOOP/EXIT** exits the loop in this profile. |
| **CUE/LOOP CALL** arrows on a prepared track | The corresponding deck steps through the saved memory points. |
| **MASTER** on one prepared deck, **SYNC** on the other | Wavebox shows one master and the other deck following it. |
| Channel faders and crossfader | The matching faders move in Wavebox. The crossfader moves left to A and right to B. |

The profile uses MIDI 1.0 messages on group 0. Wavebox remaps its source
reference to the connected input you select. Use Wavebox controls for track
loading and actions outside the table. [Pioneer DJ MIDI Message List, pages 2–4](https://www.pioneerdj.com/-/media/pioneerdj/software-info/system/xdj-rx3/xdj-rx3_midi_message_list_e1.pdf#page=2)

Software tests verified profile import, source remapping, and dispatch. The
physical check is pending. Record the firmware version, the input name shown in
Wavebox, and the first control whose response differs. Restore your usual mixer
mode after the test.
