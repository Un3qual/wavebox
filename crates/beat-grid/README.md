# beat-grid

`fit_grid` takes beat and optional downbeat timestamps. It adapts AutoLight's
constant-grid fitter from `crates/autolight-analysis/src/beat_detection/grid_fit.rs`
at `8c692cd`. The fitted phase, tempo, timing residual and bar-alignment flag
travel without audio, model, catalog, or GUI dependencies. AutoLight can call
it with its existing model events and continue using its own timeline type.

`detect_pulse` is a lightweight offline PCM frontend for Wavebox. It looks for
steady bass or broadband pulses. It estimates a constant grid and leaves bar
alignment to the DJ. The neural model and audio-loading pipeline stay with
the app using them.

## Model-based downbeats

The optional `neural` feature accepts the same pinned Beat This! `final0`
ONNX pair used by AutoLight. `neural::BeatModel::load` validates both files
before inference. The model instance can analyze a batch on a bounded CPU pool
and returns the same `Estimate` as `fit_grid`. The files are supplied by the
caller. Wavebox asks for their folder when the DJ selects **BPM + downbeats…**.

The [mel model](https://raw.githubusercontent.com/danigb/beat-this-rs/1ae768e78f1ad83b0ed3886241dc29ffde853c40/models/mel_spectrogram.onnx)
and [full beat model](https://github.com/danigb/beat-this-rs/releases/download/model-large/beat_this.onnx)
are also available upstream. Keep the [upstream license](https://github.com/CPJKU/beat_this/blob/main/LICENSE)
with any redistributed weights.
