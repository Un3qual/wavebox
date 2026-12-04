# Rekordbox XML playlist import

Import one real Rekordbox playlist into Wavebox’s local SQLite catalog. The catalog will be the source for the preparation deck when we connect it to real tracks. This step ends with a headless import and a catalog we can close, reopen, and inspect. The existing GPUI preview and USB fixture remain usable during this work.

## Import and catalog

- Select the playlist by its exact folder and playlist names below Rekordbox’s root node. Pass each name as a separate argument so a name containing a slash is unambiguous. Resolve both Track ID and Location references against the collection. Keep playlist order and repeated entries. An empty selected playlist is valid.
- Keep title, artist, album, the original `Location` URI, and the resolved local path when available. Decode local file URLs once and check whether they point to a regular file. Retain entries with missing or unavailable media, and include the location and reason in the import report. Do not fetch remote media.
- Preserve hot and memory cues and hot and memory loops, including their names, slots, starts, and loop ends. Keep every valid beatgrid anchor with its position, BPM, meter, and beat number. Store marker and grid times in integer microseconds, rounded to the nearest microsecond. Report position mark types outside this scope with the track ID and type.
- Reject malformed XML, ambiguous playlist paths or track references, dangling references, and invalid values in supported preparation data on selected tracks. Include the playlist or track and the failing field in the error when known. Finish validation before writing to the catalog. Leave the XML and audio files untouched.
- Give imported tracks stable Wavebox IDs scoped to the canonical path of the source XML and its Track ID. Identify playlists by the same source and their exact name segments. Reimporting that playlist refreshes its entries and the imported fields on its tracks in one transaction. Tracks shared with another playlist from the same source reflect the latest imported values. A second XML path represents a different source. Keep other playlists and tracks, including tracks removed from the refreshed playlist.
- Use an ordinary SQLite catalog with a schema version, foreign keys, and an explicit playlist entry position. Reject catalog paths that refer to an unrelated database. The import report gives the selected playlist, entry and distinct track counts, and per-track warnings. A failed write leaves an existing catalog unchanged.

[Rekordbox XML format reference](https://cdn.rekordbox.com/files/20200410160904/xml_format_list.pdf)

## Implementation choice

The pinned `rbox` XML reader already understands playlists and preparation markers. Its location deserializer normalizes the URI before the caller can inspect it, which loses the original text needed for exact Location matching and relinking. Use the existing locked `quick-xml` and `url` versions directly for a small importer that keeps the source URI and decodes it separately. Use Diesel for the Wavebox catalog. The USB export paths continue to use their existing writers.

## Acceptance

A generated XML fixture and WAV files exercise import, reopen, reimport, and rollback in the automated suite. A separate check imports a small playlist exported by Rekordbox 7 and compares the reopened catalog with Rekordbox and the source XML. Verify order, title, artist, album, cue types and slots, loop endpoints, and multiple beatgrid anchors. Record the Rekordbox version and any fields absent from its XML so they can be followed up with another migration source. The raw user XML and media can stay on the test Mac. The first hardware check using an imported playlist comes when Wavebox exports the prepared catalog to USB.
