# Smart playlists, metadata, effects, and USB adoption

## Smart playlists

- Save a text search, BPM range, and compatible Camelot key as live playlist
  rules. Let users edit the rules after creating the playlist.
- Resolve each playlist against the current catalog when browsing and at USB
  export. Export the matches as ordinary ordered playlists for the players.
- Verify that changing a track or its preparation can change membership and
  that both USB databases contain the resolved tracks.

Use **All Tracks** → **Filters** → **Save as smart playlist…**. Select the
smart playlist and use **Filters** → **Edit rules** to revise its membership.

## Track metadata

- In Preparation, edit the title, artist, album, genre, comments, or rating
  of one or more selected tracks. Choose which fields to apply. An enabled
  empty field clears that field, and a rating of zero clears the stars.
- Store edits in the catalog. A Rekordbox XML refresh updates source values
  and keeps Wavebox overrides. Original audio file tags stay as they are.
- Read the resulting fields back from Device Library and OneLibrary. Verify
  that a failed bulk edit leaves the selection unchanged.

Select tracks in Preparation and open **Edit track metadata** in the library
toolbar. Check only the fields to change and choose **Save Metadata**.

## Performance effects

- Select Echo or Reverb and assign the effect to either deck. Use the existing
  wet/dry control and choose an Echo beat length.
- Use Echo Out on either deck to fade its dry signal and leave a beat-timed
  echo tail. Toggle it again, fire a hot cue, or pause to return to normal
  playback.
- Check the rendered audio for channel separation, tail timing, and dry
  recovery. Check the mixer controls in the macOS preview.

## USB adoption

- Select Wavebox playlists and a Rekordbox-prepared USB. Compare the existing
  library inventories with what Wavebox will publish.
- Choose a backup location away from the USB. Verify the copy and recheck
  the exact USB snapshot before publishing. Keep existing audio and unrelated
  root files on the drive.
- Make the replacement explicit. The backup retains the old library,
  including its playlists, analysis, and history. The active libraries
  contain the selected Wavebox playlists after adoption.
- Verify legacy-only, OneLibrary-only, and dual-format fixtures, backup
  integrity, stale previews, interrupted publication, and subsequent managed sync.

In Preparation, open **Export or sync playlists**, select the replacement
playlists, and choose **Adopt Rekordbox USB…**. Review the inventory, choose a
backup location, then choose **Replace libraries and adopt** once Wavebox
verifies the backup. Use a spare drive for the first physical-player check.
The original databases must use a single PIONEER or .PIONEER directory and
refer to audio in Contents.

## Verification

- The macOS preview saved a bulk artist and rating edit, saved and edited a
  smart playlist, and published its two matches after a separate verified
  adoption backup. Independent readback confirmed the new playlist on the
  disposable drive and a byte-identical copy of the original library and audio.
- The macOS preview assigned Reverb to a playing deck and toggled Echo Out
  during a beat loop. The loop kept advancing and the master signal returned
  after toggling off. PCM tests cover the tail and dry recovery.
- The catalog test verifies metadata overrides after XML reimport, exported
  fields in both formats, and a retry requirement when metadata changes after
  a sync preview.
- Mounted FAT32 and journaled HFS+ images passed adoption and interrupted
  publication recovery with a backup on the host volume. Fixtures covered all
  three library combinations, accented filenames, and macOS AppleDouble
  metadata stored beside the device library.
- Physical player verification of adopted drives is pending.
