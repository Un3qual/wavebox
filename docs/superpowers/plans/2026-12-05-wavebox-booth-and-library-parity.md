# Wavebox booth and library parity

**Goal** — Complete the five local desktop workstreams approved for the build before the XDJ-RX3 session.

**Architecture** — Extend the existing GPUI workspace, catalog importers, analysis jobs, and real-time mixer. Keep the dark Wavebox styling and compact deck and table layout. Put secondary browsing controls in the library and give drop targets, keyboard focus, and played status clear feedback.

**Spec** — [Product specification](../../product-spec.md), milestones 2–6, and the five approved desktop gaps.

- [x] Library and discovery. Added collection categories, persistent pins, session play status, row artwork and audition, and local Related Tracks ranking, scope, and saved criteria. Verified categories against 25,000 synthetic rows, and checked the artist filter, restored folder pin, and row waveforms in the Mac preview. An audio test verifies that library audition reaches the headphone pair while the master continues independently.
- [x] Booth controls. Loaded all four decks from the browser in the Mac preview, including drops from the split pane. The transport rejected a drop onto a playing deck. Resizing and resetting the divider worked. The default window retained mixer, waveforms, and track rows, and the FX panel scrolled independently of the library.
- [x] Preparation. Added independent BPM and key analysis on import, and linked relative seeking and Beat Jump. The Mac preview confirmed two linked four-beat jumps at different playhead positions, found the test track's changes at 12 and 20 seconds, saved a cue at 12 seconds, and imported a phrase label and a vocal range. Vocal ranges come from authored TSV labels.
- [x] Performance tools. Added two-effect chains per unit, editable build and release stages, optional sampler clips, pitched Hot Cues, bulk sampler load, and loop export. The Mac preview showed a two-effect chain and retriggered a Hot Cue at +4 semitones. Audio and catalog tests covered dry-to-wet ramps, independent build and drop voices, sounds prepared across sampler banks, and PCM loop export.
- [x] Migration and Devices. Supported native rules, nested history, and metadata passed fixture checks, including Wavebox's XML export and reimport. Duplicate cleanup passed on disposable FAT32 and journaled HFS+ images in both formats. The tests verified the retained order, history, audio and analysis, and refusal of stale previews.
- [x] The integrated locked workspace suites passed 379 desktop tests and 146 headless tests. Three desktop tests and one headless test were ignored. Desktop Clippy with warnings denied and formatting passed.
- [ ] Verify the generated XML in an isolated Rekordbox desktop catalog. The default Rekordbox profile uses the user's library.
- [ ] Run the physical checks together using the [RX3 batch checklist](../../testing/rx3-batch.md).
