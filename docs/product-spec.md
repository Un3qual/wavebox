# Wavebox product spec and milestone roadmap

## Product goal

Wavebox is a GPL-3.0, open-source DJ application built in Rust with an original GPUI desktop interface. A DJ should be able to move from Rekordbox to Wavebox with their collection, preparation, hardware, and gig workflows intact. Wavebox should eventually cover the full product and add workflows of its own. The first audience is DJs preparing local music for standalone CDJ and XDJ equipment. The first physical test target is the XDJ-RX3.

The starting parity baseline is **Rekordbox 7.3.0 for macOS and Windows**, across its active feature tiers, plus the documented **iOS, iPadOS, and Android** workflows and Rekordbox's side of its hardware and partner integrations as of December 3, 2026. Parity means a DJ can complete the same task with the expected results and data fidelity. Wavebox can improve the interaction, layout, defaults, and algorithms. When the upstream baseline moves, record the changes and assign each new workflow to a milestone. [Desktop manual](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf) · [Feature tiers](https://rekordbox.com/en/plan/) · [Release notes](https://rekordbox.com/en/support/releasenote/) · [Mobile overview](https://rekordbox.com/en/feature/mobile/) · [Compatible DJ units](https://rekordbox.com/en/support/link/)

### Product requirements across milestones

- Play and prepare local files, maintain a collection, record local mixes, and export to hardware offline. Wavebox's local features should work without an account, subscription, or hardware unlock. Connected services may require their own accounts and permissions.
- Keep a portable, user-owned library. Preserve source audio and Rekordbox data during migration. Show what transferred, what needs relinking, and which fields or device capabilities limit fidelity. Protect saved preparation during reanalysis, sync, export, updates, and recovery.
- Make performance dependable. Audio playback and hardware controls must remain responsive during browsing, analysis, recording, and visual output. A detailed milestone spec sets measurable latency, load times, library sizes, and soak-test targets for the hardware and platforms it covers.
- Make the UI usable in a booth. Support keyboard operation, configurable shortcuts, readable light and dark themes, high-DPI screens, accessible controls, and layouts for library work, preparation, and two- and four-deck performance. Validate the workflows across the supported accessibility and input settings as they ship.
- Verify compatibility per workflow, file format, device, firmware, OS, and provider as applicable. Track workflow parity and direct interoperability separately. An equivalent Wavebox workflow can satisfy the user outcome while an original integration remains pending. Claim direct support for named hardware and services after verifying the integration on that setup. Full drop-in parity across the baseline requires both kinds of evidence for the relevant workflows.

## Near-term milestones

The priority is local library management, set preparation, USB and SD export, and desktop Performance mode. Start with the approved dual-format USB milestone. After the first playback and preparation workflow, library and export work can advance alongside desktop mixing. Prove a two-deck set with local tracks and one mapped device before expanding deck count and controller coverage. [Desktop releases and compatibility](#desktop-releases-and-compatibility) runs alongside this work.

| Milestone | Prerequisites | Demonstration |
| --- | --- | --- |
| [1. First dual-format USB export](#1-first-dual-format-usb-export) | Approved first milestone | Prepare one playlist in Wavebox, export both formats, play the stick on the RX3, and independently verify OneLibrary in software. |
| [2. Library migration and set preparation](#2-library-migration-and-set-preparation) | First preparation workflow | Move a representative Rekordbox collection to Wavebox, restore missing paths, and prepare a set with its existing cues, grids, playlists, and metadata. |
| [3. USB and SD sync and recovery](#3-usb-and-sd-sync-and-recovery) | First exporter and stable library identities | Adopt a Rekordbox-prepared stick, update it for both player generations, bring booth edits and histories home, and restore a lost device library. |
| [4. Desktop mixing and recording](#4-desktop-mixing-and-recording) | Playback and preparation | Perform and record a two-deck set, then verify four-deck playback and routing. |
| [5. Controllers and networked gear](#5-controllers-and-networked-gear) | Two-deck mixer for controller work, library for Link Export | Run a mapped controller set and browse and play a Wavebox library from networked hardware. |
| [6. Advanced performance and effects](#6-advanced-performance-and-effects) | Desktop decks, mixer, and beat clock | Perform a set with pad modes, sampler sequences, beat effects, and rehearsed transitions. |

### 1. First dual-format USB export

- Start with a headless dual-format exporter, add safe re-export and recovery, then build a single GPUI preparation deck. Import local tracks and a Rekordbox XML playlist, preview the waveform, edit and persist cues, a loop, and a beatgrid, and produce Device Library and OneLibrary from one playlist snapshot.
- Follow the approved brief for export safety, fixture inputs, tests, and sequencing. RX3 hardware playback and independent OneLibrary software verification are sufficient for this milestone. A modern player's hardware support is claimed after its physical playback check. [Approved detailed design](superpowers/specs/2026-12-03-wavebox-dual-format-export-design.md)
- The headless fixture loads on the XDJ-RX3 with a waveform, hot cues, and memory cues. Both packaged revisions passed the **Playlist** order and Intro hot cue checks. [Fixture implementation plan](superpowers/plans/2026-12-03-dual-format-export-fixture.md) · [Verification record](testing/usb-export-fixture.md)
- Managed re-export and interruption recovery have passed software checks on journaled HFS+ and FAT32. Managed re-export after the RX3 writes to the stick remains open. [Managed re-export spec](superpowers/specs/2026-12-03-wavebox-managed-export.md) · [Verification record](testing/usb-export-fixture.md#check-a-managed-re-export)
- The GPUI preview deck plays the fixture tracks on macOS and supports waveform seeking. [Preview deck spec](superpowers/specs/2026-12-03-wavebox-gpui-preview-deck.md) · [Launch and verification](superpowers/plans/2026-12-03-gpui-preview-deck.md#launch-and-verification)
- Wavebox imports one Rekordbox XML playlist at a time into its local catalog. The GPUI preparation deck can choose an XML playlist, reopen saved playlists, and play imported local tracks. A real Rekordbox 7 export passed the catalog comparison. [Playlist import spec](superpowers/specs/2026-12-03-wavebox-rekordbox-playlist-import.md) · [Verification and launch steps](testing/rekordbox-playlist-import.md)
- The GPUI workspace keeps a playlist sidebar and searchable track table visible below the preview deck. Browse while a track plays and load the next selection explicitly. [Workspace design](superpowers/specs/2026-12-03-wavebox-library-preview-workspace-design.md) · [Desktop verification](superpowers/plans/2026-12-03-library-preview-workspace.md#verification)

### 2. Library migration and set preparation

- Import local tracks and folder trees, local Apple Music or iTunes libraries, Rekordbox XML, and M3U, M3U8, and PLS playlists. Expand to supported Rekordbox desktop databases, backups, and device libraries without writing back to the import source. Handle earlier Rekordbox collections and external collections where formats can be verified. Export Rekordbox-compatible XML, playlist text, and M3U8. Include a migration report and a comparison of sensitive preparation data and playlist order.
- Support MP3, AAC, WAV, AIFF, ALAC, and FLAC with the baseline format and tag variants, plus artwork. Identify whether tracks come from local files, removable media, or an online source. Edit and reload track metadata and artwork. Keep album, artist, genre, label, comments, rating, color, My Tag equivalents, play counts, and dates through supported migrations. Support metadata batch edits, duplicate-track merge, missing-file lists, manual and automatic relocation, portable catalog storage, and local backup and restore with optional audio. [Desktop file format reference](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=261)
- Provide nested folders, ordered and intelligent playlists, playlist palettes, tag lists, favorites and shortcuts, history-to-playlist, and bulk organizing. Include hierarchical and split library views, playlist search, customizable columns and sorting, filter combinations for metadata and DJ fields, waveform previews, related and matching tracks, harmonic highlighting, and local track suggestions.
- Analyze waveform, BPM, beats and downbeats, fixed and variable grids, musical key, and gain for browsing, sync, and export. Support batch analysis, analysis locks, tempo ranges, and manual corrections. Keep imported preparation and DJ corrections when reanalyzing tracks.
- Prepare tracks using overview and zoomed waveforms with blue, multicolor, and three-band views. Edit cue labels, colors, and hot-cue slots, memory cues, saved and active loops, cue banks, and beatgrids, with quantized controls where appropriate. Audition mix points with linked two-track transport, beat jump, EQ, and key and tempo adjustment, and save pairs that mix well. [Collection and Export mode manual](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=6)

### 3. USB and SD sync and recovery

- Publish and update Device Library and OneLibrary on the same removable medium by default. Cover playlist and folder selection, incremental sync, track and analysis updates, storage and filesystem checks, duplicate playlist cleanup, and reconciling mismatched libraries with a preview of changes. Cover FAT16, FAT32, exFAT, and HFS+ where the host, medium, and player support them. Check path and codec limits per device and preserve audio, artwork, waveform, beatgrid, cue, loop, and other compatible metadata.
- Adopt and update a drive prepared by Rekordbox, including drives whose two libraries have different playlists or histories. Preview reconciliation and preserve the supported booth edits and history in the adopted library. Browse and import existing device tracks, playlists, and cue banks. Bring back histories, cues, loops, grids, ratings, and other supported booth edits from Wavebox-managed drives too. Export and import device profiles and My Settings where the target supports them. Back up a device library and restore it onto a replacement drive. Preserve unrelated content and report changes that cannot round-trip.
- Extend real-device coverage from the RX3 to at least one OneLibrary player, then grow the compatibility matrix for supported legacy and current models, media types, and firmware. Run both branches of the same export on physical players. [Dual-library behavior and current model table](https://rekordbox.com/en/2026/12/important-notice-rekordbox-ver-7-3-0-automatically-sync-the-libraries-on-your-usb-storage-devices/) · [Device backup guide](https://cdn.rekordbox.com/files/20261125175020/rekordbox7.3.0_device_library_backup_guide_EN.pdf)

### 4. Desktop mixing and recording

- Build two- and four-deck performance with keyboard, pointer, and supported touch controls. Cover transport, load protection, cue and gate behavior, search and needle seek, tempo range and reset, pitch bend, jog and vinyl scratch, reverse and slip, hot and memory cues, manual and beat loops, reloop, beat jump, quantize, tempo and beat sync, master deck, key lock, key shift, and key sync. Include elapsed and remaining time, beat position, and configurable stacked and deck views.
- Provide internal and external mixer routing, multichannel device selection, channel gain and auto gain, level meters, EQ and isolator, filter, faders and curves, crossfader assignment, headphone monitoring and cue mix, master and booth output where available, and computer speaker output. Support line and microphone input, talkover and mic controls where applicable, and recording from the mix or an external input including vinyl capture.
- Record a set with levels, track markers and history. Manage recordings, export an audio file, and save a setlist locally. Set device and buffer controls, validate device reconnection and error recovery, and test the audio path during library operations. [Performance mode and recording manual](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=127)

### 5. Controllers and networked gear

- Support MIDI and HID device discovery and mappings, MIDI Learn, editable pad modes and mappings, preset import and export, LED and display feedback, jog and platter behavior, and audio routing for controllers, players, mixers, and all-in-ones. Include each applicable display feature in the compatibility matrix. Start with an available device, using the RX3 where it supports the workflow.
- Support wired and wireless PRO DJ LINK where the device supports it. Publish the library for Link Export, browse and load remotely, return plays to history, and cover supported metadata, beat and sync, preview and cue monitoring, status and on-air workflows. Handle disconnect and reconnect during a set. Support Ableton Link tempo and phase sync with optional shared start and stop. Verify features on their actual model, firmware, and OS combinations. [PRO DJ LINK setup guide](https://cdn.rekordbox.com/files/20251117092919/PRODJLINK_SetupGuide_ver2_en.pdf) · [Current compatible DJ units](https://rekordbox.com/en/support/link/)

### 6. Advanced performance and effects

- Cover Beat FX, Sound Color FX, Pad FX, Release FX, DJM- and RMX-style effects, and configurable compound transitions comparable to Merge FX. Support channel and master assignments, beat timing, parameters, presets, and performance control from pads or mappings. Use original implementations and presets for the corresponding musical behavior.
- Provide sampler slots and banks, one-shot and loop playback, gated and synchronized triggering, loop capture and export, sample pack import, Sample Scratch, and sequencing with record, overdub, save, recall, and load to deck. Include configurable pad actions for beat and loop controls, keyboard-style pitched cues, key shifting, cue recall, and sequences.
- Provide Automix with ordered, repeat, and shuffle modes, transition settings, and saveable queues. Support linked cue-based mix points with scheduled track starts, multitrack hot-cue access using cue banks, and timed effect regions for clean or altered playback comparable to Active Censor. [Performance mode controls and extensions](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=127) · [Effect and sampler feature scope](https://rekordbox.com/en/plan/)

## Later milestones

DVS, stems, track editing, video, lighting, connected services, and mobile come after the core desktop workflows. Their order is provisional. When planning each one, account for the readiness of its core workflows and the equipment or service access needed to verify it.

| Milestone | Prerequisites | Demonstration |
| --- | --- | --- |
| [7. Digital vinyl control](#7-digital-vinyl-control) | Desktop mixer, audio inputs, and test gear | Calibrate and play a timecode set, then verify the supported wired and wireless setups. |
| [8. Advanced analysis, stems, and track editing](#8-advanced-analysis-stems-and-track-editing) | Preparation for analysis and editing, desktop audio for live stems | Analyze phrases and vocals, remix stems live, and export a saved track edit. |
| [9. Video and lighting](#9-video-and-lighting) | Desktop performance, plus phrase analysis and hardware linkage for the corresponding show modes | Mix to a second display and run a timed show on a supported DMX rig. |
| [10. Sync, backup, and collaboration](#10-sync-backup-and-collaboration) | Stable library and device metadata | Prepare offline on two devices, reconcile changes, restore a cloud backup, and share an editable set with another DJ. |
| [11. Streaming and partner integrations](#11-streaming-and-partner-integrations) | Relevant library, playback, sync, and hardware workflows | Complete each supported integration on its real service and device, including provider-specific sign-in and playback limits. |
| [12. Mobile preparation and performance](#12-mobile-preparation-and-performance) | Shared library and sync, plus playback and hardware support for performance features | Prepare on a phone or tablet, resume on desktop, and mix or send tracks to compatible gear from mobile. |
| [13. Wavebox extensions](#13-wavebox-extensions) | Each extension's relevant core workflow | Release selected improvements that solve a real prep, performance, or portability problem. |

### 7. Digital vinyl control

- Support DVS with calibration and signal monitoring, and absolute, relative, internal, and wireless modes where applicable. Cover wired timecode vinyl and player control signals, supported mixers and interfaces, and wireless Phase HID on supported setups. [DVS setup guide](https://cdn.rekordbox.com/files/20241203185031/rekordbox7.0.5_dvs_setup_guide_EN.pdf)

### 8. Advanced analysis, stems, and track editing

- Analyze phrases, song structure, and vocal positions. Show phrase position during playback and support selective reanalysis and phrase editing. Generate editable cue suggestions from a default policy, phrase boundaries, and a DJ's prepared examples. Build similarity browsing and recommendations across the local collection, with streaming recommendations in milestone 11.
- Provide three- and four-part stem separation with quality and speed modes, live control and preparation where supported, labeled stem waveforms, per-stem mute, solo and effects, and hardware pad mapping. Support beat-synced drum swaps, loop banks, capture and reuse of drum material, and drum-only effects comparable to Groove Circuit.
- Provide non-destructive edit projects with saved sessions, cuts, reorder, repeat, and export to a new audio file, while retaining source audio. Support music-production handoff of compatible audio, stems, and analysis metadata through the relevant export or partner workflow. [Analysis and performance manual](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf) · [Phrase editing guide](https://cdn.rekordbox.com/files/20241203210634/rekordbox7.0.5_Phrase_Edit_operation_guide_EN.pdf) · [Track editing guide](https://cdn.rekordbox.com/files/20200918151433/rekordbox6.1.1_edit_operation_guide_EN.pdf)

### 9. Video and lighting

- Import and organize video and images, link video with audio tracks, preview and mix video decks, apply transitions and effects, and run a separate fullscreen output. Support slideshows, camera and image layers, text overlays, A/V sync, and independent or mixer-linked visual transitions. Validate output and latency with representative displays and recording or streaming workflows where supported.
- Patch DMX fixtures and addresses using fixture profiles. Build and edit scenes, macros, venue layouts, and phrase-to-scene rules. Run automatic phrase and beat-synced lighting, manual overrides, ambient behavior, and lighting controlled by networked players. Save and move show settings, calibrate timing, and verify controllers and DMX interfaces. Track SoundSwitch library and timing integration separately from Wavebox's built-in lighting. [Video guide](https://cdn.rekordbox.com/files/20241203185046/rekordbox7.0.5_video_operation_guide_EN.pdf) · [Lighting guides](https://rekordbox.com/en/download/#manual) · [SoundSwitch integration](https://rekordbox.com/en/2026/09/rekordbox-for-mac-windows-and-pro-dj-link-bridge-support-soundswitch/)

### 10. Sync, backup, and collaboration

- Sync collections, playlists, supported metadata, audio and video, cues, loops, grids, and history across computers and mobile devices. Include local Wi-Fi transfer and optional cloud sync, selective downloads, automatic upload policies, offline edits, retry and conflict resolution, and an understandable state for missing or pending media. Support backup and restore of collections and removable device libraries, including storage-provider workflows such as Dropbox and Google Drive.
- Share editable playlists for B2B sets and team prep with invitations, access changes, ordering, metadata changes, and conflict resolution. Match shared tracks to local or provider-backed copies with source and availability visible. Support faster cached analysis from an optional online service with local analysis available when offline. [Library sync FAQ](https://rekordbox.com/en/support/faq/library-sync-mobile/) · [Collaboration and cloud analysis overview](https://rekordbox.com/en/feature/overview/)

### 11. Streaming and partner integrations

- Track Apple Music, Spotify, Beatport, TIDAL, and SoundCloud individually. Cover provider sign-in, available catalog and playlist browsing, collection references, searches and recommendations, playback quality, and permitted offline playback. Track eligibility for stems, recording, analysis, sampler use, export, and Automix per provider and platform. Keep online references usable as metadata when playback access is unavailable. [Rekordbox 7 streaming FAQ](https://rekordbox.com/en/support/faq/streaming-7/) · [Mobile streaming FAQ](https://rekordbox.com/en/support/faq/streaming-mobile/)
- Track cloud and streaming direct playback on compatible DJ hardware, with the supported USB or SD, QR, NFC, or mobile sign-in flows. Cover hosted prepared libraries, provider playback, and equipment-side fast analysis where accessible. Track audience request catalogs and requests or messages through a CoBeat equivalent or direct integration, and keep the hardware workflow visible if service access is pending. [DJ equipment sign-in](https://rekordbox.com/en/support/faq/log-in-to-dj-equipment/) · [CloudDirectPlay and request catalogs](https://rekordbox.com/en/support/faq/clouddirect-7/)
- Track Inflyte promo browsing, downloads, and automatic sync. Cover partner publishing for recorded sets and setlists, including relevant Mixcloud, SoundCloud, and YouTube workflows. Track the Bitwig library handoff of analysis, cues, tempo, and key, and the SoundSwitch link for prepared track data and show timing. Verify provider access and any partner-approved path when this work is selected. [Inflyte](https://cdn.rekordbox.com/files/20261125175011/rekordbox7.3.0_manual_EN.pdf#page=17) · [Bitwig Studio integration](https://rekordbox.com/en/studio/plan/) · [SoundSwitch integration](https://rekordbox.com/en/2026/09/rekordbox-for-mac-windows-and-pro-dj-link-bridge-support-soundswitch/)

### 12. Mobile preparation and performance

- Support iOS, iPadOS, and Android workflows for importing local audio, browsing, preparing playlists and cues, previewing tracks, and transferring collections and prep to and from desktop by local network or cloud. Make device-side local media and offline state visible.
- Cover simple and advanced touch mixing in portrait and landscape, two decks, cueing and split output, tempo and sync, loops, effects, Automix, local recording with timestamped track lists, and sharing. Add supported wired and Bluetooth controller workflows, per-platform audio routing and monitoring, and streaming with provider constraints.
- Send tracks to compatible CDJ and XDJ gear over supported connections and cover mobile participation in equipment sign-in. Choose the mobile UI and packaging approach in the detailed spec after checking framework and audio support on real devices. [Mobile feature overview](https://rekordbox.com/en/feature/mobile/) · [Mobile recording and sharing](https://rekordbox.com/en/2025/10/recording-feature-rekordbox-for-ios-android/) · [Mobile controller connections](https://rekordbox.com/en/support/faq/connecting-to-dj-units/)

### 13. Wavebox extensions

These are proposals for going beyond parity. Select and prioritize them as the underlying workflows mature.

- A documented, portable exchange format for playlists, beatgrids, cues, loops, tags, and histories, with a command line for batch preparation, migration reports, and validating exports.
- A pre-gig report that flags missing media, unsupported codecs, mismatched libraries, and preparation changes before a USB is written. Include a readable diff between the current and next export and a recovery path when a drive fails.
- Additional migration and export targets such as Mixxx, Traktor, Serato, and Engine DJ, with field-by-field fidelity checks. Assess each target's actual interchange options before assigning its detailed scope.
- A user-controlled sync option backed by local storage or a self-hosted server, with portable backups and opt-in online features.

## Desktop releases and compatibility

- Develop first on macOS, bring Windows into build and smoke testing as the desktop workflow firms up, and grow real-device coverage on both. Linux desktop support is a proposed Wavebox expansion. Set supported OS and architecture versions based on GPUI, audio drivers, dependencies, and test access when the corresponding release is planned. [GPUI platform support](https://github.com/zed-industries/zed/blob/main/crates/gpui/README.md)
- Provide installable packages, versioned releases, update and rollback paths, catalog migrations, settings and mapping portability, documentation, localization, accessibility checks, and reproducible diagnostics. Keep essential gig workflows available after an update, media removal, or network loss. Publish the combinations of players, controllers, mixers, firmware, file formats, OS versions, and integrations actually tested.

## Turning a milestone into a feature spec

1. Choose a workflow from the near-term milestones first and link its section. Check the current baseline, dependencies, existing implementation, and access to the required devices or services. A large milestone can produce several feature specs with independently verifiable outcomes.
2. Write a short, dated spec under `docs/superpowers/specs/`. Record the user outcome, exact scope and fidelity requirements, supported inputs and environments, chosen approach, failure and recovery behavior, and acceptance evidence. Link it from the matching milestone. Use the first dual-format USB design as the example.
3. Derive the implementation plan from that feature spec. After delivery, link the verification evidence and update the milestone to reflect what was tested and what remains. Keep forward-looking ideas here until there is a reason to schedule them.
