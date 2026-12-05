# XDJ-RX3 hardware test session

Use an empty spare USB stick, a rear USB Type-B data cable, and one disposable
Wavebox test catalog. Record the RX3 firmware, macOS version, and USB filesystem
once for the session. Keep rekordbox closed during the Wavebox checks.

## Standalone USB playback and updates

Follow the [managed USB round trip](rx3-managed-round-trip.md). It generates the
catalog and its WAVs, then covers both playlists, waveforms, preparation marks,
player edits, History, reimport, and managed resync. The RX3 reads the legacy
Device Library from this export. The same stick also contains OneLibrary for a
compatible player.

If you have a rekordbox My Settings profile, include it and verify the edited
Auto Cue value after loading the profile on the RX3. Run the optional rating and
beatgrid evidence checks after completing the managed resync.

## USB cable, MIDI, and audio

Leave the same catalog open. Run the USB connection check with the cable
detached and attached, then follow the [RX3 MIDI and audio checks](rx3-midi-control.md).
Record the MIDI input and feedback output names. If macOS exposes an RX3 audio
device, try master output with a prepared track. If Wavebox offers the
four-channel Master and Cue route, also check headphone cue with the deck fader
down. Record which channels produce audio and restore your usual audio output
and RX3 mixer settings afterward.

Wavebox's rear USB connection check reports device enumeration. USB Link Export
playback still requires rekordbox and the supported connection setup.
[XDJ-RX3 Link Export setup](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=32)

## Report from the session

Send the firmware, macOS version, USB filesystem, and MIDI and audio device
names. For any mismatch, include the first step that differed, the response you
saw or heard, and any full Wavebox error. If a rating or grid edit persisted,
keep the baseline and updated USB library folders from that check.
