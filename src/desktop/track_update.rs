use std::{collections::HashMap, path::Path, sync::Arc};

use gpui::{Context, ScrollStrategy, Task};

use super::{
    LoadedTrack, Media, MusicalKey, PreviewAudio, PreviewDeck, SortColumn, TrackId,
    TrackPreparation, TrackRow, Transport,
};

pub(super) enum TrackUpdate<'a> {
    Metadata(&'a HashMap<i64, TrackRow>),
    Key(TrackId, MusicalKey),
    Preparation(TrackId, &'a Arc<TrackPreparation>),
}

impl TrackUpdate<'_> {
    pub(super) fn apply_row(&self, row: &mut TrackRow) -> bool {
        match *self {
            Self::Metadata(rows) => {
                let TrackId::Catalog(id) = row.id else {
                    return false;
                };
                let Some(current) = rows.get(&id) else {
                    return false;
                };
                row.update_metadata_from(current);
                true
            }
            Self::Key(id, key) if row.id == id && row.key != Some(key) => {
                row.key = Some(key);
                true
            }
            Self::Preparation(id @ TrackId::Catalog(_), preparation) if row.id == id => {
                let bpm = effective_bpm(row, preparation);
                let changed = row.bpm != bpm;
                row.bpm = bpm;
                changed
            }
            _ => false,
        }
    }

    pub(super) fn column(&self) -> Option<SortColumn> {
        match self {
            Self::Metadata(_) => None,
            Self::Key(..) => Some(SortColumn::Key),
            Self::Preparation(..) => Some(SortColumn::Bpm),
        }
    }
}

fn effective_bpm(track: &TrackRow, preparation: &TrackPreparation) -> Option<f64> {
    preparation
        .grid
        .first()
        .map(|anchor| anchor.bpm)
        .or(track.source_bpm)
}

pub(super) fn sorted_preparation(mut preparation: TrackPreparation) -> Arc<TrackPreparation> {
    preparation.grid.sort_by_key(|anchor| anchor.start_us);
    Arc::new(preparation)
}

pub(super) struct LocalTrackLoad {
    pub(super) track: TrackRow,
    pub(super) audio: crate::catalog::Result<PreviewAudio>,
    pub(super) preparation: crate::catalog::Result<Option<TrackPreparation>>,
}

impl TrackRow {
    pub(super) fn decode_audio(&self) -> crate::catalog::Result<PreviewAudio> {
        match &self.media {
            Media::Local(path) => PreviewAudio::from_file(path),
            _ => Err(format!("{} has no available local audio", self.title).into()),
        }
    }
}

pub(super) fn decode_local_track(
    catalog: &Path,
    track: TrackRow,
) -> Result<LocalTrackLoad, String> {
    let Media::Local(_) = &track.media else {
        return Err(format!("{} has no available local audio", track.title));
    };
    let audio = track.decode_audio();
    // Separate errors so a preparation edit saved during decoding can supply the current data.
    let preparation = match track.id {
        TrackId::Catalog(id) if audio.is_ok() => {
            crate::catalog_track_preparation(catalog, id).map(Some)
        }
        _ => Ok(None),
    };
    Ok(LocalTrackLoad {
        track,
        audio,
        preparation,
    })
}

pub(super) struct PendingLoad {
    _task: Task<()>,
    pub(super) id: TrackId,
    key: Option<MusicalKey>,
    metadata: Option<TrackRow>,
    preparation: Option<Arc<TrackPreparation>>,
}

impl PendingLoad {
    pub(super) fn spawn<T: Send + 'static>(
        cx: &mut Context<PreviewDeck>,
        id: TrackId,
        read: impl FnOnce() -> T + Send + 'static,
        slot: impl FnOnce(&mut PreviewDeck) -> Option<&mut Option<Self>> + 'static,
        finish: impl FnOnce(&mut PreviewDeck, Self, T, &mut Context<PreviewDeck>) + 'static,
    ) -> Self {
        let task = cx.spawn(async move |view, cx| {
            let result = cx.background_executor().spawn(async move { read() }).await;
            let _ = view.update(cx, |deck, cx| {
                if let Some(pending) =
                    slot(deck).and_then(|slot| slot.take_if(|pending| pending.id == id))
                {
                    finish(deck, pending, result, cx);
                    cx.notify();
                }
            });
        });
        Self::new(task, id)
    }

    pub(super) fn new(task: Task<()>, id: TrackId) -> Self {
        Self {
            _task: task,
            id,
            key: None,
            metadata: None,
            preparation: None,
        }
    }

    pub(super) fn apply_update(&mut self, update: &TrackUpdate<'_>) {
        match *update {
            TrackUpdate::Metadata(rows) => {
                if let TrackId::Catalog(id) = self.id
                    && let Some(row) = rows.get(&id)
                {
                    self.metadata = Some(row.clone());
                }
            }
            TrackUpdate::Key(id, key) if self.id == id => self.key = Some(key),
            TrackUpdate::Preparation(id, preparation) if self.id == id => {
                self.preparation = Some(preparation.clone());
            }
            _ => {}
        }
    }

    pub(super) fn finish(
        self,
        decoded: Result<LocalTrackLoad, String>,
    ) -> Result<LoadedTrack, String> {
        let LocalTrackLoad {
            mut track,
            audio,
            preparation,
        } = decoded?;
        if let Some(key) = self.key {
            track.key = Some(key);
        }
        if let Some(metadata) = &self.metadata {
            track.update_metadata_from(metadata);
        }
        let audio = audio.map_err(|error| format!("Could not decode {}: {error}", track.title))?;
        let preparation = match self.preparation {
            Some(preparation) => Some(preparation),
            None => preparation
                .map_err(|error| format!("Could not read preparation: {error}"))?
                .map(sorted_preparation),
        };
        Ok(LoadedTrack {
            track,
            audio,
            preparation,
        })
    }
}

impl LoadedTrack {
    pub(super) fn apply_update(
        &mut self,
        update: &TrackUpdate<'_>,
        transport: &mut Transport,
    ) -> bool {
        if let TrackUpdate::Preparation(id, preparation) = *update
            && self.track.id == id
        {
            let bpm_changed = update.apply_row(&mut self.track);
            let grid_changed = self
                .preparation
                .as_ref()
                .is_none_or(|old| old.grid != preparation.grid);
            if grid_changed || bpm_changed {
                transport.set_echo_preparation(Some(preparation.clone()), self.track.bpm);
            }
            let click = transport.metronome_level();
            if grid_changed && click != 0 {
                transport.set_metronome(click, &preparation.grid);
            }
            if self
                .preparation
                .as_ref()
                .is_none_or(|old| old.censor_regions != preparation.censor_regions)
            {
                transport.set_censor_regions(&self.audio, &preparation.censor_regions);
            }
            self.preparation = Some(preparation.clone());
            return grid_changed;
        }
        update.apply_row(&mut self.track);
        false
    }

    pub(super) fn install_preparation(&mut self, transport: &mut Transport) {
        if let Some(preparation) = self.preparation.take() {
            if !matches!(self.track.id, TrackId::Catalog(_)) {
                self.track.bpm = effective_bpm(&self.track, &preparation);
            }
            self.apply_update(
                &TrackUpdate::Preparation(self.track.id, &preparation),
                transport,
            );
        } else {
            transport.set_echo_preparation(None, self.track.bpm);
        }
    }
}

impl super::DeckState {
    pub(super) fn apply_update(&mut self, update: &TrackUpdate<'_>) -> bool {
        if let Some(pending) = &mut self.load {
            pending.apply_update(update);
        }
        self.loaded
            .as_mut()
            .is_some_and(|loaded| loaded.apply_update(update, &mut self.transport))
    }
}

impl PreviewDeck {
    pub(super) fn publish_track_update(&mut self, update: TrackUpdate<'_>, cx: &mut Context<Self>) {
        self.preview.apply_update(&update);
        self.performance.apply_track_update(&update);
        self.apply_split_track_update(&update, cx);
        if self.browser.apply_track_update(&update) && matches!(update, TrackUpdate::Metadata(_)) {
            self.refresh_collection_categories();
            if let Some(position) = self.browser.selected_visible() {
                self.scroll.scroll_to_item(position, ScrollStrategy::Center);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::Browser;

    #[test]
    fn a_track_update_reaches_each_browser_occurrence_and_pending_load() {
        let id = TrackId::Catalog(7);
        let mut track = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[0]);
        track.id = id;
        track.source_bpm = Some(118.0);

        let mut main = Browser::default();
        main.replace(vec![track.clone(), track.clone()]);
        let mut split = Browser::default();
        split.replace_smart(
            vec![track.clone()],
            crate::SmartPlaylistRules {
                min_bpm: Some(120.0),
                ..Default::default()
            },
        );
        let mut pending = PendingLoad::new(Task::ready(()), id);
        let mut edited = track.clone();
        edited.title = "Renamed".into();
        let metadata = HashMap::from([(7, edited)]);
        let preparation = sorted_preparation(TrackPreparation {
            grid: vec![crate::GridAnchor {
                start_us: 0,
                bpm: 122.0,
                meter: "4/4".into(),
                beat: 1,
            }],
            ..Default::default()
        });
        let key = MusicalKey::from_code(1).unwrap();
        for update in [
            TrackUpdate::Metadata(&metadata),
            TrackUpdate::Key(id, key),
            TrackUpdate::Preparation(id, &preparation),
        ] {
            main.apply_track_update(&update);
            split.apply_track_update(&update);
            pending.apply_update(&update);
        }
        assert_eq!(split.matches, [0]);
        for row in main.tracks.iter().chain(&split.tracks) {
            assert_eq!(row.bpm, Some(122.0));
            assert_eq!(row.key, Some(key));
            assert_eq!(row.title, "Renamed");
        }
        let decoded = LocalTrackLoad {
            track,
            audio: Ok(PreviewAudio::fixture(110)),
            preparation: Err("Preparation changed while loading".into()),
        };
        let loaded = pending.finish(Ok(decoded)).unwrap();
        assert_eq!(loaded.track.title, "Renamed");
        assert_eq!(loaded.track.key, Some(key));
        assert_eq!(loaded.preparation, Some(preparation));
    }
}
