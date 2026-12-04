# Performance EQ and meters

- Test the transport and shared mix signal with known low, mid, and high tones. Verify pre-fader levels and the actual mixed peak while adjusting the crossfader.
- Add smoothed EQ and peak capture in the existing source path, with a meter on the shared mix before device sample conversion.
- Add per-deck EQ controls, reset, channel meters, and a master clip indication to Performance.
- Run the locked suites and strict Clippy. Use the stable Wavebox launcher with a generated bass test playlist to check the controls and meter behavior on macOS.

## Verification

- The locked desktop suite passed 80 tests and the locked headless suite passed 38. Formatting and strict Clippy passed.
- The offline mixer checked a bass swap with both decks advancing, verified that the muted incoming deck still reports its pre-fader peak, and verified that the master tap sees the real stereo sum before device conversion. Separate tests cover all three bands, stereo separation, reset, and transient overshoot when cutting from flat.
- The macOS fixture used two generated 120 BPM tracks with different bass tones. With Deck B playing behind a crossfader set fully to A, Deck B read about −5 dB and the master showed silence. During the swap, cutting a deck's Low band brought it from about −5 to −17 dB. Boosting a routed deck lit CLIP. Resetting EQ cleared it. The native check was visual and the offline mixer verified the audio samples.
