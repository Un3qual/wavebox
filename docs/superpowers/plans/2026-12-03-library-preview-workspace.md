# Library and preview workspace implementation plan

**Goal.** Browse and search a playlist without interrupting the preview deck.

**Architecture.** Keep browser state and loaded track state independent. Build the workspace out of the existing GPUI deck, catalog reads, and transport. Give the playlist sidebar and track table their own scroll regions.

**Spec.** [Library and preview workspace](../specs/2026-12-03-wavebox-library-preview-workspace-design.md)

## Work

- [x] Add desktop tests for case-insensitive title, artist, and album search, source order and repeated entries, and moving through filtered rows. Check double-click identity and stale row events.
- [x] Separate browser selection from the deck in `src/desktop.rs`. Use the catalog ID to mark loaded rows and the row index to track an individual playlist entry. Swap deck media only after a successful load.
- [x] Lay out the pinned deck, workspace sidebar, and track table in GPUI. Connect the existing XML picker to the sidebar. Support single-click selection, double-click load, and keyboard selection and load.
- [x] Add a GPUI text field for playlist search. Keep text input independent from the transport shortcuts. Scroll to keyboard selections and use stable row positions to retain selection where possible.
- [x] Run the headless and desktop suites and Clippy. Smoke-test the desktop with a generated two-playlist catalog and inspect browsing during playback, focused search, explicit loading, seeking, and missing media. Record the verification in the roadmap.

## Verification

Launch the workspace with an existing catalog or use the built-in test tracks.

```sh
cargo run --locked --features desktop --bin wavebox
```

On macOS, the generated two-playlist catalog showed playlist order, repeated tracks, and title, artist, album, BPM, and file status in aligned columns. The deck started empty. Loading a selection showed its waveform and duration. Switching playlists and entering a multiword album search left the original track playing and narrowed the table to the expected row.

Return moved focus from search to the results. With the table focused, Up and Down moved the selection and Return loaded it. A waveform click moved the playhead to the midpoint. Attempting to load a missing file left the loaded track playing, and double-clicking another available row loaded that track. The same loaded track was marked on both occurrences in its playlist.
