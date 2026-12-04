# Two-deck Beat Sync

Choose the tempo and beat source with a deck’s Master button. Select Sync
on the other deck to match its speed and beat phase to the master. Both
tracks need prepared beatgrids and the master must be playing. Sync can
prepare a paused deck for its next start.

The synced deck follows master tempo changes and keeps the beats aligned
when playing a quantized beat loop or making a whole-beat jump. The loop’s
points still follow the Quantize setting. The deck retains sync while being
scrubbed and realigns on release. Sync aligns beats regardless of their
number within a bar.

Switching off Sync keeps the current matched speed and returns control to
the manual tempo fader. Selecting a different master, stopping the master,
or replacing either track ends the current sync. A master’s temporary
scratch or seek suspends its clock until regular playback resumes.

The audio callback adjusts the follower against the master’s source
position, using the prepared grid on each deck and the existing transport
crossfade for alignment. The follower’s displayed BPM excludes brief
alignment corrections. The first pass supports playback speeds from 50%
to 150% of the track’s natural speed, with an indication when matching
requires more. If the released tempo exceeds the manual fader’s default
±8% range, that deck’s fader expands to include it. Reset Tempo restores
the default range.

Verify with 120 and 124 BPM tracks. Match the two decks, move the master's
tempo fader, engage a four-beat loop on the follower, jump back 32 beats,
and exit the loop. Release Sync and check that the follower’s BPM holds.
