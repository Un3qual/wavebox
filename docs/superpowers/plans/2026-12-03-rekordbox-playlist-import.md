# Rekordbox XML playlist import implementation plan

**Goal.** Import a selected Rekordbox XML playlist and recover its track order and preparation data from a fresh Wavebox catalog connection.

**Architecture.** The XML reader resolves and validates a single playlist and hands it to a transactional SQLite writer. A small command reports import counts and individual media and marker warnings as JSON.

**Tech stack.** Rust, `quick-xml`, `url`, Serde, and the existing Diesel SQLite connection.

**Spec.** [Rekordbox XML playlist import](../specs/2026-12-03-wavebox-rekordbox-playlist-import.md)

## 1. Read the selected playlist

**Files.** `src/catalog.rs` holds the import types. `src/catalog/rekordbox_xml.rs` selects and parses a playlist. `Cargo.toml` and `Cargo.lock` make the already locked XML and URL crates direct dependencies.

- [ ] Add a small hand-authored XML fixture in `tests/fixtures/rekordbox-playlist.xml`. Use two folders with the same playlist name, a name containing a slash, references by both Track ID and Location, and a selected order of 42, 7, 42. Give track 42 artist and album data, hot cue A, a memory cue, a memory loop, a hot loop, and two grid anchors. Include an empty playlist. Materialize generated WAVs in a temporary directory at test time.
- [ ] Add parser tests for exact path selection and order, unescaped XML names, a local path with an encoded space, Unicode, and a literal percent sequence, missing and remote media, and an unsupported position mark. Check both local file URL spellings. Assert clear errors for an ambiguous path, an unresolvable key, malformed XML, and invalid supported preparation data.
- [ ] Run `cargo test --locked catalog::rekordbox_xml` with the parser tests in place and confirm they fail.
- [ ] Implement `read_playlist(&Path, &[String])` using raw XML attribute data until playlist selection. Keep source markers and grid anchors in input order. Resolve Location references using the original URI value before local path decoding.
- [ ] Rerun the targeted tests and commit the reader with its fixture.

## 2. Persist and expose the import

**Files.** `src/catalog/sqlite.rs` and `src/catalog/schema_v1.sql` own the catalog, `src/lib.rs` exposes `import_rekordbox_playlist`, and `src/bin/wavebox-import-playlist.rs` provides the command. `tests/rekordbox_import.rs` exercises the command against temporary files.

- [ ] Add a failing integration test that invokes the binary and independently reopens its SQLite output. Assert the complete ordered playlist, stable track IDs for repeated entries, the reported missing file, and the exact cue, loop, and grid values. Include a fractional timestamp such as 1.250 seconds and assert 1,250,000 microseconds. Compare the source XML and WAV bytes before and after.
- [ ] Add cases for an identical rerun, then a changed cue and reordered playlist from the same XML path. Check that rows and IDs remain stable on the rerun and that the changed import refreshes the selected playlist. Check that a separate XML source with the same Track ID and an unrelated playlist remain intact.
- [ ] Add failure cases for an unrelated database, invalid XML during a reimport, and a forced SQL error during a reimport. Use a test-created SQLite trigger to abort a write after refresh has started. Reopen and verify the previous playlist, tracks, cues, and grids are intact.
- [ ] Run `cargo test --locked --test rekordbox_import` and confirm the integration tests fail.
- [ ] Implement the versioned schema with tables for sources, tracks, playlists, playlist entries, position marks, and grid anchors. Enforce unique source and track keys, unique source and playlist paths, foreign keys, and explicit order. Use a single write transaction for schema initialization if needed and for the playlist refresh. Open a catalog only after XML validation. Wire the CLI to print its report on success and exit nonzero with an error on failure.
- [ ] Run `cargo test --locked --test rekordbox_import`, `cargo test --locked`, and `cargo test --locked --features desktop`. Verify the catalog also opens with standard `sqlite3 -readonly` and passes `PRAGMA integrity_check`. Commit the catalog and CLI.

## 3. Verify a real Rekordbox export

- [ ] In Rekordbox 7, create a nested playlist of two or three local tracks with an intentional order, artist and album metadata, hot and memory cues, a saved loop, and a track with more than one grid anchor if available. In **File**, choose **Export Collection in xml format**. The collection XML can stay local. [Rekordbox 7 export instructions](https://rekordbox.com/en/support/faq/rekordbox7/#faq-2013)
- [ ] Run the command below with a fresh catalog. After the command exits, query the playlist entries in position order, then read the marker and grid rows for each track. Compare the values with Rekordbox and the XML. Capture the actual version, expected and observed values, and any omissions in `docs/testing/rekordbox-playlist-import.md`.
- [ ] Reimport from the same XML path and check stable IDs and counts. Use a copy of the XML with one test track’s URI pointing to a nonexistent file to confirm that the entry stays in the playlist and the report identifies the missing media. Commit the verification notes.

```sh
cargo run --locked --bin wavebox-import-playlist -- \
  "$xml_export" "$wavebox_catalog" "Test Sets" "Import Check"
sqlite3 -readonly "$wavebox_catalog" 'PRAGMA integrity_check;'
```
