# Dual-format USB fixture verification

## Generate the fixture

Run `cargo run --locked --bin wavebox-export-fixture -- /private/tmp`. The command prints a new `wavebox-export-*` directory containing `Contents` and `PIONEER`. Use an existing parent directory with space for the fixture. Each run creates a separate export and gives it the final name only after the write completes. A `.wavebox-staging-*` directory left by an interrupted process is incomplete.

The `Wavebox USB Test` playlist contains these tracks in order.

| Order | Title | Audio file |
| --- | --- | --- |
| 1 | Finale | `Contents/03 Finale.wav` |
| 2 | Intro | `Contents/01 Intro.wav` |
| 3 | Élan | `Contents/02 Élan.wav` |

Each track is eight seconds of generated 44.1 kHz, 16-bit stereo PCM. The grid is 120 BPM with its first downbeat at 0.500 s. Hot cue A is at 1.000 s, the memory cue is at 1.500 s, and the active saved loop spans 2.000–4.000 s. The three waveform variants are derived from peaks in the generated audio.

## Software results

| Check | Result |
| --- | --- |
| Wavebox tests | Both libraries reopen, the playlist order and filenames match, the audio and analysis paths resolve, and cue, loop, grid, and waveform data round-trip. A failed export leaves no new completed directory. |
| Legacy library | `rekordcrate` independently read the playlist and all three entries in the expected order. The tests also check that all 20 table directories point to blank reserved pages inside the file, and that the export properties report three tracks. |
| Analysis | `rekordcrate` commit `82a6077` parsed all nine ANLZ files. Use that revision or a release containing its cue-type correction. Version 0.3.0 rejects the point-cue byte in both the Wavebox fixture and the native Rekordbox 7 demo. |
| OneLibrary | Standalone SQLCipher 4.5.1 opened the exported database read-only. SQLite's integrity check passed, the foreign-key check returned zero rows, and the playlist query returned three ordered entries at 120 BPM with valid shared audio and ANLZ paths. |
| Reference | Compared file and section layout against the Rekordbox 7 demo bundled with `rbox` 0.3.2. The demo stores preparation markers in the shared ANLZ files and has no OneLibrary `cue` table rows. A controlled Rekordbox export of these exact WAVs with matched preparation is pending. |
| Physical hardware | The first fixture played WAVs through the XDJ-RX3 folder browser. The player did not show the library, metadata, waveforms, cues, or loops. The revised fixture needs an RX3 retest. OneLibrary hardware is still untested. |

The first fixture's `export.pdb` referenced blank candidate pages past the end of the file and reported zero tracks in its export properties. It also used internal track IDs as ANLZ directory names. The revised fixture uses the legacy writer from [Bake'n Deck 4.3.0](https://github.com/M-Igashi/baken/releases/tag/v4.3.0), whose writer family has been [tested on the CDJ-3000 and CDJ-2000NXS2](https://github.com/M-Igashi/baken/issues/116). Both Wavebox libraries now point to ANLZ directories derived from the USB audio path using the [observed Rekordbox path hash](https://github.com/M-Igashi/baken/issues/115).

For the free legacy and analysis checks, build [rekordcrate at `82a6077`](https://github.com/Holzhaus/rekordcrate/tree/82a6077bda95b072186aa551af27e2135217a30d) and run `rekordcrate list-playlists PIONEER/rekordbox/export.pdb` and `rekordcrate dump-anlz -- <analysis-file>` from the output directory. The [native reference files](https://github.com/dylanljones/rbox/tree/v0.3.2/.testdata/RBv7/demo/export) show the original section placement.

For the free OneLibrary check, open `PIONEER/rekordbox/exportLibrary.db` read-only in SQLCipher using the OneLibrary connection parameters from the [pinned rbox implementation](https://github.com/dylanljones/rbox/blob/v0.3.2/crates/rbox-onelib/src/connection.rs). Run these queries after opening the database.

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

1. Use an empty spare USB that the RX3 recognizes. Copy `Contents` and `PIONEER` from the revised fixture to the root. Record its filesystem and the RX3 firmware version.
2. Safely eject the drive, plug it into the RX3, and open `PLAYLIST`. Check that `Wavebox USB Test` appears, then load each track and check its title, BPM, and both waveforms.
3. Check hot cue A, advance to the saved memory cue, verify the loop boundaries, and verify that the 120 BPM grid aligns with the pulses. Confirm that the active loop repeats and can be exited.
4. Safely eject and reinsert the USB. Reopen the playlist and repeat the checks. Record missing or incorrect fields with the track and firmware version.
