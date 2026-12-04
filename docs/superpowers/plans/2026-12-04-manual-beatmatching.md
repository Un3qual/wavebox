# Manual beatmatching implementation plan

**Goal.** Make a two-deck manual beatmatched transition in Wavebox.

**Spec.** [Manual beatmatching in Performance](../specs/2026-12-04-wavebox-manual-beatmatching-design.md)

- [x] Prove the audio source can change speed during playback without resetting its frame position or stereo alignment.
- [x] Read the effective Wavebox beatgrid into each deck and lay out scrolling beats at the tempo-adjusted scale.
- [x] Wire tempo reset, live BPM, and hold-to-bend controls into Performance.
- [x] Run the headless and desktop checks and exercise the 120-to-124 BPM mix through the audio engine.
- [x] Complete the native desktop check with generated local tracks.

## Verification

```sh
cargo run --locked --features desktop --bin wavebox
```

In Performance, load a 120 BPM track into A and a 124 BPM track into B. Lower B’s tempo toward −3.23%. Use Option–Left or Option–Right to adjust the selected deck in 0.01 percentage-point steps. Watch the live BPM readout and compare the beat lines at the common playhead. Hold a Bend button to adjust phase, release it, then use the crossfader to make the transition.

The audio test ran both tracks through one stereo mixer. It slowed B to match A, held a temporary bend to remove an initial phase offset, and then restored the matched tempo. Three consecutive beat onsets lined up within two output frames. Crossfading brought B forward while both playback positions advanced. Separate tests covered whole stereo frames, playback continuity, tempo changes within an imported grid, and preparation updates to both playing and pending decks.

In the native macOS workspace, the tempo fader and fine adjustments brought the 124 BPM track to 120.00 BPM. Holding **Bend +** brought the scrolling beat lines into alignment, and releasing it restored the 120.00 BPM readout. Both playheads advanced during the crossfade to B. The native check verified the controls and visual feedback. The automated mixer test verified the audio samples.
