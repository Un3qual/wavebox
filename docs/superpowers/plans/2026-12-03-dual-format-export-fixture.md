# Dual-format USB export fixture implementation plan

> **For agentic workers:** Use `superpowers:executing-plans` for inline execution or `superpowers:subagent-driven-development` for task-by-task delegation. Track the checklist as each step is verified.

**Goal.** Produce a small, playable USB directory from generated audio and preparation data. One export contains the legacy Device Library and OneLibrary, with real playlist entries and shared audio.

**Architecture.** Start with one Rust Cargo package. A development CLI generates a known playlist and calls a library function that writes a fresh export under a caller-selected directory. Keep the source playlist in Wavebox types and map it to both `rbox` formats in one place. This package can later supply the export logic used by GPUI.

**Tech stack.** Rust on Apple Silicon macOS, `rbox` 0.3.2 with bundled SQLCipher and OpenSSL, Diesel for the temporary OneLibrary schema correction, `hound` for fixture WAVs, and `tempfile` for isolated output. Commit `Cargo.lock` and use GPL-3.0 for Wavebox.

**Spec.** [Approved dual-format USB design](../specs/2026-12-03-wavebox-dual-format-export-design.md) · [Product roadmap, milestone 1](../../product-spec.md#1-first-dual-format-usb-export)

## Scope and constraints

- This plan covers the first headless fixture increment. The rest of the approved milestone will use a separate plan for managed re-export and recovery, and a plan for XML import, SQLite persistence, and the GPUI preparation deck.
- Accept one existing parent directory and create a new `wavebox-export-*` child for each run. Keep and print the child only after the fixture is complete. Keep existing directories and media untouched. Hardware checks use a spare USB and a copy of the generated directory contents.
- Use generated audio. Start with one stereo 16-bit PCM WAV at 44,100 Hz and a playlist named `Wavebox USB Test`. Grow the fixture to three tracks after both writers can publish the first one.
- Keep both database files, the analysis files, and one copy of each audio file in the same tree. Use device-relative references in databases and ANLZ files. Keep database and analysis connections closed before preserving the output directory.
- Test software and hardware separately. A self-read with `rbox` checks writer output and test assertions. Independent software verification and RX3 playback provide compatibility evidence. Record setup versions and actual results alongside expected results.

## Dependency check

On Apple Silicon macOS with Rust 1.95.0, the pinned `rbox` features built and could create both databases. Inserting a OneLibrary track failed because the 0.3.2 schema's `album` and `content` foreign keys reference nonexistent `id` columns. Correcting those references exposed a separate mismatch between `content.originalartist_id` in the SQL schema and `artist_id_originalArtist` in the model. A scratch run using the published crate, corrected empty tables, and an explicit WAV file type wrote and read back one track and its playlist entry in both formats and wrote an ANLZ path section. That run checked database APIs only. The fixture still needs audio and analysis checks with independent tools and on hardware. [Pinned SQL schema](https://github.com/dylanljones/rbox/blob/v0.3.2/crates/rbox-onelib/src/schema.sql) · [Pinned model schema](https://github.com/dylanljones/rbox/blob/v0.3.2/crates/rbox-onelib/src/schema.rs)

## File layout

| File | Responsibility |
| --- | --- |
| `Cargo.toml`, `Cargo.lock`, `.gitignore`, `LICENSE` | One Cargo package with publishing disabled, locked dependencies, excluded build output, and the project license. |
| `src/lib.rs`, `src/fixture.rs` | Expose the fixture entry point and generate the synthetic audio and prepared playlist. |
| `src/export.rs` | Map an ordered set of prepared tracks to the two database writers and a shared device tree. |
| `src/export/onelibrary.rs` | Initialize and verify the corrected schema for a newly generated OneLibrary file. |
| `src/export/analysis.rs` | Encode waveform and cue data, loops, and grids in the ANLZ files used by the fixture. Add with task 2. |
| `src/bin/wavebox-export-fixture.rs` | Accept one parent directory, run the exporter, print the path on success, and print errors to stderr. |
| `tests/export_fixture.rs` | Verify the fixture through the library entry point and reopen both formats for comparison. |
| `docs/testing/usb-export-fixture.md` | Record independent comparisons and the RX3 hardware procedure and results. Add with task 3. |

## Review focus

| Case | Expected behavior |
| --- | --- |
| Parent already contains an export or another file | A fresh child is used and existing bytes are preserved. Task 1. |
| One output operation fails | The command reports failure and retains no completed-looking child. Task 1. |
| Filenames contain spaces or non-ASCII text | Both databases and every relevant ANLZ path resolve to the same actual audio file. Task 2. |
| Playlist order differs from filename order | Both readers return the playlist in the supplied order. Task 2. |
| Preparation values cannot be represented | The fixture is rejected with track and field information before it is kept. Task 2. |

## Task 1. Write one track and one playlist in both formats

**Files.** Create the package files, fixture entry point, database writer, CLI, and integration test listed above. Keep the exporter and fixture in ordinary Rust modules. There is no GPUI or local catalog dependency in this increment.

**Interfaces.** Export `pub fn export_fixture(parent: &Path) -> Result<PathBuf, Box<dyn std::error::Error>>` from `src/lib.rs`. The CLI is `wavebox-export-fixture <output-parent>`. In `src/export.rs`, use a private `write_fresh_export(parent: &Path, write: impl FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>) -> Result<PathBuf, Box<dyn std::error::Error>>` to own the temporary output. Put the crate-private `PreparedTrack` in `src/export.rs` with title, source WAV path, device audio path, and WAV metadata. Carry tracks in playlist order. In `src/export/onelibrary.rs`, use `pub(super) fn create_for_export(path: &Path, library_id: i64) -> Result<rbox::OneLibrary, Box<dyn std::error::Error>>` to initialize the modern writer.

- [ ] **Set up the package and write the failing tests.** Pin `rbox = "=0.3.2"` with default features off and enable `device-library`, `one-library`, `anlz`, and `bundled-vendored-openssl`. `exports_a_playable_track_in_both_libraries` asserts that `Wavebox USB Test` has one entry titled `Intro`, `/Contents/01 Intro.wav` is the path from both readers, and the one audio file is 8 seconds of 44,100 Hz stereo PCM. `preserves_previous_output_and_parent_files` runs twice under a parent with a sentinel, compares the first export before and after, and checks that the returned children differ. In `src/export.rs`, `failure_leaves_no_output_child` injects a failure into `write_fresh_export` after writing a partial file and checks that the parent has exactly its pre-run entries. In `src/export/onelibrary.rs`, `new_database_passes_foreign_key_check` opens the output with foreign keys enabled and asserts that `PRAGMA foreign_key_check` returns zero rows.
- [ ] **Run `cargo test`.** The fixture behavior should fail before the writer and output helper are implemented. A dependency or toolchain failure is a separate build problem to resolve before recording that test result.
- [ ] **Initialize OneLibrary.** Use `OneLibrary::create_with_open_options` and `ConnectionOptions::for_export` on a new path in the staging directory, then close the returned handle. Open that new file through `rbox::onelib::establish_connection`. Read the definitions of `content` and `album` from `sqlite_schema`. In one transaction, verify both tables are empty, drop them in child-first order, and recreate them in parent-first order. Change their invalid `REFERENCES ... (id)` clauses to reference each parent table's primary key, and use `artist_id_originalArtist` for the content column. Preserve the other defaults and initialization rows. Keep foreign-key enforcement enabled, run `PRAGMA foreign_key_check`, and reopen the corrected file for writing. Keep this correction isolated so it can be removed when the pinned upstream schema passes the same tests. [OneLibrary writer](https://github.com/dylanljones/rbox/blob/v0.3.2/crates/rbox-onelib/src/database.rs)
- [ ] **Implement the fixture.** Generate the 8-second WAV with audible pulses 500 ms apart. Use `DeviceLibrary::create` with `LibraryCreateOptions::new`, insert the content and playlist and append the playlist entry, then save. Insert the matching content and playlist into the initialized OneLibrary file and append its entry. Set the file type in each writer to `rbox::core::enums::FileType::WAV`. Use independently allocated row IDs by resolving each playlist entry through its own writer. Generate contents inside a `TempDir` under the parent, then keep it on success. [Pinned writer features](https://github.com/dylanljones/rbox/blob/v0.3.2/rbox/Cargo.toml) · [Device Library writer](https://github.com/dylanljones/rbox/blob/v0.3.2/crates/rbox-devlib/src/database.rs)
- [ ] **Verify and commit.** Run `cargo fmt --all -- --check`, `cargo test --locked`, and `cargo clippy --locked --all-targets -- -D warnings`. Run `cargo run --locked --bin wavebox-export-fixture -- <scratch-parent>` and check the printed directory for `Contents/01 Intro.wav`, `PIONEER/rekordbox/export.pdb`, and `PIONEER/rekordbox/exportLibrary.db`. Commit as `Write a dual-format export fixture`.

## Task 2. Add the preparation data and ordered three-track fixture

**Files.** Extend `src/fixture.rs`, `src/export.rs`, and `tests/export_fixture.rs`. Add `src/export/analysis.rs`.

**Interfaces.** Pass the fixture-owned waveform, grid, and cues to `write_analysis(root: &Path, track: &PreparedTrack) -> Result<(), Box<dyn std::error::Error>>`. Extend `PreparedTrack` with the device-relative analysis path and preparation metadata. Use millisecond positions in the prepared data and perform checked conversions at the format boundary.

- [ ] **Add the failing cases.** Replace the single-entry assertion with `retains_order_and_shared_device_paths`. It expects `03 Finale.wav`, `01 Intro.wav`, and `02 Élan.wav` in that order, checks that both readers point to the same three audio and analysis paths, and retains the WAV format check. `preserves_fixture_preparation` checks an intro downbeat at 500 ms, 120 BPM, hot cue A at 1,000 ms, memory cue at 1,500 ms, an active saved loop from 2,000 to 4,000 ms, and nonempty waveform preview and detail. In `src/export/analysis.rs`, `rejects_unrepresentable_preparation` checks that a loop end beyond the track duration returns the track and field and keeps no completed output. Retain the isolation, failure, and foreign-key checks from task 1.
- [ ] **Run `cargo test --locked`.** Confirm these preparation and ordering assertions fail against the one-track writer.
- [ ] **Choose the reference layout.** Use a Rekordbox export of the generated playlist when available. Use the pinned `rbox` demo export and analysis creation tests to inspect file and tag placement while the current reference is being prepared. Record which source supplied the initial layout. [Upstream Rekordbox 7 demo export](https://github.com/dylanljones/rbox/tree/v0.3.2/.testdata/RBv7/demo/export)
- [ ] **Write analysis and related metadata.** Use `Anlz::new_dat`, `new_ext`, and `new_2ex` for the files and sections required by the reference export. Write the exact device audio path with `set_path`, populate beat, waveform, and cue sections, and use `dump` once prepared. Populate the corresponding audio and analysis references and track metadata in each database. Check the reference for OneLibrary `cue` rows as well as ANLZ cue sections. Write and verify any rows used by the reference for the same fixture preparation. Reject invalid positions before writing. [Pinned analysis writer](https://github.com/dylanljones/rbox/blob/v0.3.2/crates/rbox-anlz/src/file.rs) · [Upstream analysis creation tests](https://github.com/dylanljones/rbox/blob/v0.3.2/crates/rbox-anlz/tests/create_anlz.rs)
- [ ] **Verify and commit.** Run the formatting, locked tests, and Clippy checks from task 1. The exported directory must have both database files, one physical audio file per track, and valid audio and analysis references from both formats. Commit as `Add cue, loop, grid, and waveform export fixtures`.

## Task 3. Check the files with software and the RX3

**Files.** Add `docs/testing/usb-export-fixture.md`. Keep generated drives and private reference data outside the repository.

- [ ] **Make a reference.** Export the same generated audio from Rekordbox with the same playlist order and authored cues, loop, and grid. Record the Rekordbox version and compare paths and meaning, including preparation units, between the two outputs.
- [ ] **Run independent software checks.** Inspect the legacy files with `rekordcrate` or an independent reader. Try the fixture OneLibrary on a copied output USB in djay Pro. Confirm the playlist and audio load, then check every cue, loop, and grid field the reader exposes. Use an independent tool for any remaining field. Confirm the OneLibrary file was present before opening the reader and preserve the original output for comparison. [rekordcrate](https://github.com/Holzhaus/rekordcrate) · [djay OneLibrary support](https://help.algoriddim.com/topic/using-djay/what-is-onelibrary)
- [ ] **Run the RX3 check.** Put a copy of `Contents` and `PIONEER` on a dedicated spare USB. Record the filesystem and firmware, browse `Wavebox USB Test`, load all three tracks, and verify their order, waveform overview and detail, cue and loop recall, and grid alignment. Eject, reinsert, and verify again. Record separate results for OneLibrary software verification and legacy hardware playback.
- [ ] **Record and commit evidence.** Report each observed result or pending external check. If a field fails, capture the observed difference against the reference and add a narrow regression test to the owning task before correcting the writer. Commit the procedure and any available results as `Document USB export fixture verification`.
