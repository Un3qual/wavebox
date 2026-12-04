# Saved loops and two-deck Performance implementation plan

**Goal.** Recall an auditioned loop after reopening Wavebox and complete a manual transition between two local tracks.

**Spec.** [Saved loops and two-deck Performance](../specs/2026-12-03-wavebox-saved-loops-and-two-deck-design.md)

- [x] Use frame-aligned audio sources for linear playback and looping. Test stereo alignment, the exclusive end frame, repeated wraps, and playhead wrapping.
- [x] Add loop drafting, audition, and saved-loop controls to the preparation deck. Use the existing per-track marks edits. Test create, replace, invalid ranges, and reload.
- [x] Share one output across transports and build the separate Performance view. Use independent decoder tasks and playback state for the two decks. Test both input streams through one mixer, the gain law, and track independence.
- [x] Run the desktop and headless suites and Clippy. Record the automated loop and mixer evidence in the roadmap.
- [ ] Verify a complete loop audition and a two-deck transition through the native desktop controls. Desktop automation timed out while attaching to the launched test window.

## Verification

```sh
cargo run --locked --features desktop --bin wavebox
```

In **Preparation**, load a catalog track and open **Prepare → Loops**. Seek to each endpoint before choosing **Set In** and **Set Out**. **Audition loop** starts repetition and **Exit loop** returns to linear playback. **Save loop** commits the range and the arrows recall saved ranges.

In **Performance**, select a track and use **Load A** or **Load B**. Start both decks, adjust their gain controls, and drag the crossfader from A to B. Switching back to Preparation parks both Performance decks.

Automated checks verified that a saved range reopens with its original endpoints and other marks, loop samples wrap on whole stereo frames, the mixer preserves the first stereo frame, and moving the crossfader produces the expected A, center, and B samples while both transports advance.
