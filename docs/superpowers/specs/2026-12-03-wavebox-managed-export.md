# Wavebox managed USB re-export

This is the next increment of the [first dual-format USB milestone](../../product-spec.md#1-first-dual-format-usb-export). A DJ can export to a dedicated destination, change a playlist and its preparation, and export to the same destination again. If writing or publishing stops partway through, Wavebox recovers the last complete export before accepting another update.

## Scope

- Run the workflow headlessly on macOS with the generated three-track fixture and both existing USB layouts. Use the same device-relative audio paths, cue representation, and library writers as the [RX3 fixture](../../testing/usb-export-fixture.md). Keep the original fixture mode available.
- Start with an existing dedicated folder or spare USB whose export paths are free. Claim ownership explicitly in a Wavebox state directory on the destination. Preserve unrelated files. Refuse an unowned `Contents`, `PIONEER`, or `.PIONEER` tree or a managed tree with unexpected or externally changed files. Adopting a Rekordbox library and merging edits made on the player belong to the later sync milestone.
- In this increment, a second fixture revision reorders the same three tracks and moves Intro’s hot cue A from 1.000 s to 1.250 s. Both revisions use identical audio. Publish the audio once and leave it in place when updating the library. General additions and removals of audio are part of the later catalog-backed exporter.

## Publication and recovery

Both databases, the legacy companion database, and analysis files live under one library directory. Prepare and validate that directory on the target volume before replacing the live one. For a new destination, install and validate audio before exposing either library. Compare both staged playlists and their paths with the same prepared snapshot, and resolve every audio and analysis reference against the staged update or existing managed audio.

Keep a transaction record and the previous library on the destination until the new directory and its inventory are durable. Each rename stays on the same volume. A reader may briefly see the library directory absent during a replacement. Both formats become visible together when the complete new directory is installed.

Serialize Wavebox updates with a destination lock. Recover an interrupted transaction before starting a new one. Roll back a transaction that stopped before its commit marker. Complete cleanup of a committed transaction while keeping the new export. Reject ambiguous state with a descriptive error and retain the files for inspection. Surface validation, media, permission, and write failures with the destination involved. A returned success means the two libraries and shared files are published and their state can be reopened.

## Acceptance

| Check | Expected result |
| --- | --- |
| First export and update | Both readers show the original playlist, then the same reordered playlist. Intro’s exported hot cue moves to 1.250 s. Three audio files remain, at their original paths and with their original bytes. |
| Ownership | Vendor libraries, path collisions, unexpected nested files, and externally changed managed files are reported and preserved. Unrelated files outside the managed export paths are preserved. |
| Failure before publication | A staging error or unrepresentable cue leaves the last complete export readable. |
| Interruption during publication | Reopening after each rename restores a complete generation. A second interrupted recovery remains recoverable. An initial export interrupted before commit can be retried safely. |
| Verification | Independent readers verify both formats. On the RX3, browse the playlist before and after an update, load Intro, and check the changed cue after safely ejecting and reinserting the USB. Record the layout and firmware. |
