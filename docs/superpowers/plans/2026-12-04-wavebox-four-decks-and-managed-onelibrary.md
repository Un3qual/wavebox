# Four decks, playlist palettes, artwork, and managed OneLibrary

## USB and SD

A managed publication records a verification baseline for the generated
OneLibrary database. When recognized player history or cue and loop
timing changes come back, use **Inspect USB → OneLibrary** and import
them before syncing. The catalog sync verifies the exact reviewed device
files again and uses the usual staged publication and rollback path.
Changes to track references, playlist identity or order, schema, and
unrelated tables prevent the write.

The supported fixture scope includes flat histories, hot cues, memory
cues, and loop timing. Other cue metadata and unsupported history shapes
are reported during inspection of the changed database. A previously
managed drive without a baseline can obtain one from a clean sync.
Native OneLibrary hardware verification is pending.

## Collection

Open **Palette** below playlist search. Choose one of four banks.
Open a playlist and **Pin** it into a slot. Clicking a pinned playlist
opens it from any collection view. **Replace** and **Clear** update
that slot. Pins are stored in the catalog and use its playlist identities.

Preparation and Performance display embedded PNG or JPEG artwork when
available. With a single track selected, the Metadata editor's
**Choose image…** saves a catalog cover. **Hide** clears it from view
and **Use embedded** restores the cover from the audio file. The catalog
backup includes custom covers. Media files remain readable by other
apps with their original tags and covers.

## Performance

Turn on **4 Decks** in Performance. The waveform panel shows A through D.
Use **A / B** and **C / D** to change the two visible control strips and
the library load targets. All four decks feed the master and recordings.
The crossfader mixes A+C against B+D. Returning to two decks pauses
C/D and keeps their loaded tracks and positions. Automix operates in
two-deck mode and Rehearsal uses A/B.

Automated PCM and recording checks cover simultaneous four-deck playback,
the crossfader groups, control-pair switching, and C/D load protection.

## Verification

- The macOS app reopened the restored catalog, pinned and reopened one
  of its playlists, and showed a custom PNG cover in Preparation and
  Performance.
- The macOS walkthrough loaded all four decks from the restored catalog.
  Decks C and D played together into the master. Switching to A/B kept
  the C/D waveforms. The PCM check captured all four channels' audio.
- Managed OneLibrary fixtures imported a history and edited hot loop,
  rejected unreviewed and unrelated changes, and checked stale reviews
  and compatibility with older inventory files.
- The locked workspaces passed 111 headless tests and 219 desktop tests
  on macOS. Formatting and strict desktop Clippy passed.
