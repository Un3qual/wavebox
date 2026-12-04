# Performance channel filter

- Add audio checks for both directions, stereo separation, and exact center
  bypass. Run a live sweep and quick return with both decks playing and an
  EQ setting in place.
- Extend the existing deck processor with an independent two-pole filter.
  Smooth the cutoff, blend near the center, and use the existing meter tap.
- Add the rotary control, pointer drag, center detent, and double-click reset.
- Run desktop and headless tests, strict Clippy, and the stable macOS
  preview with generated audio.

## Verification

- The locked desktop suite passed 100 tests and the headless suite passed
  38. Formatting and strict Clippy passed.
- Offline tests checked the low-pass and high-pass responses, stereo
  isolation, and exact bypass. A two-deck audio test checked a gradual
  sweep and fast reset, including uninterrupted frame positions,
  the other deck's signal, and restoration of the independently set EQ.
- In the macOS preview, Deck A's high-pass sweep lowered its channel
  meter from roughly −10 dB to −41 dB while Deck B continued playing.
  Double-click restored center with Deck A's Low EQ still set. Reset EQ
  left the filter in place, and dragging back through center restored
  bypass. The audio sample checks ran offline.
