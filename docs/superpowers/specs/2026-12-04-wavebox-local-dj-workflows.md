# Local DJ workflows

- **Playlist export.** Stage a fresh transfer folder from one catalog playlist.
  Write Device Library and OneLibrary from the same snapshot with shared audio
  and analysis. Preserve playlist order and effective cues, loops and grids.
  Choose the library directory for the destination filesystem. Validate staged
  files before publication and use a spare USB for the first device check.
- **Native playlists.** Create named playlists and add files or folders. Keep
  entries in source order and move them individually. Reuse an existing track
  identity when the catalog and canonical file path identify it unambiguously.
  Keep native additions and ordering independent of Rekordbox XML reimports.
- **Beat analysis.** Analyze ungridded local tracks in the background. Fit tempo
  and phase using the extracted AutoLight fitter, with lightweight PCM pulse
  detection in Wavebox. Preserve grids written elsewhere while analysis runs.
  Prompt the DJ to review beat one when the detector has no bar information.
- **Echo.** Process an individual Performance channel using the deck's current
  beat length. Provide A and B switches, a musical division and a wet/dry mix.
  Verify bypass and delay timing with deterministic PCM tests.
