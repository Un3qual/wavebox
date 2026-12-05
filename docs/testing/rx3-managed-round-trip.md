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

1. In Preparation, open **Devices**, select the mounted USB, and check its
   filesystem and capacity. Select the **RX3 Test** folder in the sync playlist
   list. If the USB does not appear, use **Refresh**, or choose **Other folder**
   and use the filesystem button to select its root manually.
2. If you have a Rekordbox My Settings profile, choose **Add My Settings…** and
   use **Edit** to set **Auto Cue** to a value you can verify on the RX3.
3. Choose **Preview sync** for the mounted USB. Review the destination and
   optional settings file count, then click **Sync both libraries**.
   Use **Eject** in Devices or eject from Finder.

## First pass on the RX3

1. If you included My Settings, pause playback, select the USB under **SOURCE**,
   and choose **SHORTCUT → MY SETTINGS → LOAD**. Check **Auto Cue** against
   the value from Wavebox.
   [XDJ-RX3 My Settings](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=121)
2. Open **Browse → Playlist → RX3 Test**. **Set A** should list **RX3 Intro**
   then **RX3 Finale**. **Set B** should list them in the opposite order.
3. Load **RX3 Intro**. Check artist **Wavebox**, album **RX3 Test**, 120 BPM,
   and both waveforms. Check hot cue A at **0:01.000**, the memory cue at
   **0:01.500**, and the four-beat saved loop from **0:02 to 0:04**. Use
   **CUE/LOOP CALL** to recall its memory cue and loop.
   [XDJ-RX3 cue and loop controls](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=63)
4. On **RX3 Intro**, set a new cue later in the track and press **MEMORY**.
   Save one new four-beat loop at a different position by holding **LOOP IN /
   4 BEAT** during playback, then pressing **MEMORY**. Note the approximate
   times of both. Use **RELOOP/EXIT** to leave the loop.
   [XDJ-RX3 loop controls](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=65)
5. Play **RX3 Finale** from the start for about **65 seconds** and check that it
   appears under **History**. The RX3 adds a track after roughly one minute of
   playback and may skip consecutive plays of the same track. Press and hold
   **USB STOP** before removing the stick.
   [XDJ-RX3 history](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=44)

## Import and resync on your Mac

1. Reconnect the stick and use the **same Wavebox test catalog**. Select the
   USB in **Devices**, choose **Inspect**, and review **Device
   Library**. Import the matches. Check **USB History** for **RX3 Finale**,
   then load **RX3 Intro** in Preparation to check both new marks.
2. Select **RX3 Test** in Devices again. Choose the same stick. Check the
   preview and choose **Resync both libraries**. The player history is archived
   in the catalog before this rebuild. If Wavebox refuses the update, leave the
   stick as it is and report the full error.
3. Before ejecting, copy the stick's `PIONEER` or hidden `.PIONEER` folder to
   your Mac as a baseline if you plan to collect the data below. Eject the stick,
   put it back in the RX3, open both playlists, and confirm the new memory cue and
   loop still load on **RX3 Intro**. Report the firmware, USB filesystem, and the
   first step that differed from the expected result.

## Optional rating and beatgrid evidence

1. After the managed round trip succeeds, open **RX3 Intro** track information,
   select its rating, and use the rotary selector to set four stars. In **Grid
   Adjust** on **RX3 Finale**, shift the grid half a beat. Note the direction
   and whether each edit is still visible after reloading the track.
   [XDJ-RX3 track rating](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=41) · [XDJ-RX3 beatgrid](https://downloads.support.alphatheta.com/manuals/XDJ_RX3_DRI1702C_manual.pdf#page=75)
2. Eject with **USB STOP** and reconnect the stick to the Mac. Copy its updated
   `PIONEER` or `.PIONEER` folder to a second location, then keep both copies
   and the notes from the player. End the managed test here with the evidence
   intact. The existing importer covers cues, loops, and history.

This run exercises the RX3's legacy Device Library. OneLibrary playback needs
an OneLibrary-compatible player. [AlphaTheta’s compatibility table](https://alphatheta.com/en/information/important-notice-for-customers-using-usb-devices-with-our-dj-equipment/)
