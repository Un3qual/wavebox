# Collection, USB sync, and Performance workflows

- Import a Rekordbox XML collection and its nested playlists transactionally.
  Expose the collection separately from its playlists. Preserve track identity,
  user preparation, and relinks across refreshes. Show missing local media and
  relink by unambiguous file matches under a selected folder.
- Compare the current PCM detector with AutoLight on the same real excerpts.
  Analyze ungridded tracks in a selected playlist on a cancellable worker.
  Offer fast BPM and model-based BPM and downbeats. Reject uncertain grids
  and preserve imported or concurrent manual edits.
- Preview a single playlist's changes on a Wavebox-managed USB. Write both
  device libraries in one recoverable operation, reuse unchanged audio, and
  refuse stale, unowned, or externally modified destinations.
- Add manual loop In/Out, Reloop, and memory cue browsing to Performance.
  Prevent all load entry points from replacing a playing deck and recheck
  protection when asynchronous loading finishes.
