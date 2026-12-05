# Wavebox desktop parity implementation plan

**Goal** — Extend the library, Devices, Performance workspace, preferences, effects, and sampler before the RX3 hardware session.

**Architecture** — Reuse GPUI controls, deck transports, the shared mixer and sampler, the catalog, and the managed USB journal. Keep UI preferences per catalog and preserve existing catalog and device formats. Verify hardware-independent work with fixture catalogs, in-memory audio, and disposable USB images.

**Tech stack** — Rust, GPUI, SQLite, Rodio and the existing Wavebox export formats.

**Spec** — [Product specification](../../product-spec.md) and the five approved desktop parity workstreams from December 5, 2026.

**Design** — Use the existing smoked-glass palette with the mixer controls visually grouped by channel. Keep browsing in the workspace, open detailed panels on demand, and move configuration into Preferences. Distinguish the live waveform from the full-track overview so a waveform grab leaves the playhead in place until the user drags.

## Workstreams

- [x] Performance workspace. Show four mixer strips and all four compact transports when four decks are enabled. Add full-track overviews and color modes, collapsible panels, and persistent workspace preferences. Verify all four channels at the default size and after relaunch.
- [x] Library and preparation. Expand the split browser with drag-and-drop between panes, add folder navigation and local media browsing, persist column order and widths, and keep a track inspector available with explicit tag reload.
- [x] Desktop preferences. Add a searchable keyboard command list, per-deck assignments and conflicts, and controls for desktop Auto Cue, quantize behavior, and half/double beat sync.
- [x] Effects and sampler. Add assignable FX units, presets, Release FX and performance transitions. Extend sampler parameters and sequencing with multiple bars and overdub.
- [x] Devices and migration. Save selected playlists per managed drive, show the actual update operations in the preview, expand migration reporting, and test on disposable exports.

## Verification

- [x] The locked desktop workspace suite passed 353 tests with three ignored. The headless suite passed 139 tests with one ignored. Desktop Clippy with warnings denied and formatting passed.
- [x] The integrated macOS preview used `scripts/run-desktop-test.sh` and the `app.wavebox.preview` bundle with a generated catalog. It recorded a stereo mix and a setlist with plays from all four decks. A custom Deck D shortcut paused that deck independently. Relaunch restored the four-deck layout and panel choices. The default window fit all four horizontal waveforms, mixer strips, and library rows. The full-track overview changed only the selected deck's playhead.
- [x] Native library testing verified bidirectional playlist copying, column order and width across relaunch, and catalog tag reload with the source audio unchanged.
- [x] Both Device Library formats and the managed update operations passed verification on disposable FAT32 and journaled HFS+ images. The generated XML was checked independently against the published format contract. [USB and XML verification](../../testing/rekordbox-playlist-import.md)
- [ ] Replay the generated XML in an isolated Rekordbox desktop catalog. The available installation uses the user's library.
- [ ] Follow the [RX3 run sheet](../../testing/rx3-batch.md) for physical playback and controller checks. Physical OneLibrary playback requires a compatible player.
