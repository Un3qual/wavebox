# Performance channel filter

Each deck has a Filter knob beside its EQ. Drag left for low-pass, right
for high-pass, and through the center detent to bypass. Double-click the
knob to go straight to center. The filter starts centered and stays with
the deck during the session. Reset EQ resets the three EQ bands.

The two-pole filter runs after EQ and before the channel meter, channel
gain, and crossfader. It uses a logarithmic sweep, one smoothed knob
position per audio frame, and independent filter state per channel. A
short blend near the center restores the direct EQ output. A direction
change passes through that blend.

Verify left and right frequency response, exact bypass, and live sweeps
on one deck while the other deck and the master mix continue playing.

[Trapezoidal state-variable filter derivation](https://www.cytomic.com/files/dsp/SvfLinearTrapOptimised.pdf)
