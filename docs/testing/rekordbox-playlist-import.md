# Rekordbox playlist import verification

## Use the deck

```sh
cargo run --locked --features desktop --bin wavebox
```

Choose **Import Rekordbox…**, open a collection XML, and choose a playlist by its folder and playlist names. The Wavebox catalog lives at `~/Library/Application Support/Wavebox/catalog.sqlite` on macOS. Use **Playlists** to reopen an imported playlist in the deck. Select a track to preview its waveform, then use **Play**, the space bar, or click the waveform to seek. Missing media stays in the track list with its original location available when selected.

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

Cues, loops, and grid anchors are persisted in SQLite.

## Collection XML export

In the Wavebox library sidebar, choose **Export Rekordbox XML…** and
save to a new filename. Wavebox exports the collection and nested
playlists, including repeated entries and the supported cue, loop, and
grid fields. The XML references audio files at their existing paths.

Smart Playlists export as snapshots of their current matches. The
published XML format leaves out cue colors, My Tags, and analysis
locks. Wavebox shows counts for unavailable media, resolved playlist
name collisions, and preparation fields it omitted. The same-directory
save publishes the file only after writing the complete XML.

Automated checks parse the XML and import it back into Wavebox,
including escaped Unicode paths, repeated tracks, and saved
preparation. An independent XML reader also checked a local fixture with
two playable WAVs, opposite playlist orders, fixed grids, hot cues, memory
cues, and loops against the published element definitions.
[AlphaTheta XML format](https://cdn.rekordbox.com/files/20200410160904/xml_format_list.pdf)

The Wavebox reimport of a two-track fixture preserved both playlist orders,
including a repeated entry, five labeled cues or loops with their slots and
timings, and both fixed grid anchors. Re-export produced identical XML.
Both Wavebox catalogs passed SQLite integrity and foreign-key checks.

For the remaining native round trip, open Rekordbox with a disposable
profile and catalog. Under **Preferences → Advanced → Database**, set
**Imported Library** to the Wavebox XML and enable **Export BeatGrid
information**. Open **rekordbox xml** in the browser tree and import both
test playlists. Use **File → Export Collection in xml format** to save a
new XML file. Import it into a separate Wavebox catalog and compare folder
and playlist names, track order and repeats, cue and loop labels and
timings, and grid anchors. Computer Use could not access the isolated
Rekordbox 7.2.17 window. Native XML import and re-export are still pending.
[Rekordbox XML import and export](https://cdn.rekordbox.com/files/20260409151936/rekordbox7.214_manual_EN.pdf)

## Native database import

Choose **Import Rekordbox…** and select a Rekordbox 6 or 7
`master.db` file, a backup ZIP with `master.db` at its root, or an
unpacked backup folder containing that file.
Close Rekordbox before opening a current database. The reader rejects
an outstanding database journal or WAL and opens a verified private
copy. Reimport applies the same catalog refresh rules as XML.

Supported fields include track titles, artists, albums, genre,
comments, rating, color, BPM, key, label, Date Added, DJ play count, cue
and loop timing, cue colors, and nearby fixed analysis grids. A track can
retain BPM without a grid. Collection XML carries Label, DateAdded, and
PlayCount through export and reimport.

Playlists and history lists preserve nested paths, order, and repeated
entries. Histories are grouped under **Rekordbox History**. The import
report identifies unsupported or disconnected history items by source
path and ID, with any stored play count.

Native smart playlists with supported conditions become editable Wavebox
smart playlists over the imported collection. Supported fields include
title, artist, album, genre, comments, BPM, rating, key, palette color,
and absolute Date Added. A rule using unavailable fields, values, or
operators leaves a static playlist with the saved entries. **Rekordbox
import details** identifies the affected condition and its source path.
Reimport refreshes the editable rules unless they were edited in Wavebox.
[AlphaTheta Intelligent Playlist guide](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=58)

The ZIP importer reads the root database and matching analysis files
under `PIONEER/USBANLZ` or `share/PIONEER/USBANLZ`. Use **Missing**
to relink to existing audio or a separate Rekordbox audio backup.
For other backup layouts, unpack the archive and select the database
file directly.
[AlphaTheta collection backup guide](https://cdn.rekordbox.com/files/20241213141602/rekordbox7.0.7_manual_EN.pdf#page=21)

The Rekordbox 6 demo fixture imported six tracks and a nested playlist.
The Rekordbox 7 demo fixture imported 32 tracks and two playlists,
including ten fixed grids and six marks. Both source databases remained
byte-identical. Repacking those genuine database and analysis files
into test ZIPs produced the same import results. The macOS import
picker opened the Rekordbox 7 test ZIP and imported 32 tracks, two
playlists, ten grids, and six marks. The archive hash stayed the same.
A ZIP produced by the Rekordbox app still needs verification. Local
media paths in those demos require relinking.
