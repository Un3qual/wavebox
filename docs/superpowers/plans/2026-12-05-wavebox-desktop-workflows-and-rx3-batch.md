# Desktop workflows and RX3 verification

**Goal** — Finish the next Devices, library and prep, Performance, and RX3 controller workflows in one build.

**Architecture** — Reuse the managed USB journal and review, the catalog and browser, the Performance transport and mixer, and the portable MIDI mapping. Keep the USB Link Export transport distinct from MAC audio, MIDI, and existing LAN discovery.

**Spec** — [Wavebox product spec and milestones 2–6](../../product-spec.md) and the four workstreams selected on December 5, 2026.

## Workstreams

- [ ] Devices workspace and managed My Settings. Test both formats with generated USB folders, including existing profiles and interrupted updates. Record grid or rating writeback only when the on-device format is confirmed.
- [ ] Library and preparation. Make track actions available from the table and keep the secondary browser selection independent. Add waveform audition and two-track preparation using the existing transport. Test identity and order for playlists with repeated entries.
- [ ] Performance. Add momentary deck CUE, alternate waveform and browser layouts, and a routable Pad FX and Release FX workflow. Verify CUE and FX release on independent decks and while changing views or closing the interaction.
- [ ] RX3. Expand documented MIDI controls and physical feedback, with portable profiles and input-specific release. Verify USB presentation and existing device availability separately from a Link Export playback claim.

## Integrated checks

- [ ] Run the locked desktop and headless workspace suites, strict Clippy, and formatting.
- [ ] Put the USB and computer-connected checks in one run sheet. Use the named Wavebox preview bundle if doing GUI automation. Physical testing stays with the user's RX3.
