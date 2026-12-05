use std::{path::Path, time::SystemTime};

use chrono::{DateTime, Days, Months, NaiveDate, Utc};
use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Nullable, Text},
};
use serde::{Deserialize, Serialize};

use crate::MusicalKey;

use super::{
    CatalogTrack, Result, TrackColor, invalid,
    native::create_local_playlist,
    sqlite::{Id, update_catalog, write_catalog},
};

/// Catalog-wide filters for a smart playlist.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct SmartPlaylistRules {
    pub query: String,
    pub min_bpm: Option<f64>,
    pub max_bpm: Option<f64>,
    pub key_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_rating: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub my_tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<TrackColor>,
    /// Applies to playlists using editable conditions. Legacy filters always match all.
    #[serde(skip_serializing_if = "SmartMatchMode::is_all")]
    pub match_mode: SmartMatchMode,
    /// Editable conditions. When set, leave the legacy filter fields empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<SmartCondition>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartMatchMode {
    #[default]
    All,
    Any,
}

impl SmartMatchMode {
    fn is_all(&self) -> bool {
        *self == Self::All
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SmartCondition {
    pub field: SmartField,
    pub operator: SmartOperator,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
}

impl SmartCondition {
    pub fn new(field: SmartField, operator: SmartOperator, value: impl Into<String>) -> Self {
        Self {
            field,
            operator,
            value: value.into(),
            end: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartField {
    Search,
    Title,
    Artist,
    Album,
    Genre,
    Comment,
    MyTag,
    Color,
    Bpm,
    Rating,
    Key,
    DateAdded,
}

impl SmartField {
    pub fn operators(self) -> &'static [SmartOperator] {
        use SmartOperator::*;
        match self {
            Self::Search => &[AllWords],
            Self::Title | Self::Artist | Self::Album | Self::Genre | Self::Comment => {
                &[Contains, DoesNotContain, Is, IsNot, StartsWith, EndsWith]
            }
            Self::MyTag => &[Contains, Is, DoesNotContain, IsNot],
            Self::Color => &[Is, IsNot],
            Self::Bpm | Self::Rating => &[Is, IsNot, Greater, Less, AtLeast, AtMost, Between],
            Self::Key => &[Is, IsNot, CompatibleWith],
            Self::DateAdded => &[
                Is,
                IsNot,
                Greater,
                Less,
                Between,
                InLastDays,
                NotInLastDays,
                InLastMonths,
                NotInLastMonths,
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartOperator {
    Contains,
    DoesNotContain,
    Is,
    IsNot,
    StartsWith,
    EndsWith,
    Greater,
    Less,
    AtLeast,
    AtMost,
    Between,
    AllWords,
    CompatibleWith,
    InLastDays,
    NotInLastDays,
    InLastMonths,
    NotInLastMonths,
}

impl SmartPlaylistRules {
    pub fn from_conditions(
        match_mode: SmartMatchMode,
        conditions: Vec<SmartCondition>,
    ) -> Result<Self> {
        let rules = Self {
            match_mode,
            conditions,
            ..Self::default()
        };
        rules.validate()?;
        Ok(rules)
    }

    fn validate(&self) -> Result<()> {
        let has_legacy = !self.query.trim().is_empty()
            || self.min_bpm.is_some()
            || self.max_bpm.is_some()
            || self.key_code.is_some()
            || has_text(&self.genre)
            || self.min_rating.is_some()
            || has_text(&self.comment)
            || has_text(&self.my_tag)
            || self.color.is_some();
        if !self.conditions.is_empty() {
            if has_legacy {
                return Err(invalid("Use editable conditions or legacy filters").into());
            }
            let today = today_utc();
            for condition in &self.conditions {
                condition.compile(today).map_err(invalid)?;
            }
            return Ok(());
        }
        if !has_legacy {
            return Err(invalid("Enter at least one smart playlist rule").into());
        }
        if [self.min_bpm, self.max_bpm]
            .into_iter()
            .flatten()
            .any(|bpm| !bpm.is_finite() || bpm <= 0.0)
        {
            return Err(invalid("Enter a positive BPM").into());
        }
        if self
            .min_bpm
            .zip(self.max_bpm)
            .is_some_and(|(min, max)| min > max)
        {
            return Err(invalid("Minimum BPM exceeds maximum").into());
        }
        if self
            .key_code
            .is_some_and(|key| MusicalKey::from_code(key).is_none())
        {
            return Err(invalid("Enter a valid Camelot key").into());
        }
        if self
            .min_rating
            .is_some_and(|rating| !(1..=5).contains(&rating))
        {
            return Err(invalid("Minimum rating must be from 1 to 5 stars").into());
        }
        Ok(())
    }

    #[cfg(any(feature = "desktop", test))]
    pub(crate) fn editable_conditions(&self) -> Vec<SmartCondition> {
        use SmartField::*;
        use SmartOperator::*;
        if !self.conditions.is_empty() {
            return self.conditions.clone();
        }
        let mut conditions = Vec::new();
        if !self.query.trim().is_empty() {
            conditions.push(SmartCondition::new(Search, AllWords, self.query.trim()));
        }
        match (self.min_bpm, self.max_bpm) {
            (Some(min), Some(max)) => conditions.push(SmartCondition {
                end: Some(max.to_string()),
                ..SmartCondition::new(Bpm, Between, min.to_string())
            }),
            (Some(min), None) => {
                conditions.push(SmartCondition::new(Bpm, AtLeast, min.to_string()));
            }
            (None, Some(max)) => {
                conditions.push(SmartCondition::new(Bpm, AtMost, max.to_string()));
            }
            (None, None) => {}
        }
        if let Some(key) = self.key_code.and_then(MusicalKey::from_code) {
            conditions.push(SmartCondition::new(Key, CompatibleWith, key.to_string()));
        }
        for (field, value) in [
            (Genre, &self.genre),
            (Comment, &self.comment),
            (MyTag, &self.my_tag),
        ] {
            if let Some(value) = value.as_deref().filter(|text| !text.trim().is_empty()) {
                conditions.push(SmartCondition::new(field, Contains, value.trim()));
            }
        }
        if let Some(rating) = self.min_rating {
            conditions.push(SmartCondition::new(Rating, AtLeast, rating.to_string()));
        }
        if let Some(color) = self.color {
            conditions.push(SmartCondition::new(Color, Is, color.name()));
        }
        conditions
    }

    pub(crate) fn matcher(&self) -> TrackMatcher {
        let conditions = (!self.conditions.is_empty()).then(|| {
            let today = today_utc();
            self.conditions
                .iter()
                .map(|condition| condition.compile(today))
                .collect()
        });
        TrackMatcher {
            match_mode: self.match_mode,
            conditions,
            query: self.query.trim().to_lowercase(),
            min_bpm: self.min_bpm,
            max_bpm: self.max_bpm,
            key: self.key_code.and_then(MusicalKey::from_code),
            genre: self
                .genre
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_lowercase(),
            min_rating: self.min_rating,
            comment: self
                .comment
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_lowercase(),
            my_tag: self
                .my_tag
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_lowercase(),
            color: self.color,
        }
    }
}

fn has_text(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|value| !value.trim().is_empty())
}

fn today_utc() -> NaiveDate {
    DateTime::<Utc>::from(SystemTime::now()).date_naive()
}

enum ConditionValue {
    Words(Vec<String>),
    Text(String),
    Color(TrackColor),
    Number(f64, Option<f64>),
    Key(MusicalKey),
    Date(NaiveDate, Option<NaiveDate>),
}

struct CompiledCondition {
    field: SmartField,
    operator: SmartOperator,
    value: ConditionValue,
}

impl SmartCondition {
    fn compile(&self, today: NaiveDate) -> std::result::Result<CompiledCondition, &'static str> {
        use SmartField::*;
        use SmartOperator::*;
        if !self.field.operators().contains(&self.operator) {
            return Err("Select an operator for this field");
        }
        let value = self.value.trim();
        if value.is_empty() {
            return Err("Enter a value for each condition");
        }
        let value = match self.field {
            Search => ConditionValue::Words(
                value
                    .to_lowercase()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect(),
            ),
            Title | Artist | Album | Genre | Comment | MyTag => {
                ConditionValue::Text(value.to_lowercase())
            }
            Color => ConditionValue::Color(
                TrackColor::from_name(value).ok_or("Enter a palette color such as Blue")?,
            ),
            Bpm | Rating => {
                let parse = |text: &str| match self.field {
                    Bpm => text
                        .parse::<f64>()
                        .ok()
                        .filter(|bpm| bpm.is_finite() && *bpm > 0.0)
                        .ok_or("Enter a positive BPM"),
                    _ => text
                        .parse::<u8>()
                        .ok()
                        .filter(|rating| *rating <= 5)
                        .map(f64::from)
                        .ok_or("Enter a whole rating from 0 to 5"),
                };
                let (start, end) = self.bounds(parse)?;
                ConditionValue::Number(start, end)
            }
            Key => ConditionValue::Key(
                MusicalKey::parse_camelot(value).ok_or("Enter a Camelot key such as 8A")?,
            ),
            DateAdded => {
                let (start, end) = match self.operator {
                    InLastDays | NotInLastDays | InLastMonths | NotInLastMonths => {
                        let amount = value
                            .parse::<u32>()
                            .ok()
                            .filter(|count| *count > 0)
                            .ok_or("Enter a positive whole number of days or months")?;
                        let start = match self.operator {
                            InLastDays | NotInLastDays => {
                                today.checked_sub_days(Days::new(u64::from(amount)))
                            }
                            _ => today.checked_sub_months(Months::new(amount)),
                        }
                        .ok_or("Date interval is too large")?;
                        (start, Some(today))
                    }
                    _ => {
                        self.bounds(|date| parse_date(date).ok_or("Enter a date as YYYY-MM-DD"))?
                    }
                };
                ConditionValue::Date(start, end)
            }
        };
        Ok(CompiledCondition {
            field: self.field,
            operator: self.operator,
            value,
        })
    }

    fn bounds<T: Copy + PartialOrd>(
        &self,
        parse: impl Fn(&str) -> std::result::Result<T, &'static str>,
    ) -> std::result::Result<(T, Option<T>), &'static str> {
        let start = parse(self.value.trim())?;
        let end = if self.operator == SmartOperator::Between {
            Some(parse(self.end.as_deref().unwrap_or_default().trim())?)
        } else {
            None
        };
        if end.is_some_and(|end| end < start) {
            return Err("Range start exceeds range end");
        }
        Ok((start, end))
    }
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    let valid = value.len() == 10
        && value.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    valid
        .then(|| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
        .flatten()
}

impl CompiledCondition {
    fn matches(&self, track: &TrackFilterValues<'_>) -> bool {
        use SmartField::*;
        use SmartOperator::*;
        match &self.value {
            ConditionValue::Words(words) => contains_words(track, words.iter().map(String::as_str)),
            ConditionValue::Text(value) if self.field == MyTag => {
                let contains = matches!(self.operator, Contains | DoesNotContain);
                let found = track.my_tags.iter().any(|tag| {
                    let tag = tag.to_lowercase();
                    if contains {
                        tag.contains(value)
                    } else {
                        tag == *value
                    }
                });
                found != matches!(self.operator, DoesNotContain | IsNot)
            }
            ConditionValue::Text(value) => {
                let actual = match self.field {
                    Title => Some(track.title),
                    Artist => track.artist,
                    Album => track.album,
                    Genre => track.genre,
                    Comment => track.comment,
                    _ => None,
                }
                .unwrap_or_default()
                .trim()
                .to_lowercase();
                match self.operator {
                    Contains => actual.contains(value),
                    DoesNotContain => !actual.contains(value),
                    Is => actual == *value,
                    IsNot => actual != *value,
                    StartsWith => actual.starts_with(value),
                    EndsWith => actual.ends_with(value),
                    _ => false,
                }
            }
            ConditionValue::Number(start, end) => {
                let actual = match self.field {
                    Bpm => track.bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0),
                    _ => Some(f64::from(track.rating.unwrap_or(0))),
                };
                actual.is_some_and(|value| self.matches_ordered(value, *start, *end))
            }
            ConditionValue::Key(key) => track.key.is_some_and(|actual| match self.operator {
                Is => actual == *key,
                IsNot => actual != *key,
                CompatibleWith => key.compatible_with(actual),
                _ => false,
            }),
            ConditionValue::Date(start, end) => track
                .date_added
                .and_then(parse_date)
                .is_some_and(|date| self.matches_ordered(date, *start, *end)),
            ConditionValue::Color(color) => {
                (track.color == Some(*color)) != (self.operator == IsNot)
            }
        }
    }

    fn matches_ordered<T: PartialOrd>(&self, value: T, start: T, end: Option<T>) -> bool {
        use SmartOperator::*;
        match self.operator {
            Is => value == start,
            IsNot => value != start,
            Greater => value > start,
            Less => value < start,
            AtLeast => value >= start,
            AtMost => value <= start,
            Between | InLastDays | InLastMonths => {
                end.is_some_and(|end| value >= start && value <= end)
            }
            NotInLastDays | NotInLastMonths => end.is_some_and(|end| value < start || value > end),
            _ => false,
        }
    }
}

/// Create a Wavebox playlist whose entries are calculated from its current catalog.
pub fn create_smart_playlist(
    catalog: &Path,
    name: &str,
    folder: &[String],
    rules: &SmartPlaylistRules,
) -> Result<i64> {
    rules.validate()?;
    let rules = serde_json::to_string(rules)?;
    write_catalog(catalog, |connection| {
        ensure_rules_table(connection)?;
        let id = create_local_playlist(connection, name, folder, &[])?;
        sql_query("INSERT INTO smart_playlist_rules (playlist_id, rules_json) VALUES (?, ?)")
            .bind::<BigInt, _>(id)
            .bind::<Text, _>(&rules)
            .execute(connection)?;
        Ok(id)
    })
}

fn ensure_rules_table(connection: &mut SqliteConnection) -> Result<()> {
    connection.batch_execute(
        "CREATE TABLE IF NOT EXISTS smart_playlist_rules (
             playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
             rules_json TEXT NOT NULL
         )",
    )?;
    Ok(())
}

pub(super) fn refresh_imported_rules(
    connection: &mut SqliteConnection,
    id: i64,
    rules: Option<&SmartPlaylistRules>,
) -> Result<()> {
    if rules.is_none() && !super::metadata::table_exists(connection, "rekordbox_smart_rules")? {
        return Ok(());
    }
    ensure_rules_table(connection)?;
    connection.batch_execute(
        "CREATE TABLE IF NOT EXISTS rekordbox_smart_rules (
             playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
             rules_json TEXT
         )",
    )?;
    let next = rules.map(serde_json::to_string).transpose()?;
    // Keep edits when the current rules differ from the last source version.
    if let Some(next) = &next {
        sql_query("INSERT INTO smart_playlist_rules (playlist_id, rules_json) VALUES (?, ?)
                   ON CONFLICT (playlist_id) DO UPDATE SET rules_json = excluded.rules_json
                   WHERE smart_playlist_rules.rules_json = (
                       SELECT rules_json FROM rekordbox_smart_rules WHERE playlist_id = excluded.playlist_id)")
            .bind::<BigInt, _>(id)
            .bind::<Text, _>(next)
            .execute(connection)?;
    } else {
        sql_query("DELETE FROM smart_playlist_rules WHERE playlist_id = ? AND rules_json = (
                       SELECT rules_json FROM rekordbox_smart_rules WHERE playlist_id = smart_playlist_rules.playlist_id)")
            .bind::<BigInt, _>(id)
            .execute(connection)?;
    }
    sql_query(
        "INSERT INTO rekordbox_smart_rules (playlist_id, rules_json)
               SELECT ?, ? WHERE EXISTS (SELECT 1 FROM smart_playlist_rules WHERE playlist_id = ?)
               ON CONFLICT (playlist_id) DO UPDATE SET rules_json = excluded.rules_json",
    )
    .bind::<BigInt, _>(id)
    .bind::<Nullable<Text>, _>(next.as_deref())
    .bind::<BigInt, _>(id)
    .execute(connection)?;
    Ok(())
}

pub(super) fn imported_rules_scope(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<Option<i64>> {
    if !super::metadata::table_exists(connection, "rekordbox_smart_rules")? {
        return Ok(None);
    }
    Ok(sql_query(
        "SELECT c.id FROM rekordbox_smart_rules r
                 JOIN playlists p ON p.id = r.playlist_id
                 JOIN playlists c ON c.source_id = p.source_id AND c.path_json = '[]'
                 WHERE r.playlist_id = ?",
    )
    .bind::<BigInt, _>(id)
    .get_result::<Id>(connection)
    .optional()?
    .map(|scope| scope.id))
}

/// Replace the rules of a saved smart playlist without changing its name or position.
pub fn save_smart_playlist_rules(
    catalog: &Path,
    id: i64,
    rules: &SmartPlaylistRules,
) -> Result<()> {
    rules.validate()?;
    let rules = serde_json::to_string(rules)?;
    update_catalog(catalog, |connection| {
        if !rules_table_exists(connection)?
            || sql_query("UPDATE smart_playlist_rules SET rules_json = ? WHERE playlist_id = ?")
                .bind::<Text, _>(&rules)
                .bind::<BigInt, _>(id)
                .execute(connection)?
                == 0
        {
            return Err(invalid("The smart playlist no longer exists").into());
        }
        Ok(())
    })
}

pub(super) fn rules_table_exists(connection: &mut SqliteConnection) -> Result<bool> {
    let table = sql_query(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'smart_playlist_rules') AS id",
    )
    .get_result::<Id>(connection)?;
    Ok(table.id != 0)
}

pub(super) fn parse_rules(json: &str) -> Result<SmartPlaylistRules> {
    let rules: SmartPlaylistRules = serde_json::from_str(json)?;
    rules.validate()?;
    Ok(rules)
}

pub(super) fn read_rules(
    connection: &mut SqliteConnection,
    playlist: i64,
) -> Result<Option<SmartPlaylistRules>> {
    #[derive(QueryableByName)]
    struct Row {
        #[diesel(sql_type = Text)]
        rules_json: String,
    }

    if !rules_table_exists(connection)? {
        return Ok(None);
    }
    sql_query("SELECT rules_json FROM smart_playlist_rules WHERE playlist_id = ?")
        .bind::<BigInt, _>(playlist)
        .get_result::<Row>(connection)
        .optional()?
        .map(|row| parse_rules(&row.rules_json))
        .transpose()
}

impl CatalogTrack {
    pub(crate) fn display_title(&self) -> &str {
        self.title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .or_else(|| Path::new(self.local_path.as_deref()?).file_name()?.to_str())
            .unwrap_or("Untitled track")
    }
}

pub(crate) struct TrackMatcher {
    match_mode: SmartMatchMode,
    conditions: Option<std::result::Result<Vec<CompiledCondition>, &'static str>>,
    query: String,
    min_bpm: Option<f64>,
    max_bpm: Option<f64>,
    key: Option<MusicalKey>,
    genre: String,
    min_rating: Option<i32>,
    comment: String,
    my_tag: String,
    color: Option<TrackColor>,
}

pub(crate) struct TrackFilterValues<'a> {
    pub title: &'a str,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub genre: Option<&'a str>,
    pub comment: Option<&'a str>,
    pub rating: Option<i32>,
    pub bpm: Option<f64>,
    pub key: Option<MusicalKey>,
    pub date_added: Option<&'a str>,
    pub my_tags: &'a [String],
    pub color: Option<TrackColor>,
}

impl TrackMatcher {
    pub(super) fn matches_catalog_track(&self, track: &CatalogTrack) -> bool {
        self.matches(&TrackFilterValues {
            title: track.display_title(),
            artist: track.artist.as_deref(),
            album: track.album.as_deref(),
            genre: track.genre.as_deref(),
            comment: track.comment.as_deref(),
            rating: track.rating,
            bpm: track.bpm,
            key: track.key_code.and_then(MusicalKey::from_code),
            date_added: track.date_added.as_deref(),
            my_tags: track.my_tags(),
            color: track.color(),
        })
    }

    pub(crate) fn matches(&self, track: &TrackFilterValues<'_>) -> bool {
        if let Some(conditions) = &self.conditions {
            return conditions
                .as_ref()
                .is_ok_and(|conditions| match self.match_mode {
                    SmartMatchMode::All => {
                        conditions.iter().all(|condition| condition.matches(track))
                    }
                    SmartMatchMode::Any => {
                        conditions.iter().any(|condition| condition.matches(track))
                    }
                });
        }
        if self
            .key
            .is_some_and(|reference| track.key.is_none_or(|key| !reference.compatible_with(key)))
        {
            return false;
        }
        if (self.min_bpm.is_some() || self.max_bpm.is_some())
            && !track.bpm.is_some_and(|bpm| {
                self.min_bpm.is_none_or(|min| bpm >= min)
                    && self.max_bpm.is_none_or(|max| bpm <= max)
            })
        {
            return false;
        }
        if self
            .min_rating
            .is_some_and(|min| track.rating.is_none_or(|rating| rating < min))
        {
            return false;
        }
        if self.color.is_some_and(|color| track.color != Some(color))
            || (!self.my_tag.is_empty()
                && !track
                    .my_tags
                    .iter()
                    .any(|tag| tag.to_lowercase().contains(&self.my_tag)))
        {
            return false;
        }
        if self.query.is_empty() && self.genre.is_empty() && self.comment.is_empty() {
            return true;
        }
        if (!self.genre.is_empty()
            && !track
                .genre
                .unwrap_or_default()
                .to_lowercase()
                .contains(&self.genre))
            || (!self.comment.is_empty()
                && !track
                    .comment
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&self.comment))
        {
            return false;
        }
        if self.query.is_empty() {
            return true;
        }
        contains_words(track, self.query.split_whitespace())
    }
}

fn contains_words<'a>(
    track: &TrackFilterValues<'_>,
    mut words: impl Iterator<Item = &'a str>,
) -> bool {
    let fields = [
        Some(track.title),
        track.artist,
        track.album,
        track.genre,
        track.comment,
    ]
    .map(|value| value.unwrap_or_default().to_lowercase());
    words.all(|word| fields.iter().any(|text| text.contains(word)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CatalogExportSelection, GridAnchor, PreparationEdit, add_local_audio,
        append_catalog_tracks, catalog_playlist_tracks, catalog_playlists,
        catalog_track_preparation, create_native_folder, create_native_playlist,
        export_catalog_tree, preview_catalog_tree_sync, save_detected_key, save_track_preparation,
        sync_catalog_playlist,
    };
    use rbox::{DeviceLibrary, OneLibrary};

    fn set_bpm(catalog: &Path, track: &CatalogTrack, bpm: f64) -> Result<()> {
        let before = catalog_track_preparation(catalog, track.id)?.grid;
        let after = [GridAnchor {
            start_us: 0,
            bpm,
            meter: "4/4".into(),
            beat: 1,
        }];
        save_track_preparation(
            catalog,
            track.id,
            PreparationEdit::Grid {
                before: &before,
                after: &after,
            },
        )?;
        Ok(())
    }

    fn set_key(catalog: &Path, track: &CatalogTrack, code: i32) -> Result<()> {
        save_detected_key(
            catalog,
            track.id,
            Path::new(
                track
                    .local_path
                    .as_deref()
                    .ok_or("missing local audio file")?,
            ),
            MusicalKey::from_code(code).ok_or("invalid key")?,
        )?;
        Ok(())
    }

    fn fixture_tracks(catalog: &Path, scratch: &Path, playlist: i64) -> Result<Vec<CatalogTrack>> {
        let fixture = crate::export_fixture(scratch).map_err(|error| error.to_string())?;
        let files = [
            fixture.join("Contents/01 Intro.wav"),
            fixture.join("Contents/03 Finale.wav"),
        ];
        add_local_audio(catalog, playlist, &files)?;
        catalog_playlist_tracks(catalog, playlist)
    }

    #[test]
    fn older_smart_rules_search_track_comments() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let catalog = dir.path().join("catalog.sqlite");
        let manual = create_native_playlist(&catalog, "Audio")?;
        let tracks = fixture_tracks(&catalog, dir.path(), manual)?;
        let rules = parse_rules(r#"{"query":"open quiet"}"#)?;
        let smart = create_smart_playlist(&catalog, "Warmup", &[], &rules)?;
        crate::edit_catalog_metadata(
            &catalog,
            &[tracks[0].id],
            &crate::TrackMetadataEdit {
                comment: Some("Open with a quiet track".into()),
                ..Default::default()
            },
        )?;
        let members = catalog_playlist_tracks(&catalog, smart)?;
        assert_eq!(
            members.iter().map(|track| track.id).collect::<Vec<_>>(),
            [tracks[0].id]
        );
        Ok(())
    }

    #[test]
    fn saved_conditions_combine_fields_and_match_modes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let catalog = dir.path().join("catalog.sqlite");
        let manual = create_native_playlist(&catalog, "Audio")?;
        let tracks = fixture_tracks(&catalog, dir.path(), manual)?;
        let [intro, finale] = tracks.as_slice() else {
            return Err("expected two fixture tracks".into());
        };
        set_bpm(&catalog, intro, 120.0)?;
        set_bpm(&catalog, finale, 125.0)?;
        let conditions = vec![
            SmartCondition::new(SmartField::Title, SmartOperator::IsNot, "01 intro"),
            SmartCondition {
                end: Some("125".into()),
                ..SmartCondition::new(SmartField::Bpm, SmartOperator::Between, "125")
            },
        ];
        let mut rules = SmartPlaylistRules::from_conditions(SmartMatchMode::All, conditions)?;
        let smart = create_smart_playlist(&catalog, "Main set", &[], &rules)?;
        let members = || -> Result<Vec<i64>> {
            Ok(catalog_playlist_tracks(&catalog, smart)?
                .into_iter()
                .map(|track| track.id)
                .collect())
        };
        assert_eq!(members()?, [finale.id]);
        set_bpm(&catalog, intro, 125.0)?;
        assert_eq!(members()?, [finale.id]);
        rules.match_mode = SmartMatchMode::Any;
        save_smart_playlist_rules(&catalog, smart, &rules)?;
        assert_eq!(members()?, [intro.id, finale.id]);
        assert_eq!(catalog_playlists(&catalog)?[1].smart_rules, Some(rules));
        Ok(())
    }

    #[test]
    fn date_added_is_recorded_once_with_legacy_dates_left_unknown() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let catalog = dir.path().join("catalog.sqlite");
        let xml = dir.path().join("tracks.xml");
        create_native_playlist(&catalog, "Legacy catalog")?;
        update_catalog(&catalog, |connection| {
            connection.batch_execute(
                "INSERT INTO sources (id, xml_path) VALUES (80, 'Old source');
                 INSERT INTO tracks (source_id, external_key, title, location)
                 VALUES (80, 'old', 'Legacy track', 'missing.wav');",
            )?;
            Ok(())
        })?;
        assert!(crate::catalog_tracks(&catalog)?[0].date_added.is_none());

        std::fs::write(
            &xml,
            include_str!("../../tests/fixtures/rekordbox-playlist.xml"),
        )?;
        let path = crate::rekordbox_playlist_paths(&xml)?.remove(0);
        let before = today_utc();
        let report = crate::import_rekordbox_playlist(&xml, &catalog, &path)?;
        let after = today_utc();
        let tracks = catalog_playlist_tracks(&catalog, report.playlist_id)?;
        let track = tracks.first().ok_or("missing imported track")?;
        let date = track.date_added.as_deref().and_then(parse_date);
        assert!(date.is_some_and(|date| (before..=after).contains(&date)));
        update_catalog(&catalog, |connection| {
            sql_query("UPDATE track_added_dates SET day = '2024-02-29' WHERE track_id = ?")
                .bind::<BigInt, _>(track.id)
                .execute(connection)?;
            Ok(())
        })?;
        crate::import_rekordbox_playlist(&xml, &catalog, &path)?;
        let smart = create_smart_playlist(
            &catalog,
            "Leap day",
            &[],
            &SmartPlaylistRules::from_conditions(
                SmartMatchMode::All,
                vec![SmartCondition::new(
                    SmartField::DateAdded,
                    SmartOperator::Is,
                    "2024-02-29",
                )],
            )?,
        )?;
        assert_eq!(catalog_playlist_tracks(&catalog, smart)?[0].id, track.id);
        let tracks = crate::catalog_tracks(&catalog)?;
        assert!(tracks[0].date_added.is_none());
        Ok(())
    }

    #[test]
    fn relative_date_conditions_cover_calendar_boundaries_and_skip_unknown_dates() -> Result<()> {
        let today = parse_date("2024-03-31").ok_or("invalid fixture date")?;
        let track = |date_added| TrackFilterValues {
            title: "Track",
            artist: None,
            album: None,
            genre: None,
            comment: None,
            rating: None,
            bpm: None,
            key: None,
            date_added,
            my_tags: &[],
            color: None,
        };
        let in_last_month =
            SmartCondition::new(SmartField::DateAdded, SmartOperator::InLastMonths, "1")
                .compile(today)?;
        assert!(in_last_month.matches(&track(Some("2024-02-29"))));
        assert!(!in_last_month.matches(&track(Some("2024-02-28"))));
        assert!(!in_last_month.matches(&track(Some("2024-04-01"))));
        let outside_last_day =
            SmartCondition::new(SmartField::DateAdded, SmartOperator::NotInLastDays, "1")
                .compile(today)?;
        assert!(!outside_last_day.matches(&track(Some("2024-03-30"))));
        assert!(outside_last_day.matches(&track(Some("2024-03-29"))));
        assert!(!outside_last_day.matches(&track(None)));
        assert!(
            SmartCondition::new(SmartField::DateAdded, SmartOperator::Is, "2024-02-30")
                .compile(today)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn smart_playlist_reads_current_catalog_membership() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let catalog = dir.path().join("catalog.sqlite");
        let manual = create_native_playlist(&catalog, "Audio")?;
        assert!(catalog_playlists(&catalog)?[0].smart_rules.is_none());
        let tracks = fixture_tracks(&catalog, dir.path(), manual)?;
        let [intro, finale] = tracks.as_slice() else {
            return Err("expected two fixture tracks".into());
        };
        let mut rules = SmartPlaylistRules {
            query: "iNTrO".into(),
            min_bpm: Some(118.0),
            max_bpm: Some(124.0),
            key_code: Some(0),
            ..Default::default()
        };
        let smart = create_smart_playlist(&catalog, "Dance floor", &[], &rules)?;
        assert!(append_catalog_tracks(&catalog, smart, &[intro.id]).is_err());

        let matching_ids = || -> Result<Vec<i64>> {
            Ok(catalog_playlist_tracks(&catalog, smart)?
                .into_iter()
                .map(|track| track.id)
                .collect())
        };
        assert!(matching_ids()?.is_empty());
        set_bpm(&catalog, intro, 125.0)?;
        set_key(&catalog, intro, 7)?;
        set_bpm(&catalog, finale, 124.0)?;
        set_key(&catalog, finale, 0)?;
        assert!(
            matching_ids()?.is_empty(),
            "exclude out-of-range BPM and nonmatching title"
        );
        set_bpm(&catalog, intro, 118.0)?;
        assert_eq!(matching_ids()?, [intro.id]);
        append_catalog_tracks(&catalog, manual, &[intro.id])?;
        assert_eq!(matching_ids()?, [intro.id]);
        rules.query = "FINALE".into();
        save_smart_playlist_rules(&catalog, smart, &rules)?;
        assert_eq!(matching_ids()?, [finale.id]);
        let playlists = catalog_playlists(&catalog)?;
        assert_eq!(playlists[1].smart_rules.as_ref(), Some(&rules));
        assert_eq!(catalog_playlist_tracks(&catalog, manual)?.len(), 3);
        let editable =
            SmartPlaylistRules::from_conditions(SmartMatchMode::All, rules.editable_conditions())?;
        save_smart_playlist_rules(&catalog, smart, &editable)?;
        assert_eq!(matching_ids()?, [finale.id]);
        Ok(())
    }

    #[test]
    fn smart_folder_exports_latest_matches_to_both_usb_libraries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let catalog = dir.path().join("catalog.sqlite");
        let manual = create_native_playlist(&catalog, "Audio")?;
        let tracks = fixture_tracks(&catalog, dir.path(), manual)?;
        let [intro, finale] = tracks.as_slice() else {
            return Err("expected two fixture tracks".into());
        };
        set_bpm(&catalog, intro, 120.0)?;
        set_bpm(&catalog, finale, 125.0)?;
        crate::edit_catalog_metadata(
            &catalog,
            &[intro.id, finale.id],
            &crate::TrackMetadataEdit {
                genre: Some("Progressive house".into()),
                rating: Some(4),
                comment: Some("Good for the closing set".into()),
                ..Default::default()
            },
        )?;
        let folder = create_native_folder(&catalog, "Weekend", &[])?;
        let smart = create_smart_playlist(
            &catalog,
            "Groove",
            &folder,
            &SmartPlaylistRules::from_conditions(
                SmartMatchMode::All,
                vec![
                    SmartCondition {
                        end: Some("124".into()),
                        ..SmartCondition::new(SmartField::Bpm, SmartOperator::Between, "118")
                    },
                    SmartCondition::new(SmartField::Genre, SmartOperator::EndsWith, "HOUSE"),
                    SmartCondition::new(SmartField::Rating, SmartOperator::AtLeast, "4"),
                    SmartCondition::new(
                        SmartField::Comment,
                        SmartOperator::Contains,
                        "closing set",
                    ),
                    SmartCondition::new(
                        SmartField::Comment,
                        SmartOperator::DoesNotContain,
                        "opening set",
                    ),
                ],
            )?,
        )?;
        let playlists = catalog_playlists(&catalog)?;
        let smart_playlist = playlists
            .iter()
            .find(|playlist| playlist.id == smart)
            .ok_or("missing smart playlist")?;
        let select = [CatalogExportSelection::Folder {
            source: smart_playlist.source.clone(),
            path: folder,
        }];
        let packages = dir.path().join("packages");
        let usb = dir.path().join("usb");
        std::fs::create_dir(&packages)?;
        std::fs::create_dir(&usb)?;

        let assert_usb_track = |root: &Path, title: &str| -> Result<()> {
            let databases = root.join(".PIONEER/rekordbox");
            let mut legacy = DeviceLibrary::new(&databases)?;
            let modern = OneLibrary::from_path(databases.join("exportLibrary.db"))?;
            let legacy_playlist = legacy
                .get_playlists()?
                .into_iter()
                .find(|playlist| playlist.name == "Groove")
                .ok_or("missing Device Library playlist")?;
            let modern_playlist = modern
                .get_playlists()?
                .into_iter()
                .find(|playlist| playlist.name == "Groove")
                .ok_or("missing OneLibrary playlist")?;
            let legacy_tracks = legacy.get_playlist_contents(legacy_playlist.id)?;
            let modern_tracks = modern.get_playlist_contents(modern_playlist.id)?;
            assert_eq!(legacy_tracks.len(), 1);
            assert_eq!(modern_tracks.len(), 1);
            assert_eq!(legacy_tracks[0].title, title);
            assert_eq!(modern_tracks[0].title.as_deref(), Some(title));
            Ok(())
        };

        let package = export_catalog_tree(&catalog, &select, &packages, true)?;
        assert_usb_track(&package, "01 Intro")?;
        sync_catalog_playlist(preview_catalog_tree_sync(&catalog, &select, &usb, true)?)?;
        assert_usb_track(&usb, "01 Intro")?;

        set_bpm(&catalog, intro, 126.0)?;
        set_bpm(&catalog, finale, 124.0)?;
        let preview = preview_catalog_tree_sync(&catalog, &select, &usb, true)?;
        assert_eq!((preview.changes().added, preview.changes().removed), (1, 1));
        sync_catalog_playlist(preview)?;
        assert_usb_track(&usb, "03 Finale")?;
        Ok(())
    }
}
