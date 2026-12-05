# Wavebox desktop deck and library parity implementation plan

**Goal** — Finish the approved desktop controls, library workflows, and interchange checks before the combined RX3 session.

**Architecture** — Use the existing GPUI workspace and catalog update paths. Deck controls operate on the existing transports. Grid edits use the catalog’s optimistic grid transaction and publish to every loaded instance of the track. The metronome follows the audio playhead. Library and effects changes extend their current settings and retain compatibility with saved catalogs.

**Tech stack** — Rust, GPUI, SQLite, and Rodio.

**Spec** — [Product specification](../../product-spec.md), milestones 2, 4, and 6.

- [x] Deck control. Expose held pitch bend, per-deck tempo ranges, and a hot-cue countdown. The macOS preview showed Deck A at ±10% while Deck B stayed at ±8%. Tests cover tempo reset and playback at the bottom of the Wide range.
- [x] Fixed-grid tools. Add tap BPM, fine nudging, half and double BPM, undo and redo, and a playhead-driven metronome. The macOS preview moved an anchor by 1 ms, changed a loaded track from 120 to 240 BPM on both decks, then restored 120 BPM with Undo.
- [x] Library. Add external file and folder drops, a playlist column view, and editable My Tag categories with all/any filtering. Tests cover the import path, legacy tags, and hierarchy. The macOS preview showed the folder columns, created a category, assigned tags, and filtered the collection. A native cross-app drag did not produce a confirmed drop.
- [x] FX. Add manual tap tempo, more beat intervals, and a held Vinyl Brake release. The macOS capture showed 1.6 seconds of silence with signal before and after the hold. Audio tests cover brake recovery, beat timing, and saved presets.
- [x] Wavebox interchange. Compare playlist hierarchy, repeated tracks, labeled cues and loops, and fixed grids in both catalogs and verify byte-identical XML re-export. [Interchange verification](../../testing/rekordbox-playlist-import.md)
- [ ] Run the user’s Rekordbox-side interchange check and Windows smoke test when a native Windows host is available. Keep physical playback, booth edits, controller, and audio checks in the [RX3 batch](../../testing/rx3-batch.md).
