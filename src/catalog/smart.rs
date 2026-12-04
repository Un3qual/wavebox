use std::path::Path;

use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Text},
};
use serde::{Deserialize, Serialize};

use crate::MusicalKey;

use super::{
    CatalogTrack, Result, invalid,
    native::create_local_playlist,
    sqlite::{Id, update_catalog, write_catalog},
};

/// Catalog-wide filters for a smart playlist. All supplied rules must match.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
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
}

impl SmartPlaylistRules {
    fn validate(&self) -> Result<()> {
        if self.query.trim().is_empty()
            && self.min_bpm.is_none()
            && self.max_bpm.is_none()
            && self.key_code.is_none()
            && !has_text(&self.genre)
            && self.min_rating.is_none()
            && !has_text(&self.comment)
        {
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

    pub(crate) fn matcher(&self) -> TrackMatcher {
        TrackMatcher {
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
        }
    }
}

fn has_text(value: &Option<String>) -> bool {
    value.as_ref().is_some_and(|value| !value.trim().is_empty())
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
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS smart_playlist_rules (
                playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
                rules_json TEXT NOT NULL
            )",
        )?;
        let id = create_local_playlist(connection, name, folder, &[])?;
        sql_query("INSERT INTO smart_playlist_rules (playlist_id, rules_json) VALUES (?, ?)")
            .bind::<BigInt, _>(id)
            .bind::<Text, _>(&rules)
            .execute(connection)?;
        Ok(id)
    })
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
    query: String,
    min_bpm: Option<f64>,
    max_bpm: Option<f64>,
    key: Option<MusicalKey>,
    genre: String,
    min_rating: Option<i32>,
    comment: String,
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
        })
    }

    pub(crate) fn matches(&self, track: &TrackFilterValues<'_>) -> bool {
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
        if self.query.is_empty() && self.genre.is_empty() && self.comment.is_empty() {
            return true;
        }
        let genre = track.genre.unwrap_or_default().to_lowercase();
        let comment = track.comment.unwrap_or_default().to_lowercase();
        if !genre.contains(&self.genre) || !comment.contains(&self.comment) {
            return false;
        }
        if self.query.is_empty() {
            return true;
        }
        let title = track.title.to_lowercase();
        let artist = track.artist.unwrap_or_default().to_lowercase();
        let album = track.album.unwrap_or_default().to_lowercase();
        self.query.split_whitespace().all(|word| {
            title.contains(word)
                || artist.contains(word)
                || album.contains(word)
                || genre.contains(word)
                || comment.contains(word)
        })
    }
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
        assert_eq!(playlists[1].smart_rules, Some(rules));
        assert_eq!(catalog_playlist_tracks(&catalog, manual)?.len(), 3);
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
            &SmartPlaylistRules {
                min_bpm: Some(118.0),
                max_bpm: Some(124.0),
                genre: Some("HOUSE".into()),
                min_rating: Some(4),
                comment: Some("closing set".into()),
                ..SmartPlaylistRules::default()
            },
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
