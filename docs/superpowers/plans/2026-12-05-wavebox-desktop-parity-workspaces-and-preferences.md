# Wavebox desktop parity implementation plan

**Goal** — Extend the library, Devices, Performance workspace, preferences, effects, and sampler before the RX3 hardware session.

**Architecture** — Reuse GPUI controls, deck transports, the shared mixer and sampler, the catalog, and the managed USB journal. Keep UI preferences per catalog and preserve existing catalog and device formats. Verify hardware-independent work with fixture catalogs, in-memory audio, and disposable USB images.

**Tech stack** — Rust, GPUI, SQLite, Rodio and the existing Wavebox export formats.

**Spec** — [Product specification](../../product-spec.md) and the five approved desktop parity workstreams from December 5, 2026.

**Design** — Use the existing smoked-glass palette with the mixer controls visually grouped by channel. Keep browsing in the workspace, open detailed panels on demand, and move configuration into Preferences. Distinguish the live waveform from the full-track overview so a waveform grab leaves the playhead in place until the user drags.

## Workstreams

- [ ] Performance workspace. Show four mixer strips and all four compact transports when four decks are enabled. Add full-track overviews and color modes, collapsible panels, and persistent workspace preferences. Verify all four channels at the default size and after relaunch.
- [ ] Library and preparation. Expand the split browser with drag-and-drop between panes, add folder navigation and local media browsing, persist column order and widths, and keep a track inspector available with explicit tag reload.
- [ ] Desktop preferences. Add a searchable keyboard command list, per-deck assignments and conflicts, and controls for desktop Auto Cue, quantize behavior, and half/double beat sync.
- [ ] Effects and sampler. Add assignable FX units, presets, Release FX and performance transitions. Extend sampler parameters and sequencing with multiple bars and overdub.
- [ ] Devices and migration. Save selected playlists per managed drive, show the actual update operations in the preview, expand migration reporting, and test on disposable exports. Use an isolated Rekordbox catalog for desktop XML verification when one is available.

## Verification

- [ ] Run the locked desktop and headless workspace suites, strict desktop Clippy, and formatting.
- [ ] Smoke-test the integrated app with `scripts/run-desktop-test.sh` and the `app.wavebox.preview` bundle using a generated catalog. Check the four-deck mixer, the library at default size, Preferences, and restored layout.
- [ ] Check both USB formats in software. Use the [RX3 run sheet](../../testing/rx3-batch.md) for physical playback and controller checks.
