# Related Tracks, sampler sequences, and device controls

## Collection

Open **Related Tracks** from the library sidebar in Preparation or
Performance. The view starts from the loaded deck or the selected
track. **Use deck** and **Use selected** let you change the reference.
Choose tempo tolerance, compatible key, and same genre to find matches
across the catalog. Track search and ordinary filters refine the list.
**Back** returns to the previous library source.

## Performance

Open **Sampler** to choose one of four banks. Each bank has four pads
and keeps its own catalog track assignments. Existing assignments appear
in Bank 1. Changing banks stops active samples and sequence playback.

Open **Sampler → Sequence**, choose 60–200 BPM, and arm **Record**.
The first pad hit starts a four-beat bar. Pad taps are quantized to
16 steps and capture ends after the bar. **Play** loops the pattern,
using the audio sample clock for event placement. Choose one of four
catalog slots to **Save** or **Recall**. Patterns use the current bank's
clips in their recorded pad numbers. Sequenced playback mixes into the master
and WAV recording.

## Hardware

In macOS **Performance → MIDI**, select **Jog** and use the encoding
the controller sends. Learn relative CC in two's complement, binary
offset, or sign/magnitude form. A step moves the transport by 5 ms.
Open **Feedback off** and choose a named output to enable play and pad
LED state using the learned Note or CC addresses. The output menu can
send zero-velocity Note On or explicit Note Off as needed. Feedback
starts off and disables on disconnect or leaving Performance.

In Preparation, open the USB panel and choose **Find DJ Link devices…**.
Wavebox listens briefly for IPv4 device announcements and lists the
reported names and addresses. A separate feature is needed to browse
Wavebox from a player or send tracks. For the RX3, check discovery on
its supported USB-B connection. The Ethernet packet format comes from
the [DJ Link Ecosystem Analysis](https://djl-analysis.deepsymmetry.org/djl-analysis/startup.html).
The listed RX3 connection comes from the [official connection table](https://rekordbox.com/en/support/faq/connecting-to-dj-units/).

### Link Export acceptance

Capture one Rekordbox browse and load of a synthetic fixture over the
RX3 USB-B connection to identify which transport and messages that
model uses. Document its firmware, the host OS, how the host interface
appears, and the messages for listing a playlist, loading a track, and
disconnecting. Compare with a supported Ethernet player on a separate
fixture when available.

Use fixture-only protocol transcripts for automated playback of the
requests. The host should serve an explicitly selected catalog snapshot,
with stable track IDs and file access limited to its published media.
Verify that the player lists the three fixture tracks, loads a track with
its waveform and marks, and stops seeing the library when the session
ends. Published DeviceSQL and NFS captures describe a route used by
some players. The OpenProLink simulator can exercise its CDJ-style
client independently of the first physical RX3 run.
[DeviceSQL and NFS captures](https://github.com/Deep-Symmetry/dysentery/issues/5) · [OpenProLink simulator](https://github.com/Cd1s/OpenProLink#simulator)

## Verification

- The macOS desktop filtered the full catalog around a pinned 120 BPM
  track and returned both other fixture tracks within five percent.
  Back restored the original playlist.
- With both decks empty, the macOS desktop recorded a hit with the Élan
  pad, saved it to slot 1, and played the pattern. The master meter
  showed the sequenced signal, and the catalog retained the saved hit
  and its 120 BPM tempo after quitting.
- The macOS desktop opened the existing Élan assignment in Bank 1,
  saved Finale to the same pad in Bank 2, and played the existing
  pattern through Bank 2. Switching to Bank 1 stopped playback
  and restored the Élan pad. The catalog retained both assignments and
  the original pattern after quitting.
- The locked workspace passed 113 headless and 229 desktop tests on
  macOS. Formatting and strict desktop Clippy passed. Opt-in hardware
  protocol checks use a disposable virtual MIDI output and a UDP
  loopback sender.
- The sampler bank build passed 115 headless and 241 desktop tests.
  Strict Clippy, formatting, and both opt-in protocol tests passed.
