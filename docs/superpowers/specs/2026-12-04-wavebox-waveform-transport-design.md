# Waveform rendering and transport

Click the Preparation waveform or a Performance waveform to seek. Drag to scrub the audio and leave the playhead at the release position. In Performance, turn on Vinyl for either deck to drag the waveform like a record. Drag left to move forward and right to move backward. Each gesture uses the scale and track position from the press, so a scrolling waveform cannot change the drag mapping. Pressing a playing Vinyl deck holds it at the current position. Holding the pointer still settles to silence.

A drag temporarily controls the selected deck. Release returns it to its previous play or pause state. A loop stays active if the drag stays inside it. Leaving the range disengages the loop while retaining the saved loop. Losing window focus finishes the drag. Changing workspaces, replacing the loaded track, or losing audio output cancels the interaction. The other deck continues independently.

Build peak levels when decoding and keep the current visual style, beatgrid, and preparation overlays. Use the cached levels to find the peak per visible column. Autolight's peak hierarchy informed this approach. Keep the audio source alive during a drag and pass the latest target to the audio thread. Request a shorter device buffer and allow fallback on devices that require another configuration.
