# Managed USB re-export implementation plan

> For inline implementation, use the executing-plans workflow and record each verification result before committing.

**Goal.** Export both libraries twice to one Wavebox-managed destination and recover the last complete generation after an interrupted update.

**Architecture.** Build both formats with the existing fixture writer. A volume-local transaction stages and installs their shared library directory. The initial transaction publishes audio, and subsequent fixture revisions reuse it.

**Tech stack.** Rust on macOS, the existing Bake’n Deck and rbox writers, and a versioned state file in the destination.

**Spec.** [Wavebox managed USB re-export](../specs/2026-12-03-wavebox-managed-export.md)

## Files and boundaries

| File | Responsibility |
| --- | --- |
| `src/export/managed.rs` | Destination ownership, lock, inventory comparison, publication, and recovery. |
| `src/export.rs` | Keep the shared database and analysis writer and add validation for staged references. |
| `src/fixture.rs`, `src/lib.rs` | Generate the two prepared snapshots and expose the managed fixture entry point. |
| `src/bin/wavebox-export-fixture.rs` | Add opt-in managed and recovery commands. |
| `tests/export_fixture.rs`, `docs/testing/usb-export-fixture.md` | Exercise the CLI and its outputs, and record the repeat-export hardware check. |

## Review focus

- An existing Rekordbox library may be hidden on HFS+. Test collisions against both library roots, including case variants.
- A player or another tool can add or change a file within an owned tree. Compare the inventory before replacing anything.
- A disconnected drive can return after any rename. Test restart at each durable boundary, including restart during recovery.
- Two Wavebox processes may target the same USB. Hold a destination lock through verification, publication, and recovery.
- The two library formats must describe the same generation. Read both staged playlists and their references before publication.

## Task 1. Make revisions of the same fixture

- [x] Add a test for the shared fixture writer that exports the two revisions to separate scratch folders. Read both libraries and Intro’s ANLZ. Assert the original order is Finale, Intro, Élan and the edited order is Intro, Élan, Finale. The two exports use the same audio paths and bytes. Intro’s hot cue is at 1.000 s in the original and 1.250 s in the edited revision.
- [x] Run `cargo test --locked fixture_revisions_change_order_and_cue` and observe the missing edited behavior.
- [x] Introduce `FixtureRevision::{Original, Edited}` and `write_fixture(root: &Path, library_dir: &str, revision: FixtureRevision) -> Result<(), Box<dyn Error>>` in `src/fixture.rs`. Keep existing public fresh exports on `Original`. Reuse the track data, audio generation, and library writer for both revisions.
- [x] Run the test and the existing fixture suite. Commit the revision support.

## Task 2. Publish a managed export

- [x] Add tests for initial publication, an update with the same audio, a second writer refused while a lock is held, and refusal of a vendor directory, case variant, symlink, mismatched layout, modified file, or new file inside a managed tree. Force the build to fail after writing part of the candidate, and try a hot cue at 8.001 s on an eight-second track. Assert that both libraries, the audio, and all unowned files survive each failed update byte for byte.
- [x] Run the new managed export tests and observe the missing functionality.
- [x] Implement `publish_managed_export(destination: &Path, library_dir: &str, build: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>) -> Result<(), Box<dyn Error>>` in `src/export/managed.rs`. Use a versioned `.wavebox` state directory and a lock held by an open file. Keep regular-file paths and SHA-256 digests for managed files. Treat symlinks, unexpected file types, and unknown state as errors. Leave outside entries untouched.
- [x] Build the complete candidate on the destination volume. Reopen both databases and verify their playlist order and shared audio and ANLZ paths against the prepared snapshot before publication. Install `Contents` on the first successful export. For the edited revision compare staged audio with the live audio, then reuse the live files.
- [x] Use a single transaction directory with the staged and previous library directories, previous and next inventories, and a commit marker. Flush staged files and journal state before live renames. Move the old library into the transaction before installing the new one. Flush the destination after installation, then publish the commit marker before removing the backup and transaction state. Keep the transaction if a write or cleanup failure leaves recovery work.
- [x] Run the tests for both layouts and the existing fixture suite. Commit managed publication.

## Task 3. Recover an interrupted transaction

- [x] Add table-driven tests for interruption while staging, after initial audio installation, after saving the previous library, after installing the next library, after writing the commit marker, and during rollback. Start a new writer or invoke recovery from a fresh handle. Assert that pre-commit interruptions restore the old library or the empty initial state, and that post-commit interruptions keep the complete new library. Include a test for ambiguous state with an unexpected live file.
- [x] Run the interruption tests and observe the missing recovery behavior.
- [x] Implement `recover_managed_export(destination: &Path) -> Result<(), Box<dyn Error>>` using the same lock and journal. Use the recorded inventories and current paths to identify the generation at each location. Remove an initial audio tree during rollback only if it matches the candidate inventory. Retain the backup until rollback or commit can be reopened with complete files. Make cleanup and rollback idempotent. Call recovery under the same lock before a subsequent publish.
- [x] Run the interruption tests, including a second interruption while restoring the previous library. Commit recovery.

## Task 4. Expose and verify the managed fixture

- [x] Add CLI integration tests for `--managed original <destination>`, `--managed edited <destination>`, and `--recover <destination>`. Accept `--hfs-plus` with managed export and read the recorded layout during recovery. Verify that the original one-argument fixture command still creates a fresh child.
- [x] Run the CLI tests and observe the rejected new arguments.
- [x] Wire the CLI to the managed writer and recoverer. Print the destination only on success and include the path in an error.
- [x] Run `cargo fmt --all -- --check`, `cargo test --locked`, and `cargo clippy --locked --all-targets -- -D warnings`. Inspect both published revisions with rekordcrate and SQLCipher. Test only on scratch directories until a spare USB is designated.
- [x] Document and commit the commands, tests, and disk-image results. [Managed re-export verification](../../testing/usb-export-fixture.md#check-a-managed-re-export)
- [x] Confirm both packaged revisions on an HFS+ stick on the RX3. The playlist orders and Intro hot cue A positions matched the two revisions. [RX3 test result](../../testing/usb-export-fixture.md#check-a-managed-re-export)
- [ ] Record the RX3 firmware version and verify managed re-export after playback. The RX3 writes to the Device Library during the round trip.
