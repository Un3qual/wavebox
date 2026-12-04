use std::collections::BTreeSet;

use super::TrackRow;

#[derive(Clone, Copy)]
pub(super) enum SelectGesture {
    Single,
    Toggle,
    Range,
}

#[derive(Default)]
pub(super) struct Browser {
    query: String,
    harmonic: Option<crate::MusicalKey>,
    pub tracks: Vec<TrackRow>,
    pub matches: Vec<usize>,
    pub selected: Option<usize>,
    selection: BTreeSet<usize>,
    anchor: Option<usize>,
    pub generation: u64,
    last_click: Option<usize>,
}

impl Browser {
    pub fn replace(&mut self, tracks: Vec<TrackRow>) {
        self.tracks = tracks;
        self.selected = None;
        self.selection.clear();
        self.anchor = None;
        self.refresh();
    }

    pub fn filter(&mut self, query: &str) -> bool {
        if self.query == query {
            return false;
        }
        self.query = query.to_owned();
        self.refresh();
        true
    }

    pub fn filter_harmonic(&mut self, key: Option<crate::MusicalKey>) {
        if self.harmonic != key {
            self.harmonic = key;
            self.refresh();
        }
    }

    pub(super) fn refresh(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.last_click = None;
        let query = self.query.to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        self.matches =
            self.tracks
                .iter()
                .enumerate()
                .filter_map(|(index, track)| {
                    if self.harmonic.is_some_and(|key| {
                        track.key.is_none_or(|other| !key.compatible_with(other))
                    }) {
                        return None;
                    }
                    if words.is_empty() {
                        return Some(index);
                    }
                    let title = track.title.to_lowercase();
                    let artist = track.artist.as_deref().unwrap_or_default().to_lowercase();
                    let album = track.album.as_deref().unwrap_or_default().to_lowercase();
                    words
                        .iter()
                        .all(|word| {
                            title.contains(word) || artist.contains(word) || album.contains(word)
                        })
                        .then_some(index)
                })
                .collect();

        self.selection
            .retain(|row| self.matches.binary_search(row).is_ok());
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
            .is_none_or(|row| self.matches.binary_search(&row).is_err())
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
            .filter(|row| self.matches.binary_search(row).is_ok())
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
        let visible = self
            .selected
            .and_then(|row| self.matches.binary_search(&row).ok())
            .map_or(0, |position| {
                position.saturating_add_signed(direction).min(last)
            });
        self.select(self.matches[visible], gesture);
        Some(visible)
    }

    pub fn click(
        &mut self,
        index: usize,
        generation: u64,
        click_count: usize,
        gesture: SelectGesture,
    ) -> Option<bool> {
        if self.generation != generation || self.matches.binary_search(&index).is_err() {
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
                let anchor = self.anchor.unwrap_or(index);
                let first = anchor.min(index);
                let last = anchor.max(index);
                let start = self.matches.partition_point(|&row| row < first);
                let end = self.matches.partition_point(|&row| row <= last);
                self.selection = self.matches[start..end].iter().copied().collect();
                self.selected = Some(index);
                self.anchor = Some(anchor);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harmonic_filter_combines_with_text_search() {
        let [mut first, mut second, mut third] =
            crate::fixture::FIXTURE_TRACKS.map(TrackRow::fixture);
        first.key = crate::MusicalKey::from_code(0);
        second.key = crate::MusicalKey::from_code(7);
        third.key = crate::MusicalKey::from_code(6);
        let mut browser = Browser::default();
        browser.replace(vec![first, second, third]);
        browser.filter_harmonic(crate::MusicalKey::from_code(0));
        assert_eq!(browser.matches, [0, 1]);
        browser.filter("intro");
        assert_eq!(browser.matches, [1]);
        browser.filter_harmonic(crate::MusicalKey::from_code(6));
        assert!(browser.matches.is_empty());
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
