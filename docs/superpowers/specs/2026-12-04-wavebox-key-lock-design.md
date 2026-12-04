# Performance Key Lock

Each Performance deck has a Key Lock toggle. With Key Lock enabled, tempo
changes from the fader, pitch bend, and Beat Sync preserve the track's
sustained pitch. The setting carries across tracks on that deck during the
session and starts off on both decks.

Use the existing source playhead for timing. Key Lock renders short,
overlapping passages at their original pitch and chooses joins by waveform
similarity. Both channels use the same read positions. Strong attacks and
loop boundaries use a brief blend to the direct playhead to preserve
timing. Scrubbing and scratching follow the pointer normally and Key Lock
returns on playback. Toggling the setting fades between the two reads
within the existing deck source, including while the other deck plays.

This first implementation uses time-domain waveform similarity overlap-add.
Test sustained pitch, onset timing, stereo coherence, and source transitions
independently. Use two generated tracks to verify a 124-to-120 BPM mix in
Performance, including both directions of the toggle.

[Waveform similarity overlap-add paper](https://sps.ewi.tudelft.nl/Education/courses/ee4c03/assignments/audio_lpc/roelands93icassp.pdf)
