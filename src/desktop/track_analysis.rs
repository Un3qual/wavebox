use std::{
    fs::File,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use beat_grid::neural::BeatModel;
use rodio::{Decoder, Source};

use crate::catalog::check_analysis_lock;
use crate::{
    GridAnchor, PreparationEdit, TrackPreparation, catalog_track_preparation,
    save_track_preparation,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(super) fn analyze_track(
    catalog: &Path,
    id: i64,
    media: &Path,
    model: Option<&mut BeatModel>,
    cancel: &AtomicBool,
) -> Result<(TrackPreparation, bool)> {
    let preparation = catalog_track_preparation(catalog, id)?;
    check_analysis_lock(preparation.analysis_locked)?;
    if !preparation.grid.is_empty() {
        return Err("This track already has a beatgrid.".into());
    }
    let file = File::open(media)?;
    let initial = file.metadata()?;
    let handle = same_file::Handle::from_file(file.try_clone()?)?;
    let decoder = Decoder::try_from(file)?;
    let channels = usize::from(decoder.channels().get());
    let rate = decoder.sample_rate().get();
    let samples = decoder.take_while(|_| !cancel.load(Ordering::Relaxed));
    let estimate = if let Some(model) = model {
        model
            .detect(samples, channels, rate)
            .map_err(|error| format!("{error:#}"))?
    } else {
        beat_grid::detect_pulse(samples, channels, rate)?
    };
    if cancel.load(Ordering::Relaxed) {
        return Err("Analysis cancelled".into());
    }
    let current = std::fs::metadata(media)?;
    if initial.len() != current.len()
        || initial.modified()? != current.modified()?
        || same_file::Handle::from_path(media)? != handle
    {
        return Err("Audio changed while it was being analyzed".into());
    }
    let anchor = GridAnchor {
        start_us: (estimate.grid.first_beat * 1_000_000.0).round() as i64,
        bpm: estimate.grid.bpm,
        meter: "4/4".into(),
        beat: 1,
    };
    let preparation = save_track_preparation(
        catalog,
        id,
        PreparationEdit::DetectedGrid {
            media,
            anchor: &anchor,
        },
    )?;
    Ok((preparation, estimate.bar_aligned))
}
