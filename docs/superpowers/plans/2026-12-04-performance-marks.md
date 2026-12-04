# Performance hot cues and saved loops

- Route saved cue and loop actions through the existing frame-based deck transports. Test a two-deck transition with the offline mixer.
- Add click and keyboard hot-cue controls, a saved-loop selector, and the active loop control. Keep Preparation as the place to edit marks.
- Reuse the Preparation marker painter for the scrolling waveform and highlight the active loop range.
- Run the locked test suites and strict Clippy. Use the stable Wavebox launcher with a generated catalog to check that Deck B starts at a hot cue, loops while Deck A plays, and exits before crossfading.

## Verification

- The locked desktop suite passed 72 tests and the locked headless suite passed 37. Formatting and strict Clippy passed. The offline stereo-capable mixer tests check the incoming cue position, samples on both sides of the loop handoff, release past the former loop end, and uninterrupted movement of the outgoing deck.
- The macOS smoke test used the stable Wavebox bundle and a generated playlist with 120 and 124 BPM tracks. With the crossfader on A, Deck B launched the 5.806 s hot cue with `1`, stayed within the 5.806–7.742 s Hold intro loop while A advanced, then advanced past its former loop end after exit. Both decks kept playing through the crossfade. Hot C launched a separate saved loop.
- The updated macOS build also passed keyboard engage and exit with `L`, and a focused playlist search received `1` as text. The native checks observed the UI and deck clocks. The offline mixer verified the audio samples.
- Follow-up macOS verification used a copy of the generated catalog. Clicking an empty A+ pad at 2.294 s drew the cue marker and kept the deck paused. Clicking A after returning to the start launched playback from that cue. Loading the track on Deck B picked up the saved cue. The catalog test also checks that setting a cue in an occupied slot preserves imported cues and hot loops.
