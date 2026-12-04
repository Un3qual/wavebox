# GPUI preview deck implementation plan

**Goal.** Audition the three USB fixture tracks in a single GPUI window on macOS.

**Architecture.** Share fixture track definitions and PCM frames between the USB fixture generator and desktop preview. Use GPUI for the window and waveform, and Rodio for audio output and its playback position.

**Tech stack.** Rust, GPUI, Rodio, and the existing fixture audio generator.

**Spec.** [GPUI preview deck](../specs/2026-12-03-wavebox-gpui-preview-deck.md)

## Tasks

- [x] Extract the stable fixture descriptors and PCM frame iterator in `src/fixture.rs`. Check generated WAV properties and both library revisions with the existing fixture tests.
- [x] Add the optional `desktop` feature, a `wavebox` binary, and the prepared preview audio and waveform model. Test peak coverage, position clamping, and recovery from a stream error. Route playback through the default audio output and handle track switches, pause, seek, and end.
- [x] Build the window with the track list, transport, elapsed time, and clickable waveform. Use playback position for the playhead and bind Space to the same command as the play button.
- [x] Launch the window on macOS. Verify track switches, play/pause, paused and live seeking, and replay at the end. Run the desktop and headless verification suites.

## Launch and verification

```sh
cargo run --locked --features desktop --bin wavebox
```

Verified on Apple Silicon macOS. Finale, Intro, and Élan loaded through the track list. Clicking Intro’s waveform midpoint while paused parked the playhead at 4.000 s. Seeking again during playback moved the playhead to the selected position and continued playback. Space paused the deck. Élan reached 8.000 s and restarted from the beginning on the next play.

An injected stream failure parked the playhead and cleared the output so Play could reopen it. The three USB fixture WAVs still match the RX3-tested archive byte for byte. Unqualified `cargo run` still selects the fixture exporter.
