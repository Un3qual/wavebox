# Wavebox GPUI preview deck

This increment of the [first dual-format USB milestone](../../product-spec.md#1-first-dual-format-usb-export) gives Wavebox its first desktop window. A DJ can choose one of the three fixture tracks, preview it on the Mac’s default output, and seek on its waveform.

## Approach

Build the GPUI deck around the existing fixture audio, the option chosen for this increment. XML import first would supply real library metadata earlier. USB compatibility work first would improve the device workflow. The preview deck gives us an immediate way to exercise transport and waveform interaction.

## Window and playback

- Give the selected track’s waveform the widest space in a dark, uncluttered workspace. Use one accent for the selected row, played portion, and playhead. Show the selected track name, elapsed and total time, transport, and the ordered list of three tracks.
- Open with Finale selected and playback paused at the start. Select Intro or Élan from the list to load that track paused at the start. The list order matches the original USB fixture. Compute the overview from the actual fixture samples.
- Play and pause with the button or Space. Click on the waveform to seek. Preserve play or pause state for interior seeks. Stop at the end, and restart from zero on the next play. Pause retains the current playback position. Track changes stop the previous track.
- Drive the playhead from audio playback position. Compute the fixture samples and waveform before playback. Keep file operations out of the audio callback. Report audio device failures in the window and keep waveform browsing available.
- Build the desktop binary behind a Cargo feature and keep the USB CLI available in the default build. Verify on macOS first. This increment uses generated fixture audio. Catalog import, preparation editing, and dual-deck mixing remain separate work.

## Acceptance

Launch the desktop binary on macOS. Open all three tracks, play and pause, seek while paused and while playing, and replay at the end. Check that the waveform and position follow the selected track, the cursor holds while paused, and the selected track changes at the start with the former track silent. Run the existing USB exporter checks and add narrowly scoped checks for waveform and transport behavior.
