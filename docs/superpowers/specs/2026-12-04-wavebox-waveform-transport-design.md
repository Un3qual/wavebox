# Waveform rendering and transport

Press on either waveform to grab it. A stationary press holds the current position and release resumes the previous play or pause state. A horizontal drag moves the waveform with the pointer. Drag left to move forward or right to move backward. The Performance Vinyl toggle changes how the drag sounds. Pointer movement uses the scale from the press, and a stationary hold settles to silence.

Scroll up over a waveform to zoom in and scroll down to zoom out. Preparation zooms around the playhead and returns to the full track at its widest setting. The Performance waveforms zoom independently around their center playheads.

A drag temporarily controls the selected deck. Release returns it to its previous play or pause state. A loop stays active if the drag stays inside it. Leaving the range disengages the loop while retaining the saved loop. Losing window focus finishes the drag. Changing workspaces, replacing the loaded track, or losing audio output cancels the interaction. The other deck continues independently.

Build peak levels when decoding and keep the current visual style, beatgrid, and preparation overlays. Use the cached levels to find the peak per visible column. Autolight's peak hierarchy informed this approach. Keep the audio source alive during a drag and pass the latest target to the audio thread. Request a shorter device buffer and allow fallback on devices that require another configuration.
