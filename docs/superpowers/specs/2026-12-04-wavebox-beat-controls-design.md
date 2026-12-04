# Performance beat loops and beat jump

Each deck has a beat count, backward and forward jump buttons, an automatic
loop button, a loop exit button, and a Quantize toggle. The beat count starts
at four and supports 1, 2, 4, 8, 16, and 32 beats. Quantize starts enabled.
Both settings belong to the deck and carry over when loading another track
during the session.

- Engage a temporary loop around the playhead for the selected duration. With
  Quantize enabled the loop starts at the current grid beat, or the first
  playable grid beat near the start of a track. With Quantize disabled the
  loop starts at the playhead and keeps its position within the beat at Out.
- Beat jumps follow the prepared grid through tempo changes and keep the deck
  playing or paused. With Quantize enabled the destination is a grid beat.
  With Quantize disabled a jump keeps the position within the beat. An active
  loop moves with the playhead and keeps its beat length. A loop too short
  to contain a grid beat keeps the playhead's position within the beat.
  A move that would place the playhead or loop outside the track leaves it in place.
- During playback, Quantize queues loop exit for the next grid beat inside the
  loop or its Out point if the audio source has already passed that beat.
  The exit button indicates the pending exit and a
  second press cancels it. Paused decks and tracks without a beatgrid exit
  immediately. Scrubbing or turning off Quantize also cancels a queued exit.
- The waveform shows the active range. Beat controls require a prepared grid.
  Hot cues and saved loops remain accessible. Temporary loops only affect the
  deck transport.

Load two prepared tracks and start both. On Deck B, engage a four-beat loop,
select 32 beats and jump backward, then exit without interrupting Deck A.
