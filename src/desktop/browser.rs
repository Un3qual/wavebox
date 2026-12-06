mod columns;

use std::{cmp::Reverse, collections::BTreeSet};

use serde::{Deserialize, Serialize};

use super::{TrackId, TrackRow, library::Category};
use crate::{
    MusicalKey, SmartField, SmartMatchMode, SmartPlaylistRules, catalog::TrackFilterValues,
};
pub(super) use columns::{TableColumns, TableDensity};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SortColumn {
    Title,
    Artist,
    Album,
    Genre,
    Rating,
    Key,
    Bpm,
    DateAdded,
    Comment,
}

impl SortColumn {
    pub const FIXED: [(Self, f32); 6] = [
        (Self::Genre, 86.0),
        (Self::Rating, 55.0),
        (Self::Key, 42.0),
        (Self::Bpm, 48.0),
        (Self::DateAdded, 98.0),
        (Self::Comment, 138.0),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Artist => "Artist",
            Self::Album => "Album",
            Self::Genre => "Genre",
            Self::Rating => "Rating",
            Self::Key => "Key",
            Self::Bpm => "BPM",
            Self::DateAdded => "Date added",
            Self::Comment => "Comments",
        }
    }

    pub fn text(self, track: &TrackRow) -> String {
        match self {
            Self::Title => track.title.clone(),
            Self::Artist => track.artist.clone().unwrap_or_default(),
            Self::Album => track.album.clone().unwrap_or_default(),
            Self::Genre => track.genre.clone().unwrap_or_default(),
            Self::Rating => track
                .rating
                .map(|stars| format!("{stars} ★"))
                .unwrap_or_default(),
            Self::Key => track.key.map(|key| key.to_string()).unwrap_or_default(),
            Self::Bpm => track.bpm.map(|bpm| format!("{bpm:.2}")).unwrap_or_default(),
            Self::DateAdded => track.date_added.clone().unwrap_or_default(),
            Self::Comment => track.comment.clone().unwrap_or_default(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum SelectGesture {
    Single,
    Toggle,
    Range,
}

#[derive(Default)]
pub(super) struct Browser {
    filters: SmartPlaylistRules,
    my_tags: BTreeSet<String>,
    my_tag_mode: SmartMatchMode,
    sort: Option<(SortColumn, bool)>,
    smart_rules: Option<SmartPlaylistRules>,
    related_reference: Option<TrackId>,
    saved_related: Option<BTreeSet<TrackId>>,
    related_scope: Option<BTreeSet<TrackId>>,
    related_rank: Option<super::library::RelatedRank>,
    category: Option<(Category, String)>,
    track_count: usize,
    pub tracks: Vec<TrackRow>,
    pub matches: Vec<usize>,
    visible_positions: Vec<Option<usize>>,
    pub selected: Option<usize>,
    selection: BTreeSet<usize>,
    anchor: Option<usize>,
    pub generation: u64,
    last_click: Option<usize>,
}

impl Browser {
    pub(super) fn apply_track_update(
        &mut self,
        update: &super::track_update::TrackUpdate<'_>,
    ) -> bool {
        let mut changed = false;
        for row in &mut self.tracks {
            changed |= update.apply_row(row);
        }
        if changed {
            if let Some(column) = update.column() {
                self.refresh_metadata(column);
            } else {
                self.refresh();
            }
        }
        changed
    }

    pub(super) fn open_rows(&mut self, rows: super::BrowseRows) {
        if let Some(rules) = rows.rules {
            self.replace_smart(rows.rows, rules);
        } else {
            self.replace(rows.rows);
        }
    }

    pub(super) fn reload_rows(&mut self, rows: super::BrowseRows) {
        let previous = self.selected;
        let selected: Vec<_> = self
            .selected_positions()
            .map(|index| (index, self.tracks[index].id))
            .collect();
        if self.related_reference.is_none() {
            self.smart_rules = rows.rules;
        }
        self.replace_rows(rows.rows);
        if selected.is_empty() {
            return;
        }
        // Reserve entries at their old row before looking for another occurrence of a repeated track.
        let unchanged =
            |index, id| self.visible_position(index).is_some() && self.tracks[index].id == id;
        let mut restored: BTreeSet<_> = selected
            .iter()
            .filter_map(|&(index, id)| unchanged(index, id).then_some(index))
            .collect();
        let mut primary = None;
        for (index, id) in selected {
            let row = if unchanged(index, id) {
                Some(index)
            } else {
                self.matches
                    .iter()
                    .copied()
                    .find(|row| !restored.contains(row) && self.tracks[*row].id == id)
            };
            if let Some(row) = row {
                restored.insert(row);
                if Some(index) == previous {
                    primary = Some(row);
                }
            }
        }
        if !restored.is_empty() {
            self.select_positions(&restored.into_iter().collect::<Vec<_>>());
            if let Some(primary) = primary {
                self.select_for_command(primary, self.generation);
            }
        }
    }

    pub fn replace(&mut self, tracks: Vec<TrackRow>) {
        self.category = None;
        self.smart_rules = None;
        self.related_reference = None;
        self.saved_related = None;
        self.related_scope = None;
        self.related_rank = None;
        self.replace_rows(tracks);
    }

    pub fn replace_smart(&mut self, tracks: Vec<TrackRow>, rules: SmartPlaylistRules) {
        self.category = None;
        self.smart_rules = Some(rules);
        self.related_reference = None;
        self.saved_related = None;
        self.related_scope = None;
        self.related_rank = None;
        self.filters = SmartPlaylistRules::default();
        self.replace_rows(tracks);
    }

    pub fn replace_related(
        &mut self,
        tracks: Vec<TrackRow>,
        id: TrackId,
        rules: SmartPlaylistRules,
        saved: Option<BTreeSet<TrackId>>,
        scope: Option<BTreeSet<TrackId>>,
        rank: Option<super::library::RelatedRank>,
    ) {
        self.category = None;
        self.smart_rules = Some(rules);
        self.related_reference = Some(id);
        self.saved_related = saved;
        self.related_scope = scope;
        self.related_rank = rank;
        self.replace_rows(tracks);
    }

    pub fn filter_related(
        &mut self,
        id: TrackId,
        rules: SmartPlaylistRules,
        saved: Option<BTreeSet<TrackId>>,
        scope: Option<BTreeSet<TrackId>>,
        rank: Option<super::library::RelatedRank>,
    ) {
        self.smart_rules = Some(rules);
        self.related_reference = Some(id);
        self.saved_related = saved;
        self.related_scope = scope;
        self.related_rank = rank;
        self.refresh();
    }

    pub fn track_count(&self) -> usize {
        self.track_count
    }

    pub fn browse_category(&mut self, category: Option<(Category, String)>) {
        if self.category != category {
            self.category = category;
            self.refresh();
        }
    }

    pub fn row_number(&self, index: usize) -> usize {
        if self.smart_rules.is_some() {
            self.visible_position(index).unwrap_or(index) + 1
        } else {
            index + 1
        }
    }

    pub(super) fn replace_rows(&mut self, tracks: Vec<TrackRow>) {
        self.tracks = tracks;
        self.selected = None;
        self.selection.clear();
        self.anchor = None;
        self.refresh();
    }

    pub fn filter(&mut self, query: &str) -> bool {
        if self.filters.query == query {
            return false;
        }
        self.filters.query = query.to_owned();
        self.refresh();
        true
    }

    pub fn filter_my_tags(&mut self, tags: BTreeSet<String>, mode: SmartMatchMode) {
        if self.my_tags != tags || self.my_tag_mode != mode {
            self.my_tags = tags;
            self.my_tag_mode = mode;
            self.refresh();
        }
    }

    fn matches_my_tags(&self, track: &TrackRow) -> bool {
        if self.my_tags.is_empty() {
            return true;
        }
        match self.my_tag_mode {
            SmartMatchMode::All => self.my_tags.iter().all(|tag| track.my_tags.contains(tag)),
            SmartMatchMode::Any => track.my_tags.iter().any(|tag| self.my_tags.contains(tag)),
        }
    }

    pub fn filter_harmonic(&mut self, key: Option<MusicalKey>) -> bool {
        let code = key.map(MusicalKey::code);
        if self.filters.key_code == code {
            return false;
        }
        self.filters.key_code = code;
        self.refresh();
        true
    }

    pub fn filter_fields(&mut self, mut filters: SmartPlaylistRules) -> bool {
        filters.query = self.filters.query.clone();
        if self.filters == filters {
            return false;
        }
        self.filters = filters;
        self.refresh();
        true
    }

    #[cfg(test)]
    fn filter_bpm(&mut self, min: Option<f64>, max: Option<f64>) -> bool {
        self.filter_fields(SmartPlaylistRules {
            min_bpm: min,
            max_bpm: max,
            ..self.filters.clone()
        })
    }

    pub fn sort(&mut self, column: Option<SortColumn>) {
        let sort = column.map(|column| (column, self.sort == Some((column, false))));
        if self.sort != sort {
            self.sort = sort;
            self.refresh();
        }
    }

    pub fn sort_column(&self) -> Option<SortColumn> {
        self.sort.map(|(column, _)| column)
    }

    pub fn sort_arrow(&self, column: SortColumn) -> &'static str {
        match self.sort {
            Some((sorted, false)) if sorted == column => " ↑",
            Some((sorted, true)) if sorted == column => " ↓",
            _ => "",
        }
    }

    pub(super) fn visible_position(&self, index: usize) -> Option<usize> {
        self.visible_positions.get(index).copied().flatten()
    }

    pub(super) fn selected_track(&self) -> Option<&TrackRow> {
        self.tracks.get(self.selected?)
    }

    pub fn selected_visible(&self) -> Option<usize> {
        self.selected.and_then(|row| self.visible_position(row))
    }

    pub fn refresh_metadata(&mut self, column: SortColumn) {
        let filtered = std::iter::once(&self.filters)
            .chain(self.smart_rules.as_ref())
            .any(|rules| {
                let field = match column {
                    SortColumn::Bpm if rules.min_bpm.is_some() || rules.max_bpm.is_some() => {
                        return true;
                    }
                    SortColumn::Bpm => SmartField::Bpm,
                    SortColumn::Key if rules.key_code.is_some() => return true,
                    SortColumn::Key => SmartField::Key,
                    _ => return false,
                };
                rules
                    .conditions
                    .iter()
                    .any(|condition| condition.field == field)
            });
        if filtered
            || self.sort.is_some_and(|(sorted, _)| sorted == column)
            || (self.related_rank.is_some() && matches!(column, SortColumn::Bpm | SortColumn::Key))
        {
            self.refresh();
        }
    }

    pub(super) fn refresh(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.last_click = None;
        let quick = self.filters.matcher();
        let smart = self.smart_rules.as_ref().map(SmartPlaylistRules::matcher);
        let mut track_count = 0;
        self.matches = self
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(index, track)| {
                if Some(track.id) == self.related_reference
                    || self
                        .saved_related
                        .as_ref()
                        .is_some_and(|matches| !matches.contains(&track.id))
                    || self
                        .related_scope
                        .as_ref()
                        .is_some_and(|scope| !scope.contains(&track.id))
                    || self.category.as_ref().is_some_and(|(category, key)| {
                        category.value(track).is_none_or(|name| {
                            !name.eq_ignore_ascii_case(key) && name.to_lowercase() != *key
                        })
                    })
                {
                    return None;
                }
                let values = TrackFilterValues {
                    title: &track.title,
                    artist: track.artist.as_deref(),
                    album: track.album.as_deref(),
                    genre: track.genre.as_deref(),
                    comment: track.comment.as_deref(),
                    rating: track.rating,
                    bpm: track.bpm,
                    key: track.key,
                    date_added: track.date_added.as_deref(),
                    my_tags: &track.my_tags,
                    color: track.color,
                };
                if smart
                    .as_ref()
                    .is_some_and(|matcher| !matcher.matches(&values))
                    || self
                        .related_rank
                        .as_ref()
                        .is_some_and(|rank| rank.score(track) == 0)
                {
                    return None;
                }
                track_count += 1;
                (quick.matches(&values) && self.matches_my_tags(track)).then_some(index)
            })
            .collect();
        self.track_count = track_count;

        if let Some((column, descending)) = self.sort {
            let matches = &mut self.matches;
            let tracks = &self.tracks;
            match column {
                SortColumn::Title => sort_matches(matches, descending, |index| {
                    Some(tracks[index].title.to_lowercase())
                }),
                SortColumn::Artist => sort_matches(matches, descending, |index| {
                    tracks[index]
                        .artist
                        .as_ref()
                        .map(|artist| artist.to_lowercase())
                }),
                SortColumn::Album => sort_matches(matches, descending, |index| {
                    tracks[index]
                        .album
                        .as_ref()
                        .map(|album| album.to_lowercase())
                }),
                SortColumn::Genre => sort_matches(matches, descending, |index| {
                    tracks[index]
                        .genre
                        .as_ref()
                        .map(|genre| genre.to_lowercase())
                }),
                SortColumn::Rating => {
                    sort_matches(matches, descending, |index| tracks[index].rating)
                }
                SortColumn::DateAdded => sort_matches(matches, descending, |index| {
                    tracks[index].date_added.as_deref()
                }),
                SortColumn::Comment => sort_matches(matches, descending, |index| {
                    tracks[index]
                        .comment
                        .as_ref()
                        .map(|comment| comment.to_lowercase())
                }),
                SortColumn::Key => sort_matches(matches, descending, |index| {
                    tracks[index].key.map(|key| {
                        let (number, minor) = key.camelot();
                        (number, !minor)
                    })
                }),
                SortColumn::Bpm => sort_matches(matches, descending, |index| {
                    tracks[index]
                        .bpm
                        .filter(|bpm| bpm.is_finite() && *bpm > 0.0)
                        // Positive, finite floats have the same order as their bit patterns.
                        .map(f64::to_bits)
                }),
            }
        } else if let Some(rank) = &self.related_rank {
            self.matches
                .sort_by_cached_key(|&index| Reverse(rank.score(&self.tracks[index])));
        }

        self.visible_positions.clear();
        self.visible_positions.resize(self.tracks.len(), None);
        for (visible, &index) in self.matches.iter().enumerate() {
            self.visible_positions[index] = Some(visible);
        }
        self.selection
            .retain(|&row| self.visible_positions[row].is_some());
        if self
            .selected
            .is_none_or(|row| !self.selection.contains(&row))
        {
            self.selected = self
                .selection
                .first()
                .copied()
                .or_else(|| self.matches.first().copied());
        }
        if let Some(primary) = self.selected {
            self.selection.insert(primary);
        }
        if self
            .anchor
            .is_none_or(|row| self.visible_position(row).is_none())
        {
            self.anchor = self.selected;
        }
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selection.contains(&index)
    }

    pub fn selected_positions(&self) -> impl Iterator<Item = usize> + '_ {
        self.selection.iter().copied()
    }

    pub fn select_positions(&mut self, positions: &[usize]) {
        self.selection = positions
            .iter()
            .copied()
            .filter(|&row| self.visible_position(row).is_some())
            .collect();
        self.selected = self.selection.first().copied();
        self.anchor = self.selected;
        self.last_click = None;
    }

    pub fn move_selection(&mut self, direction: isize) -> Option<usize> {
        self.select_relative(direction, SelectGesture::Single)
    }

    pub fn extend_selection(&mut self, direction: isize) -> Option<usize> {
        self.select_relative(direction, SelectGesture::Range)
    }

    fn select_relative(&mut self, direction: isize, gesture: SelectGesture) -> Option<usize> {
        self.last_click = None;
        let last = self.matches.len().checked_sub(1)?;
        let visible = self.selected_visible().map_or(0, |position| {
            position.saturating_add_signed(direction).min(last)
        });
        self.select(self.matches[visible], gesture);
        Some(visible)
    }

    pub fn select_for_command(&mut self, index: usize, generation: u64) -> bool {
        if self.generation != generation || self.visible_position(index).is_none() {
            return false;
        }
        if self.is_selected(index) {
            self.selected = Some(index);
            self.last_click = None;
        } else {
            self.select_positions(&[index]);
        }
        true
    }

    pub fn click(
        &mut self,
        index: usize,
        generation: u64,
        click_count: usize,
        gesture: SelectGesture,
    ) -> Option<bool> {
        if self.generation != generation || self.visible_position(index).is_none() {
            return None;
        }
        let single = matches!(gesture, SelectGesture::Single);
        let load = single && click_count == 2 && self.last_click == Some(index);
        self.select(index, gesture);
        self.last_click = (single && !load).then_some(index);
        Some(load)
    }

    fn select(&mut self, index: usize, gesture: SelectGesture) {
        match gesture {
            SelectGesture::Single => self.select_positions(&[index]),
            SelectGesture::Toggle => {
                if self.selection.remove(&index) {
                    self.selected = self.selection.first().copied();
                } else {
                    self.selection.insert(index);
                    self.selected = Some(index);
                }
                self.anchor = self.selected;
            }
            SelectGesture::Range => {
                let position = self.visible_positions[index].unwrap_or_default();
                let anchor = self
                    .anchor
                    .and_then(|row| self.visible_position(row))
                    .unwrap_or(position);
                self.selection = self.matches[anchor.min(position)..=anchor.max(position)]
                    .iter()
                    .copied()
                    .collect();
                self.selected = Some(index);
                self.anchor = Some(self.matches[anchor]);
            }
        }
    }
}

fn sort_matches<T: Ord>(matches: &mut [usize], descending: bool, key: impl Fn(usize) -> Option<T>) {
    if descending {
        matches.sort_by_cached_key(|&index| {
            let key = key(index);
            (key.is_none(), key.map(Reverse))
        });
    } else {
        matches.sort_by_cached_key(|&index| {
            let key = key(index);
            (key.is_none(), key)
        });
    }
}

pub(super) fn parse_bpm_bound(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|bpm| bpm.is_finite() && *bpm > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reloading_a_playlist_preserves_selected_occurrences_and_primary_row() {
        let [track, other, _] = crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        let mut browser = Browser::default();
        browser.replace(vec![track.clone(), other.clone(), track.clone()]);
        browser.select_positions(&[0, 2]);
        browser.reload_rows(vec![other, track.clone(), track].into());
        assert_eq!(browser.selected_positions().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(browser.selected, Some(1));
    }

    #[test]
    fn collection_category_intersects_search_in_original_order_and_resets_on_playlist_change() {
        let [mut intro, mut second, mut finale] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        intro.artist = Some("Björk".into());
        second.artist = Some("Wavebox".into());
        finale.artist = Some("BJÖRK".into());
        intro.title = "Intro".into();
        second.title = "Finale remix".into();
        finale.title = "Finale".into();
        let rows = vec![intro, second, finale];
        let mut browser = Browser::default();
        browser.replace(rows.clone());
        browser.browse_category(Some((Category::Artist, "björk".into())));
        assert_eq!(browser.matches, [0, 2]);
        browser.filter("finale");
        assert_eq!(browser.matches, [2]);
        browser.replace(rows);
        assert_eq!(browser.matches, [1, 2]);
    }

    #[test]
    fn my_tag_and_or_filters_intersect_scope_and_keep_playlist_order() {
        let [mut first, mut second, mut third] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        first.title = "Early set".into();
        first.artist = Some("One".into());
        first.my_tags = vec!["Énergie".into(), "Raw".into()];
        second.title = "Later set".into();
        second.artist = Some("One".into());
        second.my_tags = vec!["Énergie".into()];
        third.title = "Later remix".into();
        third.artist = Some("Two".into());
        third.my_tags = vec!["Raw".into()];
        let mut browser = Browser::default();
        browser.replace(vec![first, second, third]);
        browser.browse_category(Some((Category::Artist, "one".into())));

        let tags = BTreeSet::from(["Énergie".into(), "Raw".into()]);
        browser.filter_my_tags(tags.clone(), crate::SmartMatchMode::All);
        assert_eq!(browser.matches, [0]);
        browser.filter_my_tags(tags, crate::SmartMatchMode::Any);
        assert_eq!(browser.matches, [0, 1]);
        browser.filter("later");
        assert_eq!(browser.matches, [1]);
        browser.filter_my_tags(BTreeSet::new(), crate::SmartMatchMode::Any);
        assert_eq!(browser.matches, [1]);
        assert_eq!(browser.track_count(), 2);
    }

    #[test]
    fn related_tracks_exclude_the_reference_and_compose_with_the_current_search() {
        let [mut reference, mut compatible, mut too_fast] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        reference.title = "Reference".into();
        reference.key = MusicalKey::parse_camelot("8A");
        compatible.title = "Compatible".into();
        compatible.key = MusicalKey::parse_camelot("9A");
        compatible.bpm = Some(126.0);
        too_fast.title = "Too fast".into();
        too_fast.key = MusicalKey::parse_camelot("9A");
        too_fast.bpm = Some(126.1);
        let id = reference.id;
        let mut browser = Browser::default();
        browser.filter("compatible");
        browser.replace_related(
            vec![reference.clone(), compatible.clone(), too_fast.clone()],
            id,
            SmartPlaylistRules {
                min_bpm: Some(114.0),
                max_bpm: Some(126.0),
                key_code: reference.key.map(MusicalKey::code),
                ..Default::default()
            },
            None,
            None,
            None,
        );
        assert_eq!(browser.matches, [1]);
        assert_eq!(browser.track_count(), 1);
        browser.filter("");
        assert_eq!(browser.matches, [1]);
        browser.filter_related(
            id,
            SmartPlaylistRules {
                max_bpm: Some(127.0),
                ..Default::default()
            },
            None,
            None,
            None,
        );
        assert_eq!(browser.matches, [1, 2]);
        browser.filter_related(
            id,
            SmartPlaylistRules::default(),
            Some(BTreeSet::from([too_fast.id])),
            None,
            None,
        );
        assert_eq!(browser.matches, [2]);
        browser.filter("compatible");
        assert!(browser.matches.is_empty());
        browser.filter("");
        browser.replace(vec![reference, compatible, too_fast]);
        assert_eq!(browser.matches, [0, 1, 2]);
    }

    #[test]
    fn filter_inputs_read_camelot_keys_and_positive_bpm() {
        for code in 0..24 {
            let key = MusicalKey::from_code(code).unwrap();
            assert_eq!(
                MusicalKey::parse_camelot(&key.to_string().to_lowercase()),
                Some(key)
            );
        }
        assert_eq!(MusicalKey::parse_camelot("13A"), None);
        assert_eq!(MusicalKey::parse_camelot("8é"), None);
        assert_eq!(parse_bpm_bound(" 128.5 "), Some(128.5));
        assert_eq!(parse_bpm_bound("-1"), None);
        assert_eq!(parse_bpm_bound("inf"), None);
        assert_eq!(parse_bpm_bound("NaN"), None);
    }

    #[test]
    fn sorting_preserves_occurrences_and_uses_visible_order_for_selection() {
        let [mut first, mut second, mut third] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        first.title = "Zebra".into();
        second.title = "alpha".into();
        third.title = "Beta".into();
        let mut browser = Browser::default();
        browser.replace(vec![first.clone(), second, first, third]);
        browser.select_positions(&[2]);
        let generation = browser.generation;
        browser.sort(Some(SortColumn::Title));
        assert_eq!(browser.matches, [1, 3, 0, 2]);
        assert_eq!(browser.selected, Some(2));
        assert_eq!(browser.click(2, generation, 2, SelectGesture::Single), None);
        assert_eq!(browser.extend_selection(-2), Some(1));
        assert_eq!(browser.selected_positions().collect::<Vec<_>>(), [0, 2, 3]);
        browser.sort(Some(SortColumn::Title));
        assert_eq!(browser.matches, [0, 2, 3, 1]);
        let generation = browser.generation;
        assert_eq!(
            browser.click(2, generation, 1, SelectGesture::Single),
            Some(false)
        );
        assert_eq!(
            browser.click(2, generation, 2, SelectGesture::Single),
            Some(true)
        );
        assert_eq!(browser.selected, Some(2));
        browser.sort(None);
        assert_eq!(browser.matches, [0, 1, 2, 3]);
    }

    #[test]
    fn bpm_and_key_sort_numerically_with_missing_values_last() {
        let [mut first, mut second, mut third] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        first.bpm = None;
        second.bpm = Some(105.0);
        second.key = MusicalKey::parse_camelot("10A");
        third.bpm = Some(99.0);
        third.key = MusicalKey::parse_camelot("2B");
        let mut browser = Browser::default();
        browser.replace(vec![first, second, third]);
        for column in [SortColumn::Bpm, SortColumn::Key] {
            browser.sort(Some(column));
            assert_eq!(browser.matches, [2, 1, 0]);
            browser.sort(Some(column));
            assert_eq!(browser.matches, [1, 2, 0]);
        }
        browser.sort(Some(SortColumn::Bpm));
        browser.tracks[1].bpm = Some(90.0);
        browser.refresh_metadata(SortColumn::Bpm);
        assert_eq!(browser.matches, [1, 2, 0]);
    }

    #[test]
    fn harmonic_filter_combines_with_text_and_tempo() {
        let [mut first, mut second, mut third] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        first.key = crate::MusicalKey::from_code(0);
        second.key = crate::MusicalKey::from_code(7);
        third.key = crate::MusicalKey::from_code(6);
        first.bpm = None;
        second.bpm = Some(128.5);
        let mut browser = Browser::default();
        browser.replace(vec![first, second, third]);
        browser.filter_harmonic(crate::MusicalKey::from_code(0));
        assert_eq!(browser.matches, [0, 1]);
        browser.filter("intro");
        assert_eq!(browser.matches, [1]);
        browser.filter_bpm(Some(128.5), Some(128.5));
        assert_eq!(browser.matches, [1]);
        browser.filter_bpm(None, Some(128.0));
        assert!(browser.matches.is_empty());
        browser.filter_bpm(None, None);
        assert_eq!(browser.matches, [1]);
        browser.filter("");
        browser.filter_bpm(Some(100.0), None);
        assert_eq!(browser.matches, [1]);
        browser.filter_harmonic(crate::MusicalKey::from_code(6));
        assert_eq!(browser.matches, [2]);
    }

    #[test]
    fn smart_playlist_membership_reacts_to_metadata_and_keeps_search_separate() {
        let [mut first, mut second, _] = crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        first.title = "Warmup".into();
        second.title = "Main set".into();
        second.bpm = Some(126.0);
        let mut browser = Browser::default();
        browser.replace_smart(
            vec![first, second],
            SmartPlaylistRules::from_conditions(
                crate::SmartMatchMode::All,
                vec![crate::SmartCondition {
                    end: Some("124".into()),
                    ..crate::SmartCondition::new(
                        SmartField::Bpm,
                        crate::SmartOperator::Between,
                        "118",
                    )
                }],
            )
            .unwrap(),
        );
        assert_eq!(browser.matches, [0]);
        browser.filter("main");
        assert_eq!(browser.track_count(), 1);
        assert!(browser.matches.is_empty());

        browser.tracks[1].bpm = Some(124.0);
        browser.refresh_metadata(SortColumn::Bpm);
        assert_eq!(browser.track_count(), 2);
        assert_eq!(browser.matches, [1]);
        browser.filter("");
        assert_eq!(browser.matches, [0, 1]);

        browser.tracks[0].bpm = Some(117.0);
        browser.refresh_metadata(SortColumn::Bpm);
        assert_eq!(browser.matches, [1]);
    }

    #[test]
    fn searches_comments_and_combines_genre_and_rating_in_live_rules() {
        let [mut first, mut second, mut third] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        first.genre = Some("House".into());
        first.comment = Some("Closing set".into());
        first.rating = Some(4);
        second.genre = Some("Techno".into());
        second.comment = Some("Closing set".into());
        second.rating = Some(5);
        third.genre = Some("Deep House".into());
        third.comment = Some("Closing set".into());

        let mut browser = Browser::default();
        browser.replace(vec![first.clone(), second.clone(), third.clone()]);
        browser.filter("closing");
        assert_eq!(browser.matches, [0, 1, 2]);
        browser.sort(Some(SortColumn::Rating));
        browser.sort(Some(SortColumn::Rating));
        assert_eq!(browser.matches, [1, 0, 2]);
        browser.sort(Some(SortColumn::Genre));
        assert_eq!(browser.matches, [2, 0, 1]);

        browser.replace_smart(
            vec![first, second, third],
            SmartPlaylistRules {
                genre: Some("HOUSE".into()),
                min_rating: Some(4),
                comment: Some("CLOSING".into()),
                ..Default::default()
            },
        );
        assert_eq!(browser.matches, [0]);
        browser.tracks[2].rating = Some(5);
        browser.refresh();
        assert_eq!(browser.matches, [2, 0]);
        browser.tracks[0].comment = Some("Opening set".into());
        browser.refresh();
        assert_eq!(browser.matches, [2]);
    }

    #[test]
    fn optional_columns_persist_per_catalog_and_sort_without_changing_the_playlist()
    -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let catalog = temp.path().join("catalog.sqlite");
        let other = temp.path().join("backup.sqlite");
        std::fs::write(&catalog, [])?;
        let mut layout = TableColumns::load(&catalog)?;
        assert!(layout.visible(SortColumn::Artist));
        assert!(!layout.visible(SortColumn::DateAdded));
        layout.toggle(SortColumn::Artist);
        layout.toggle(SortColumn::DateAdded);
        layout.toggle(SortColumn::Title);
        layout.save(&catalog)?;
        let layout = TableColumns::load(&catalog)?;
        assert!(!layout.visible(SortColumn::Artist));
        assert!(layout.visible(SortColumn::DateAdded));
        assert!(layout.visible(SortColumn::Title));
        assert!(TableColumns::load(&other)?.visible(SortColumn::Artist));

        let mut browser = Browser::default();
        let [mut first, mut second, mut third] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        first.date_added = Some("2026-09-01".into());
        second.date_added = Some("2026-08-25".into());
        first.comment = Some("late set".into());
        third.comment = Some("B2B".into());
        browser.replace(vec![first, second, third]);
        browser.sort(Some(SortColumn::DateAdded));
        assert_eq!(browser.matches, [1, 0, 2]);
        browser.sort(Some(SortColumn::Comment));
        assert_eq!(browser.matches, [2, 0, 1]);
        browser.sort(None);
        assert_eq!(browser.matches, [0, 1, 2]);
        Ok(())
    }

    #[test]
    fn search_preserves_order_and_repeated_tracks() {
        let mut browser = Browser::default();
        let first = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[0]);
        let mut second = TrackRow::fixture(crate::fixture::FIXTURE_TRACKS[1]);
        second.artist = Some("Mina".into());
        second.album = Some("Night Set".into());
        browser.replace(vec![first.clone(), second, first]);
        browser.filter("FIN");
        assert_eq!(browser.matches, [0, 2]);
        browser.filter("mina NIGHT");
        assert_eq!(browser.matches, [1]);
        assert_eq!(browser.selected, Some(1));
    }

    #[test]
    fn arrows_follow_visible_order_and_clamp() {
        let mut browser = Browser::default();
        let [first, second, third] = crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        browser.replace(vec![first.clone(), second, third, first]);
        browser.filter("fin");
        assert_eq!(browser.move_selection(1), Some(1));
        assert_eq!(browser.selected, Some(3));
        assert_eq!(browser.move_selection(1), Some(1));
        assert_eq!(browser.move_selection(-1), Some(0));
        browser.filter("no result");
        assert_eq!(browser.move_selection(1), None);
        assert_eq!(browser.selected, None);
    }

    #[test]
    fn only_a_double_click_on_the_same_current_row_loads() {
        let mut browser = Browser::default();
        browser.replace(crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture).into());
        let generation = browser.generation;
        assert_eq!(
            browser.click(0, generation, 1, SelectGesture::Single),
            Some(false)
        );
        assert_eq!(
            browser.click(1, generation, 2, SelectGesture::Single),
            Some(false)
        );
        assert_eq!(
            browser.click(1, generation, 1, SelectGesture::Single),
            Some(false)
        );
        assert_eq!(
            browser.click(1, generation, 2, SelectGesture::Single),
            Some(true)
        );
        browser.replace(Vec::new());
        assert_eq!(browser.click(1, generation, 2, SelectGesture::Single), None);
        assert_eq!(browser.selected, None);
    }
    #[test]
    fn range_selection_uses_visible_rows_and_preserves_source_order() {
        let mut browser = Browser::default();
        let [first, second, third] = crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        browser.replace(vec![first.clone(), second, first.clone(), third, first]);
        browser.filter("fin");
        let generation = browser.generation;
        assert_eq!(
            browser.click(4, generation, 1, SelectGesture::Range),
            Some(false)
        );
        assert_eq!(browser.selected_positions().collect::<Vec<_>>(), [0, 2, 4]);
        assert_eq!(browser.extend_selection(-1), Some(1));
        assert_eq!(browser.selected_positions().collect::<Vec<_>>(), [0, 2]);
        assert_eq!(
            browser.click(0, generation, 2, SelectGesture::Toggle),
            Some(false)
        );
        assert_eq!(browser.selected_positions().collect::<Vec<_>>(), [2]);
    }
}
