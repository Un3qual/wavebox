# Rekordbox playlist import verification

## Use the deck

```sh
cargo run --locked --features desktop --bin wavebox
```

Choose **Import Rekordbox XML**, open a collection XML, and choose a playlist by its folder and playlist names. The Wavebox catalog lives at `~/Library/Application Support/Wavebox/catalog.sqlite` on macOS. Use **Playlists** to reopen an imported playlist in the deck. Select a track to preview its waveform, then use **Play**, the space bar, or click the waveform to seek. Missing media stays in the track list with its original location available when selected.

To verify with an isolated catalog, use the same catalog path for the CLI and the deck.

```sh
cargo run --locked --bin wavebox-import-playlist -- \
  "$xml_export" "$wavebox_catalog" "Test Sets" "Import Check"
sqlite3 -readonly "$wavebox_catalog" 'PRAGMA integrity_check;'
cargo run --locked --features desktop --bin wavebox -- --catalog "$wavebox_catalog"
```

If the playlist is at the top level, pass its name as a single argument after the catalog path.

## Results

- A Rekordbox 7.2.17 collection export contained the 50-track playlist used for this check. All 50 title, artist, album, and location values matched the XML in playlist order. The catalog held 363 hot cues, 17 memory cues, one hot loop, and 66 beatgrid anchors, including multiple anchors for six tracks. Cue slots and positions, loop endpoints, and all grid fields matched after reopening the catalog.
- Reimporting that playlist preserved its IDs and counts. A separate copy with one local path changed to a missing file preserved playlist order and reported the missing media. SQLite integrity and foreign key checks passed, and the original XML hash was unchanged. The private XML, audio, and catalog stayed local.
- The generated test playlist also covers memory loops, repeated entries, missing media, and malformed XML on reimport. The native deck showed the saved track order and metadata, parked at the waveform midpoint when clicked, advanced after Play, and identified a missing track without removing it.

Cues, loops, and grid anchors are persisted in SQLite. The current deck shows the audio waveform and first grid BPM. Preparation editing and USB export from this catalog come later.
