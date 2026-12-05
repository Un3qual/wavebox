# Automix mix points, deck pad modes, and USB duplicate review

## Automix

Build a Set Queue and use the order button in the Performance header to
choose Ordered, Repeat, or Shuffle before starting Automix. Repeat
cycles through the queue until stopped. Shuffle plays one randomized
pass and preserves repeat entries already in the queue.

If Rehearsal has saved mix points for two consecutive tracks, Automix
starts the crossfade at the outgoing point and starts the incoming track
at its saved position. Pairs without usable mix points use the end-of-track
crossfade. Automix uses decks A and B in the two-deck layout.

## Deck pads

Select Hot Cues, Beat Jump, or Beat Loop above a deck's pad row. Beat
Jump moves by 1, 2, 4, or 8 beats in either direction. Beat Loop starts
a 1, 2, 4, 8, 16, or 32 beat loop, returns to the last loop, or exits
the current loop. Keys 1–8 follow the selected deck's mode. Learned
MIDI Hot Cue actions continue to trigger their assigned cues.

In either beat mode, choose **Swap pads**, then choose two pads. The
catalog saves the new order for all decks using that mode.

## Mixer effects

Cycle the beat effect selector through Echo, Reverb, and Ping-Pong.
Ping-Pong uses the selected deck, beat division, and wet/dry level. Its
repeats alternate between left and right on stereo tracks.

Click the channel's Filter label to change it to Crush. Turn the knob
left for sample-rate reduction or right for bit-depth reduction.
Double-click to return to the center bypass. Each channel has its own
selection and knob.

## USB and SD

Review a playlist folder in one USB format. The review counts identical
same-path playlists once when all entries are identical and in the same
order. If two same-path playlists differ, open their numbered rows
individually to review and choose which version to import. A later
managed export or verified adoption can publish the selected collection
playlists to both formats.

## Verification

- The macOS desktop loaded the 120 BPM Intro fixture. Key 6 moved the
  Beat Jump playhead from 0 to 1.000 s. The two-beat loop pad lit the
  loop on the waveform, Exit cleared it, and Reloop returned to 1.000 s.
  Hot Cues still triggered the saved cue. The Automix order button
  switched through Ordered, Repeat, and Shuffle.
- PCM tests exercise a transition at real outgoing and incoming frame
  positions, including the crossfade and completion. Queue tests cover
  repeat wraparound, all entries unavailable, and preservation of repeated
  entries in shuffle.
- A generated OneLibrary folder imported one copy of two identical
  playlists. Reordering one copy blocked folder import and both
  individual reviews remained available. The playlist import left the
  source database byte-identical.
- The macOS desktop swapped Beat Jump pads A and F. Key 1 then jumped
  forward two beats and the catalog retained the order after quitting.
  The mixer enabled Ping-Pong on deck A and returned Crush to center
  bypass after a drag. PCM tests verified the alternating stereo repeats,
  centered mono repeat, and both Crush directions.
- The locked workspace passed 115 headless and 240 desktop tests on
  macOS. The opt-in UDP loopback and virtual CoreMIDI tests also passed.
  Formatting and strict desktop Clippy passed.
