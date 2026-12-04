# Manual beatmatching in Performance

Give each loaded Performance deck an independent tempo fader, effective BPM readout, reset, and momentary pitch bend. Use a fixed ±8% fader and a ±2% hold-to-bend adjustment. The current playback engine changes speed and pitch together. Preserve playback position when changing either control. Release bend on mouse-up, leaving Performance, or losing window focus.

Stack two scrolling waveform lanes on the same elapsed-time scale, with a common centered playhead. Scale each lane by its deck’s playback speed. Draw beats and downbeats from the track’s current Wavebox beatgrid, including tempo changes. Show audio and tempo controls for tracks without a grid.

Verify a manual transition from 120 BPM to 124 BPM in the desktop app. Match the speeds, use bend to align the beats, then crossfade while both transports advance. Cover playback continuity and beatgrid math with automated checks.
