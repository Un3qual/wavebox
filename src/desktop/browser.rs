use super::TrackRow;

#[derive(Default)]
pub(super) struct Browser {
    query: String,
    pub tracks: Vec<TrackRow>,
    pub matches: Vec<usize>,
    pub selected: Option<usize>,
    pub generation: u64,
    last_click: Option<usize>,
}

impl Browser {
    pub fn replace(&mut self, tracks: Vec<TrackRow>) {
        self.tracks = tracks;
        self.selected = None;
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

    fn refresh(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.last_click = None;
        let query = self.query.to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        self.matches = self
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(index, track)| {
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

        if self
            .selected
            .is_none_or(|row| self.matches.binary_search(&row).is_err())
        {
            self.selected = self.matches.first().copied();
        }
    }

    pub fn move_selection(&mut self, direction: isize) -> Option<usize> {
        self.last_click = None;
        let last = self.matches.len().checked_sub(1)?;
        let visible = self
            .selected
            .and_then(|row| self.matches.binary_search(&row).ok())
            .map_or(0, |position| {
                position.saturating_add_signed(direction).min(last)
            });
        self.selected = Some(self.matches[visible]);
        Some(visible)
    }

    pub fn click(&mut self, index: usize, generation: u64, click_count: usize) -> Option<bool> {
        if self.generation != generation || self.matches.binary_search(&index).is_err() {
            return None;
        }
        let load = click_count == 2 && self.last_click == Some(index);
        self.selected = Some(index);
        self.last_click = (!load).then_some(index);
        Some(load)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(browser.click(0, generation, 1), Some(false));
        assert_eq!(browser.click(1, generation, 2), Some(false));
        assert_eq!(browser.click(1, generation, 1), Some(false));
        assert_eq!(browser.click(1, generation, 2), Some(true));
        browser.replace(Vec::new());
        assert_eq!(browser.click(1, generation, 2), None);
        assert_eq!(browser.selected, None);
    }
}
