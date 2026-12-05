# XDJ-RX3 managed USB round trip

Use an empty spare stick and keep Rekordbox closed for the whole run. The
round trip takes about five minutes. The Wavebox test catalog creates its own
75-second WAVs so the RX3 has time to add a play to History.

## Set up on your Mac

From the Wavebox checkout, generate the test catalog and open it. Keep the
printed catalog path for when the stick comes back from the RX3.

```sh
catalog=$(cargo run --locked --quiet --bin wavebox-export-fixture -- --rx3-catalog "${TMPDIR:-/private/tmp}")
printf '%s\n' "$catalog"
scripts/run-desktop-test.sh --catalog "$catalog"
```

1. In Preparation, click the toolbar export icon (**Export or sync playlists**).
   Select the folder **RX3 Test**, choose **Sync**, and choose **HFS+** for a Mac
   OS Extended stick or **FAT / exFAT** for either of those formats.
2. Select the USB root using the sync chooser. Review the destination and click
   **Sync both libraries**. Eject the stick in Finder after Wavebox finishes.
   This writes the managed export directly to the stick.

## First pass on the RX3

1. Open **Browse → Playlist → RX3 Test**. **Set A** should list **RX3 Intro**
   then **RX3 Finale**. **Set B** should list them in the opposite order.
2. Load **RX3 Intro**. Check artist **Wavebox**, album **RX3 Test**, 120 BPM,
   and both waveforms. Check hot cue A at **0:01.000**, the memory cue at
   **0:01.500**, and the four-beat saved loop from **0:02 to 0:04**. Use
   **CUE/LOOP CALL** to recall its memory cue and loop.
   [XDJ-RX3 cue and loop controls](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=63)
3. On **RX3 Intro**, set a new cue later in the track and press **MEMORY**.
   Save one new four-beat loop at a different position by holding **LOOP IN /
   4 BEAT** during playback, then pressing **MEMORY**. Note the approximate
   times of both. Use **RELOOP/EXIT** to leave the loop.
   [XDJ-RX3 loop controls](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=65)
4. Play **RX3 Finale** from the start for about **65 seconds** and check that it
   appears under **History**. The RX3 adds a track after roughly one minute of
   playback and may skip consecutive plays of the same track. Press and hold
   **USB STOP** before removing the stick.
   [XDJ-RX3 history](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=44)

## Import and resync on your Mac

1. Reconnect the stick and use the **same Wavebox test catalog**. Choose
   **Inspect USB…**, select the USB root, and review **Device Library**. Import
   the matches. Check **USB History** for **RX3 Finale**, then load **RX3 Intro**
   in Preparation to check the two new marks alongside the original ones.
2. Select **RX3 Test** in the sync panel again. Choose the same stick. Check the
   preview and choose **Resync both libraries**. The player history is archived
   in the catalog before this rebuild. If Wavebox refuses the update, leave the
   stick as it is and report the full error.
3. Put the stick back in the RX3. Open both playlists and confirm the new
   memory cue and loop still load on **RX3 Intro**. Report the firmware, USB
   filesystem, and the first step that differed from the expected result.

This run exercises the RX3's legacy Device Library. OneLibrary playback needs
an OneLibrary-compatible player. [AlphaTheta’s compatibility table](https://alphatheta.com/en/information/important-notice-for-customers-using-usb-devices-with-our-dj-equipment/)
