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
