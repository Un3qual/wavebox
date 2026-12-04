# GPUI preview deck implementation plan

**Goal.** Audition the three USB fixture tracks in a single GPUI window on macOS.

**Architecture.** Share fixture track definitions and PCM frames between the USB fixture generator and desktop preview. Use GPUI for the window and waveform, and Rodio for audio output and its playback position.

**Tech stack.** Rust, GPUI, Rodio, and the existing fixture audio generator.

**Spec.** [GPUI preview deck](../specs/2026-12-03-wavebox-gpui-preview-deck.md)

## Tasks

- [ ] Extract the stable fixture descriptors and PCM frame iterator in `src/fixture.rs`. Check generated WAV properties and both library revisions with the existing fixture tests.
- [ ] Add the optional `desktop` feature, a `wavebox` binary, and the prepared preview audio and waveform model. Test peak coverage and position clamping. Route playback through the default audio output and handle track switches, pause, seek, end, and device errors.
- [ ] Build the window with the track list, transport, elapsed time, and clickable waveform. Use playback position for the playhead and bind Space to the same command as the play button. Run the desktop-feature tests and Clippy.
- [ ] Launch the window on macOS. Verify track switches, play/pause, paused and live seeking, and replay at the end. Run the headless suite and record the launch command and verification results.
