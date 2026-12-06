# Dual-format USB fixture verification

## Generate the fixture

Run the command for the target USB's filesystem. The output parent can be on another filesystem.

- FAT or exFAT: `cargo run --locked --bin wavebox-export-fixture -- /private/tmp` writes `Contents` and `PIONEER`.
- Mac OS Extended (HFS+): `cargo run --locked --bin wavebox-export-fixture -- --hfs-plus /private/tmp` writes `Contents` and the hidden `.PIONEER`.

Each run prints a separate `wavebox-export-*` directory after the write completes. A `.wavebox-staging-*` directory left by an interrupted process is incomplete.

The `Wavebox USB Test` playlist contains these tracks in order.

| Order | Title | Audio file |
| --- | --- | --- |
| 1 | Finale | `Contents/03 Finale.wav` |
| 2 | Intro | `Contents/01 Intro.wav` |
| 3 | Élan | `Contents/02 Élan.wav` |

Each track is eight seconds of generated 44.1 kHz, 16-bit stereo PCM. The grid is 120 BPM with its first downbeat at 0.500 s. Hot cue A is at 1.000 s, the memory cue is at 1.500 s, and the saved loop spans 2.000–4.000 s. Wavebox generates the waveform variants with the same analysis writer used for catalog exports. Generate a fresh fixture for hardware testing.

## Software results

| Check | Result |
| --- | --- |
| Wavebox tests | Both libraries reopen with either filesystem layout. The playlist order and filenames match, audio and analysis paths resolve, and cue, loop, grid, and waveform data round-trip. A failed export leaves no new completed directory. |
| Legacy library | `rekordcrate` independently read the playlist and all three entries in the expected order. The tests also check that all 20 table directories point to blank reserved pages inside the file, and that the export properties report three tracks. |
| Analysis | `rekordcrate` commit `82a6077` parsed all nine ANLZ files. Use that revision or a release containing its cue-type correction. Version 0.3.0 rejects the point-cue byte in both the Wavebox fixture and the native Rekordbox 7 demo. |
| OneLibrary | Standalone SQLCipher 4.5.1 opened the exported database read-only. SQLite's integrity check passed, the foreign-key check returned zero rows, and the playlist query returned three ordered entries at 120 BPM with valid shared audio and ANLZ paths. |
| Reference | Compared file and section layout against the Rekordbox 7 demo bundled with `rbox` 0.3.2. The demo stores preparation markers in the shared ANLZ files and has no OneLibrary `cue` table rows. A controlled Rekordbox export of these exact WAVs with matched preparation is pending. |
| Physical hardware | On December 3, 2026, the XDJ-RX3 loaded the HFS+ fixture through **Songs** and displayed its waveform, hot cues, and memory cues. Both packaged HFS+ revisions later passed the **Playlist** order and Intro hot cue checks. The first two fixtures used visible `PIONEER` and failed library discovery on that stick. The saved loop, grid alignment, and firmware version remain to be recorded. OneLibrary playback remains unverified on hardware. |

The first fixture's `export.pdb` referenced blank candidate pages past the end of the file and reported zero tracks in its export properties. It also used internal track IDs as ANLZ directory names. The revised fixture uses the legacy writer from [Bake'n Deck 4.3.0](https://github.com/M-Igashi/baken/releases/tag/v4.3.0), whose writer family has been [tested on the CDJ-3000 and CDJ-2000NXS2](https://github.com/M-Igashi/baken/issues/116). Both Wavebox libraries now point to ANLZ directories derived from the USB audio path using the [observed Rekordbox path hash](https://github.com/M-Igashi/baken/issues/115).

On the same journaled HFS+ stick, Rekordbox wrote `.PIONEER/rekordbox/export.pdb` with ANLZ references starting with `/.PIONEER/USBANLZ/`. The files in the older visible `PIONEER/rekordbox` matched the rejected Wavebox archive. The new HFS+ option writes the hidden directory and the matching references in both formats. A CDJ-3000 test reproduced the same error when a native HFS+ library was moved to visible `PIONEER`. [HFS+ device export findings](https://github.com/M-Igashi/baken/blob/main/docs/expressport.md#hfs-on-a-mac)

The synthetic fixture includes track titles and BPM. Artist and album are intentionally blank, so use **Songs** to reproduce the confirmed RX3 checks. Use **Playlist** for the separate playlist browser check.

For the free legacy and analysis checks, build [rekordcrate at `82a6077`](https://github.com/Holzhaus/rekordcrate/tree/82a6077bda95b072186aa551af27e2135217a30d) and run `rekordcrate list-playlists PIONEER/rekordbox/export.pdb` and `rekordcrate dump-anlz -- <analysis-file>` from the output directory. The [native reference files](https://github.com/dylanljones/rbox/tree/v0.3.2/.testdata/RBv7/demo/export) show the original section placement.

Use `.PIONEER` in those paths for the HFS+ fixture. For the free OneLibrary check, open `exportLibrary.db` from the same database directory read-only in SQLCipher using the OneLibrary connection parameters from the [pinned rbox implementation](https://github.com/dylanljones/rbox/blob/v0.3.2/crates/rbox-onelib/src/connection.rs). Run these queries after opening the database.

```sql
PRAGMA integrity_check;
PRAGMA foreign_key_check;

SELECT p.name, pc.sequenceNo, c.title, c.path, c.analysisDataFilePath,
       c.bpmx100, c.fileType, c.length, c.djPlayCount
FROM playlist AS p
JOIN playlist_content AS pc USING (playlist_id)
JOIN content AS c USING (content_id)
ORDER BY pc.sequenceNo;
```

## Check on the XDJ-RX3

Use the [managed RX3 round trip](rx3-managed-round-trip.md) to test booth
cues, loops, and history with a catalog and 75-second tracks.

1. Use an empty spare USB that the RX3 recognizes. Choose the fixture for its filesystem and copy both top-level folders to the root. On HFS+, press Command–Shift–Period in Finder to show `.PIONEER`. Record the filesystem and the RX3 firmware version.
2. Safely eject the drive, plug it into the RX3, and open `PLAYLIST`. Check that `Wavebox USB Test` appears, then load each track and check its title, BPM, and both waveforms.
3. Check hot cue A and the saved memory cue. Recall the saved loop, verify its boundaries, and confirm it repeats and can be exited. Verify that the 120 BPM grid aligns with the pulses.
4. Safely eject and reinsert the USB. Reopen the playlist and repeat the checks. Record missing or incorrect fields with the track and firmware version.

## Check a managed re-export

In **Preparation → Devices**, select a mounted volume and its playlists, then
choose **Preview sync**. The preview lists audio to add, update, or remove and
playlists whose membership or order will change. Applying rebuilds both
libraries with the selected tracks and their preparation. On macOS, Wavebox
remembers playlist choices for a volume with a unique filesystem UUID.

### Review duplicate playlists

Open **Playlists** from **Devices** and select **Review duplicate
cleanup…** when duplicate paths appear. The review shows the playlist path,
the surviving ID in each format, ordered entry counts, and the IDs to remove.
Choose **Remove reviewed copies** to publish the approved changes together.
The cleanup requires a Wavebox-managed dual-format library. Both formats
must agree on the retained order. Use the USB reconciliation review for
different versions. Cleanup retains audio, preparation, and player history.

The duplicate cleanup fixture passed on mounted disposable FAT32 and
journaled HFS+ images. It checked the surviving playlist order and history
in both formats, unchanged audio and analysis files, and rejection of a stale
review. Both images were detached after the checks.

Disposable FAT32 and journaled HFS+ disk images passed the managed catalog
checks. The FAT32 check reordered a playlist while keeping its audio unchanged.
The HFS+ check added, updated, and removed audio and read both rewritten
libraries back. Both images were detached after the checks.

On mounted journaled HFS+ and FAT32 disk images, both revisions passed independent legacy, OneLibrary, and analysis reads. The audio stayed at the same paths with unchanged bytes and file identity. Recovery restored the last complete revision after an interruption between installing the replacement and recording its commit.

The December 4 parity build repeated those checks on new disk images. The independent readers verified playlist order, the revised Intro hot cue, and all nine analysis files in each revision. Both images recovered the prior library after an interrupted publication.

On December 3, 2026, the user confirmed both packaged HFS+ revisions on the XDJ-RX3. In **Playlist**, the original showed Finale, Intro, Élan with Intro’s hot cue A at 1.000 s. The edited revision showed Intro, Élan, Finale with the cue at 1.250 s. The libraries were copied separately to the USB for playback. The firmware version was not reported.

The RX3 round trip on December 3, 2026 exposed a gap in the fixture's play-then-update procedure. After the original stick came back from the RX3, both legacy databases had a one-byte change to the header field at offset `0x10` and a one-byte sequence increment at `0x14`. Player log and filter files had appeared, along with Finder’s `.DS_Store`. The managed fixture update refused the changed library before publishing. An independent reader still found the original Finale, Intro, Élan order, and the audio and ANLZ files matched the manifest. For a round trip that includes booth edits, use a Wavebox catalog and the [catalog-based RX3 procedure](../superpowers/plans/2026-12-04-wavebox-collection-recording-and-resync.md#rx3-round-trip). Verify its supported player edits on the RX3 before relying on the workflow.

Use a dedicated spare USB with free export paths. A stick with an existing Rekordbox or manually copied fixture library is refused. The commands write directly to the selected destination. Keep Rekordbox closed while testing so it does not sync to the stick.

To check that the edited export plays, run both revisions on a fresh Mac OS Extended (HFS+) stick while it is still connected to the Mac. Adjust `/Volumes/WaveboxSpare` to its mount path.

```sh
cargo run --locked --bin wavebox-export-fixture -- --hfs-plus --managed original /Volumes/WaveboxSpare
cargo run --locked --bin wavebox-export-fixture -- --hfs-plus --managed edited /Volumes/WaveboxSpare
```

Safely eject the stick, insert it in the RX3, and open **Wavebox USB Test** from **Playlist**. Check for Intro, Élan, Finale and hot cue A at 1.250 s on Intro. Use the same commands without `--hfs-plus` for FAT32. If either publish was interrupted, reconnect the same drive and run recovery before testing it again.

```sh
cargo run --locked --bin wavebox-export-fixture -- --recover /Volumes/WaveboxSpare
```

Wavebox recovers automatically before a new managed export. It checks files in the managed library and audio trees and reports outside edits or conflicting export paths. Its ownership and recovery records live in the hidden `.wavebox` directory. Keep that directory with the managed export.
