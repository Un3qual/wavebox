# Performance Key Lock

- Add failing offline playback checks for sustained pitch, stereo coherence,
  attack timing, and toggling while two decks play.
- Add the waveform alignment reader to the existing playback source. Keep
  its work bounded in the callback and keep the current transport clock.
- Add independent Performance toggles and verify use with Beat Sync, loops,
  and live scratch.
- Run the desktop and headless suites, strict Clippy, an optimized processing
  check, and the stable Wavebox preview with the generated test catalog.

## Verification

- The locked desktop suite passed 96 tests and the headless suite passed
  38. Formatting and strict Clippy passed.
- The 124-to-120 BPM test retains 220 Hz and 440 Hz in stereo. The
  mixed-deck test keeps a sustained tone within 1.5 Hz of 440 Hz between
  drum hits and keeps the detected hits within 1.25 ms of the master
  through a tempo change, loop, phrase jump, and quantized release.
  Additional checks cover dense attacks, 30 Hz sub-bass, center-channel
  audio, live toggle continuity, and arming a loop at the playhead.
- An optimized standalone harness rendered 20 seconds of stereo on two
  stretch readers at 0.5× and 1.5× in 163–173 ms. The 99th-percentile
  processing time for a 256-frame block was 131–180 µs. The harness
  measures grain search and interpolation in isolation.
- The macOS preview matched the generated 124 BPM follower to the
  120 BPM master. Both stayed playing through live toggles, a four-beat
  loop and exit, and scratching the follower. Native testing checked
  the controls, waveforms, and meters. Audio measurements used generated
  source samples.
