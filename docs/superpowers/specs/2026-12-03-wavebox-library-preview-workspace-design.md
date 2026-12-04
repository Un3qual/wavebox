# Wavebox library and preview workspace

Keep a track playing while choosing what to audition next. Start with library navigation and one preview deck so the same browsing workflow can support cue preparation and, later, Performance mode. Use Wavebox playlist and track identities and the current catalog and transport.

- Give the preview deck a fixed region above the browser. Use its waveform as the visual anchor, with the loaded title, transport, timing, and media status in a compact layout.
- Keep saved playlists in a left sidebar. Show folder paths there and show the current playlist name beside its search field. Keep the existing import entry point accessible from the sidebar.
- Show an ordered track table with title, artist, album, BPM, and a media status when needed. Search the current playlist by title, artist, or album. Preserve source order and repeated entries among the results.
- Single-click or use Up and Down to move the table selection. Use Enter, double-click, or **Load track** to load a selection into the deck. Distinguish the selection from the loaded track, including when the loaded track also appears in another playlist. Play/Pause and waveform seeking continue to act on the deck.
- Show an empty playlist, an empty search result, a missing file, and an audio load error in the region where they occur. An attempt to load an unavailable track should leave the current deck intact.

Use the existing GPUI dark palette and reserve the bright accent for active states and controls. The waveform and playhead provide movement. The table and sidebar should stay readable at the minimum window size and scroll independently.

A preparation editor and a two-deck layout were also considered. The library workspace was chosen because it improves the workflow that already works with catalog tracks and gives both of those features a browser to build on. This increment uses the existing catalog and audio playback entry points. Import and export compatibility validation is paused.
