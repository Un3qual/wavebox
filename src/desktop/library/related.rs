use gpui::{Context, ScrollStrategy, div, prelude::*, rgb};

use crate::{MusicalKey, SmartCondition, SmartField, SmartOperator, SmartPlaylistRules};

use super::{PreviewDeck, TrackRow, TrackSource, library_row, load_collection_rows};
use crate::desktop::{ACCENT, LINE, MUTED, SELECTED, TrackId, header_button};

struct Reference {
    id: TrackId,
    title: String,
    bpm: Option<f64>,
    key: Option<MusicalKey>,
    genre: Option<String>,
}

impl Reference {
    fn candidate(track: &TrackRow, key: Option<MusicalKey>) -> Option<(Option<f64>, Option<&str>)> {
        if !matches!(track.id, TrackId::Catalog(_)) {
            return None;
        }
        let bpm = track.bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0);
        let genre = track
            .genre
            .as_deref()
            .map(str::trim)
            .filter(|genre| !genre.is_empty());
        (bpm.is_some() || key.is_some() || genre.is_some()).then_some((bpm, genre))
    }

    fn from_track(track: &TrackRow, key: Option<MusicalKey>) -> Option<Self> {
        let (bpm, genre) = Self::candidate(track, key)?;
        Some(Self {
            id: track.id,
            title: track.title.clone(),
            bpm,
            key,
            genre: genre.map(str::to_owned),
        })
    }
}

#[derive(Clone, Copy)]
enum Criterion {
    Tempo,
    Key,
    Genre,
}

pub(in crate::desktop) struct RelatedTracks {
    reference: Reference,
    tempo: bool,
    key: bool,
    genre: bool,
    tolerance: u8,
    previous: TrackSource,
    selected: Option<TrackId>,
}

impl RelatedTracks {
    fn new(reference: Reference, previous: TrackSource, selected: Option<TrackId>) -> Self {
        let tempo = reference.bpm.is_some();
        let key = reference.key.is_some();
        Self {
            reference,
            tempo,
            key,
            genre: !tempo && !key,
            tolerance: 5,
            previous,
            selected,
        }
    }

    pub(in crate::desktop) fn reference_id(&self) -> TrackId {
        self.reference.id
    }

    pub(super) fn remap_reference(&mut self, merged: &[TrackId], canonical: i64) {
        if merged.contains(&self.reference.id) {
            self.reference.id = TrackId::Catalog(canonical);
        }
        if self.selected.is_some_and(|id| merged.contains(&id)) {
            self.selected = Some(TrackId::Catalog(canonical));
        }
    }

    pub(in crate::desktop) fn rules(&self) -> SmartPlaylistRules {
        let mut conditions = Vec::new();
        if self.tempo
            && let Some(bpm) = self.reference.bpm
        {
            let difference = bpm * (f64::from(self.tolerance) / 100.0);
            let min = bpm - difference;
            let max = (bpm + difference).min(f64::MAX);
            conditions.push(SmartCondition {
                end: Some(max.to_string()),
                ..SmartCondition::new(SmartField::Bpm, SmartOperator::Between, min.to_string())
            });
        }
        if self.key
            && let Some(key) = self.reference.key
        {
            conditions.push(SmartCondition::new(
                SmartField::Key,
                SmartOperator::CompatibleWith,
                key.to_string(),
            ));
        }
        if self.genre
            && let Some(genre) = &self.reference.genre
        {
            conditions.push(SmartCondition::new(
                SmartField::Genre,
                SmartOperator::Is,
                genre,
            ));
        }
        SmartPlaylistRules {
            conditions,
            ..Default::default()
        }
    }

    fn set_reference(&mut self, reference: Reference) {
        self.tempo &= reference.bpm.is_some();
        self.key &= reference.key.is_some();
        self.genre &= reference.genre.is_some();
        if !self.tempo && !self.key && !self.genre {
            self.tempo = reference.bpm.is_some();
            self.key = reference.key.is_some();
            self.genre = !self.tempo && !self.key;
        }
        self.reference = reference;
    }

    fn enabled(&self, criterion: Criterion) -> bool {
        match criterion {
            Criterion::Tempo => self.tempo,
            Criterion::Key => self.key,
            Criterion::Genre => self.genre,
        }
    }

    fn available(&self, criterion: Criterion) -> bool {
        match criterion {
            Criterion::Tempo => self.reference.bpm.is_some(),
            Criterion::Key => self.reference.key.is_some(),
            Criterion::Genre => self.reference.genre.is_some(),
        }
    }

    fn toggle(&mut self, criterion: Criterion) {
        let count = [self.tempo, self.key, self.genre]
            .into_iter()
            .filter(|&enabled| enabled)
            .count();
        if self.available(criterion) && (count > 1 || !self.enabled(criterion)) {
            let enabled = match criterion {
                Criterion::Tempo => &mut self.tempo,
                Criterion::Key => &mut self.key,
                Criterion::Genre => &mut self.genre,
            };
            *enabled = !*enabled;
        }
    }
}

impl PreviewDeck {
    fn related_reference_input(&self, loaded: bool) -> Option<(&TrackRow, Option<MusicalKey>)> {
        if !loaded {
            let track = self.browser.tracks.get(self.browser.selected?)?;
            Some((track, track.key))
        } else if self.performance.active {
            let loaded = self.performance.selected_deck_track()?;
            Some((loaded, self.performance.harmonic_reference()))
        } else {
            let loaded = &self.loaded.as_ref()?.track;
            Some((loaded, loaded.key))
        }
    }

    fn related_reference(&self, loaded: bool) -> Option<Reference> {
        let (track, key) = self.related_reference_input(loaded)?;
        Reference::from_track(track, key)
    }

    pub(super) fn related_tracks_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        library_row(("related-tracks", 0), "Related Tracks".into())
            .when(self.library.source == TrackSource::Related, |row| {
                row.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
            })
            .on_click(cx.listener(|deck, _, window, cx| {
                deck.open_related_tracks(cx);
                deck.table_focus.focus(window);
            }))
    }

    fn open_related_tracks(&mut self, cx: &mut Context<Self>) {
        if self.library.busy || self.library.source == TrackSource::Related {
            return;
        }
        let Some(reference) = self
            .related_reference(true)
            .or_else(|| self.related_reference(false))
        else {
            self.library.message =
                Some("Load or select a catalog track with BPM, key, or genre".into());
            cx.notify();
            return;
        };
        let related = RelatedTracks::new(
            reference,
            self.library.source,
            self.selected_track().map(|track| track.id),
        );
        let catalog = self.library.path.clone();
        self.library.busy = true;
        self.library.message = Some("Reading related tracks…".into());
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { load_collection_rows(&catalog) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                match result {
                    Ok(tracks) => {
                        deck.library.open(TrackSource::Related);
                        deck.library.related = Some(related);
                        deck.replace_tracks("Related Tracks".into(), tracks, cx);
                    }
                    Err(error) => {
                        deck.library.message =
                            Some(format!("Could not read related tracks: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn return_from_related_tracks(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        let Some(related) = self.library.related_tracks() else {
            return;
        };
        let previous = related.previous;
        self.library.restore_related_selection = related.selected.map(|id| (previous, id));
        match previous {
            TrackSource::Playlist(id)
                if self
                    .library
                    .playlists
                    .iter()
                    .any(|playlist| playlist.id == id) =>
            {
                self.open_playlist(id, cx)
            }
            TrackSource::Fixture => {
                self.library.open(TrackSource::Fixture);
                self.replace_tracks(
                    "Fixture tracks".into(),
                    crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture).into(),
                    cx,
                );
            }
            _ => self.open_all_tracks(cx),
        }
    }

    fn use_related_reference(&mut self, loaded: bool, cx: &mut Context<Self>) {
        let Some(reference) = self.related_reference(loaded) else {
            return;
        };
        if let Some(related) = &mut self.library.related {
            related.set_reference(reference);
        }
        self.refresh_related_tracks(cx);
    }

    fn refresh_related_tracks(&mut self, cx: &mut Context<Self>) {
        if let Some(related) = self.library.related_tracks() {
            self.browser
                .filter_related(related.reference_id(), related.rules());
            if let Some(row) = self.browser.selected_visible() {
                self.scroll.scroll_to_item(row, ScrollStrategy::Top);
            }
        }
        cx.notify();
    }

    pub(in crate::desktop) fn related_track_controls(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_1()
            .text_xs()
            .border_b_1()
            .border_color(rgb(LINE));
        let Some(related) = self.library.related_tracks() else {
            return panel;
        };
        let reference = &related.reference;
        let mut label = format!("Reference · {}", reference.title);
        if let Some(bpm) = reference.bpm {
            label.push_str(&format!(" · {bpm:.1} BPM"));
        }
        if let Some(key) = reference.key {
            label.push_str(&format!(" · {key}"));
        }
        let choices = [
            ("related-tempo", "Tempo", Criterion::Tempo),
            ("related-key", "Compatible key", Criterion::Key),
            ("related-genre", "Same genre", Criterion::Genre),
        ];
        panel
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .children(
                        [
                            ("related-use-deck", "Use deck", true),
                            ("related-use-selected", "Use selected", false),
                        ]
                        .into_iter()
                        .map(|(id, label, loaded)| {
                            let enabled =
                                self.related_reference_input(loaded)
                                    .is_some_and(|(track, key)| {
                                        Reference::candidate(track, key).is_some()
                                    });
                            header_button(id, label)
                                .h_6()
                                .px_2()
                                .when(!enabled, |button| button.text_color(rgb(MUTED)))
                                .when(enabled, |button| {
                                    button.on_click(cx.listener(move |deck, _, _, cx| {
                                        deck.use_related_reference(loaded, cx)
                                    }))
                                })
                        }),
                    )
                    .child(header_button("related-back", "Back").h_6().px_2().on_click(
                        cx.listener(|deck, _, window, cx| {
                            deck.return_from_related_tracks(cx);
                            deck.table_focus.focus(window);
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .children(
                        choices
                            .into_iter()
                            .filter(|&(_, _, criterion)| related.available(criterion))
                            .map(|(id, label, criterion)| {
                                header_button(id, label)
                                    .h_6()
                                    .px_2()
                                    .when(related.enabled(criterion), |button| {
                                        button.bg(rgb(SELECTED))
                                    })
                                    .on_click(cx.listener(move |deck, _, _, cx| {
                                        if let Some(related) = &mut deck.library.related {
                                            related.toggle(criterion);
                                        }
                                        deck.refresh_related_tracks(cx);
                                    }))
                            }),
                    )
                    .when(related.tempo, |row| {
                        row.children([3, 5, 10].into_iter().map(|tolerance| {
                            header_button(
                                ("related-bpm-window", usize::from(tolerance)),
                                format!("±{tolerance}%"),
                            )
                            .h_6()
                            .px_2()
                            .when(related.tolerance == tolerance, |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(
                                move |deck, _, _, cx| {
                                    if let Some(related) = &mut deck.library.related {
                                        related.tolerance = tolerance;
                                    }
                                    deck.refresh_related_tracks(cx);
                                },
                            ))
                        }))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn related_reference_uses_available_criteria_and_keeps_a_visible_rule() {
        let mut track = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[0]);
        track.id = TrackId::Catalog(12);
        track.bpm = Some(120.0);
        track.genre = Some(" House ".into());
        let key = MusicalKey::parse_camelot("8A");
        let reference = Reference::from_track(&track, key).unwrap();
        let mut related = RelatedTracks::new(reference, TrackSource::AllTracks, None);
        let rules = related.rules().conditions;
        assert_eq!(rules.len(), 2);
        assert_eq!(
            (rules[0].value.as_str(), rules[0].end.as_deref()),
            ("114", Some("126"))
        );
        assert_eq!(
            rules[1],
            SmartCondition::new(SmartField::Key, SmartOperator::CompatibleWith, "8A")
        );

        track.bpm = None;
        related.set_reference(Reference::from_track(&track, None).unwrap());
        related.toggle(Criterion::Genre);
        assert_eq!(
            related.rules().conditions,
            [SmartCondition::new(
                SmartField::Genre,
                SmartOperator::Is,
                "House"
            )]
        );
    }
}
