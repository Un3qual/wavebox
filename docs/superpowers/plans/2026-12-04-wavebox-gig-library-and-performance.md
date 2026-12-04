# Gig library and Performance implementation plan

[Workflow scope](../specs/2026-12-04-wavebox-gig-library-and-performance.md)

- [x] Build native folders and playlist operations, then exercise grouped edits.
- [x] Use one catalog snapshot for tree sync and test shared paths and recovery.
- [x] Read histories and analysis cues, review matches, and import into the catalog.
- [x] Exercise Slip and Reverse across the transport and desktop controls.
- [x] Detect keys, persist results, and verify harmonic filtering on the decks.

## Verification

- Read both libraries back from disposable FAT32 and journaled HFS+ images.
  Checked folder hierarchy, empty and populated playlists, repeated entries,
  shared audio, an unchanged re-sync, and removal of unreferenced audio.
- In the macOS preview, created an empty folder and moved a playlist, copied a
  two-track selection, synced two playlists as one folder selection, imported
  two occurrences of the same play with three booth marks, and used a Camelot
  key to filter the playlist.
- Exercised both deck transports in the preview and checked that exiting a
  beat loop with Slip enabled restored the advancing playhead. Sample-level
  tests cover reverse playback and Slip during loops and scratches.

## RX3 verification

1. Prepare two playlists under one folder in Wavebox and include one track in
   both. Use **Export or sync playlists**, select the folder, then choose **Sync**
   and a test USB root. On the RX3, check that both playlists are under the
   folder and that the shared track plays from each with its existing marks.
2. Save a new memory cue and a loop on the test drive. Play one track twice and
   confirm both plays appear in the RX3's history. Eject the drive from the RX3,
   reconnect it to the Mac, and use **Inspect USB…** in Wavebox. Check that the
   history shows both plays in order and that the saved marks appear in the review.
3. Choose **Import matches**. Open the new playlist under **USB History** and
   check the order and imported marks. A conflicting hot cue keeps its catalog
   position unless **Replace slot conflicts** is selected in the review.

This workflow has software coverage. Physical RX3 and OneLibrary player checks
for this milestone are pending.
