# Desktop workflows and RX3 verification

**Goal** — Finish the next Devices, library and prep, Performance, and RX3 controller workflows in one build.

**Architecture** — Reuse the managed USB journal and review, the catalog and browser, the Performance transport and mixer, and the portable MIDI mapping. Keep USB Link Export distinct from macOS audio routing, MIDI, and LAN discovery.

**Spec** — [Wavebox product spec and milestones 2–6](../../product-spec.md) and the four workstreams selected on December 5, 2026.

## Workstreams

- [x] Devices workspace and managed My Settings. Test publication to both libraries, optional profile retention, and stale preview handling. The hardware run sheet captures grid and rating file changes before implementing their readback.
- [x] Library and preparation. Add track actions and playlist drag-and-drop, an independent secondary browser, waveform audition, Dual Player, and spectral colors in Preparation. Verify identity and order for playlists with repeated entries.
- [x] Performance. Add momentary deck CUE, Instant Doubles, alternate waveform and browser layouts, configurable Pad FX banks, and Release FX using Echo Out. Verify transport position and FX release with the in-memory mixer.
- [x] RX3. Expand the published software-control MIDI mappings and feedback. Verify CoreMIDI with virtual destinations, LAN announcements over loopback, and the macOS USB product probe.

Dual Player was subsequently removed. Transition rehearsal and saved mix points are available in Performance.

## Integrated checks

- [x] Run the locked desktop and headless workspace suites, strict desktop Clippy, and formatting. The suites passed 331 desktop tests and 136 headless tests. The separately run virtual CoreMIDI and UDP loopback tests passed.
- [x] Put the USB and computer-connected checks in the [RX3 hardware test session](../../testing/rx3-batch.md). Use the named Wavebox preview bundle for desktop smoke tests.

## Remaining physical validation

The RX3 run covers managed legacy playback, My Settings, player-write evidence,
MIDI input and LEDs, and audio channels exposed to macOS. OneLibrary playback
requires a compatible player. Wavebox USB Link Export still needs the RX3
transport and player-side browse and playback verification. The four-deck view
shows the mixer for the selected pair, and Release FX currently uses Echo Out.
