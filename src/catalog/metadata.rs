use std::{collections::BTreeSet, path::Path};

use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Integer, Nullable, Text},
};

use super::{
    MyTagEdit, Result, TrackColor,
    duplicates::{alias_table_exists, ensure_active_track},
    invalid,
    my_tags::{edit_my_tag_in, my_tag_projection},
    sqlite::{Id, update_catalog},
    track_color::{load_track_color_edit, save_track_color, track_color_projection},
};

/// A batch edit. Absent fields keep their values. Empty text and zero stars
/// clear that value for each selected track.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TrackMetadataEdit {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub comment: Option<String>,
    pub rating: Option<u8>,
    /// `Some(None)` clears the effective color, including an imported source color.
    pub color: Option<Option<TrackColor>>,
    pub my_tag: Option<MyTagEdit>,
}

impl TrackMetadataEdit {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// Update catalog metadata atomically without writing tags to the audio files.
pub fn edit_catalog_metadata(
    path: &Path,
    track_ids: &[i64],
    edit: &TrackMetadataEdit,
) -> Result<usize> {
    let track_ids: BTreeSet<_> = track_ids.iter().copied().collect();
    if edit.is_empty() || track_ids.is_empty() {
        return Ok(0);
    }
    for (name, value) in [
        ("Title", &edit.title),
        ("Artist", &edit.artist),
        ("Album", &edit.album),
        ("Genre", &edit.genre),
        ("Comments", &edit.comment),
    ] {
        if value
            .as_ref()
            .is_some_and(|text| text.contains('\0') || text.encode_utf16().count() > 512)
        {
            return Err(invalid(format!("{name} exceeds the device library text limit")).into());
        }
    }
    if edit.rating.is_some_and(|rating| rating > 5) {
        return Err(invalid("Rating must be between 0 and 5 stars").into());
    }
    if let Some(tag) = &edit.my_tag {
        tag.validate()?;
    }
    update_catalog(path, |connection| {
        ensure_metadata_edits(connection)?;
        for track_id in &track_ids {
            ensure_active_track(connection, *track_id)?;
            if sql_query("SELECT id FROM tracks WHERE id = ?")
                .bind::<BigInt, _>(track_id)
                .get_result::<Id>(connection)
                .optional()?
                .is_none()
            {
                return Err(
                    invalid(format!("Track {track_id} is no longer in the catalog")).into(),
                );
            }
            save_metadata_edit_in(connection, *track_id, edit)?;
        }
        if let Some(tag) = &edit.my_tag {
            edit_my_tag_in(connection, &track_ids, tag)?;
        }
        Ok(track_ids.len())
    })
}

fn ensure_metadata_edits(connection: &mut SqliteConnection) -> Result<()> {
    connection.batch_execute(
        "CREATE TABLE IF NOT EXISTS track_metadata_edits (
            track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
            title TEXT, artist TEXT, album TEXT, genre TEXT, comment TEXT,
            rating INTEGER CHECK (rating BETWEEN 0 AND 5)
         )",
    )?;
    Ok(())
}

pub(super) fn save_metadata_edit_in(
    connection: &mut SqliteConnection,
    id: i64,
    edit: &TrackMetadataEdit,
) -> Result<()> {
    if let Some(color) = edit.color {
        save_track_color(connection, id, color)?;
    }
    if edit.rating.is_none()
        && [
            &edit.title,
            &edit.artist,
            &edit.album,
            &edit.genre,
            &edit.comment,
        ]
        .into_iter()
        .all(Option::is_none)
    {
        return Ok(());
    }
    sql_query(
        "INSERT INTO track_metadata_edits (track_id, title, artist, album, genre, comment, rating)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (track_id) DO UPDATE SET
           title = coalesce(excluded.title, track_metadata_edits.title),
           artist = coalesce(excluded.artist, track_metadata_edits.artist),
           album = coalesce(excluded.album, track_metadata_edits.album),
           genre = coalesce(excluded.genre, track_metadata_edits.genre),
           comment = coalesce(excluded.comment, track_metadata_edits.comment),
           rating = coalesce(excluded.rating, track_metadata_edits.rating)",
    )
    .bind::<BigInt, _>(id)
    .bind::<Nullable<Text>, _>(edit.title.as_deref())
    .bind::<Nullable<Text>, _>(edit.artist.as_deref())
    .bind::<Nullable<Text>, _>(edit.album.as_deref())
    .bind::<Nullable<Text>, _>(edit.genre.as_deref())
    .bind::<Nullable<Text>, _>(edit.comment.as_deref())
    .bind::<Nullable<Integer>, _>(edit.rating.map(i32::from))
    .execute(connection)?;
    Ok(())
}

pub(super) fn load_metadata_edit(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<TrackMetadataEdit> {
    let color = load_track_color_edit(connection, id)?;
    #[derive(QueryableByName)]
    struct Row {
        #[diesel(sql_type = Nullable<Text>)]
        title: Option<String>,
        #[diesel(sql_type = Nullable<Text>)]
        artist: Option<String>,
        #[diesel(sql_type = Nullable<Text>)]
        album: Option<String>,
        #[diesel(sql_type = Nullable<Text>)]
        genre: Option<String>,
        #[diesel(sql_type = Nullable<Text>)]
        comment: Option<String>,
        #[diesel(sql_type = Nullable<Integer>)]
        rating: Option<i32>,
    }
    if table_exists(connection, "track_metadata_edits")?
        && let Some(row) = sql_query(
            "SELECT title, artist, album, genre, comment, rating FROM track_metadata_edits WHERE track_id = ?",
        )
        .bind::<BigInt, _>(id)
        .get_result::<Row>(connection)
        .optional()?
    {
        return Ok(TrackMetadataEdit {
            title: row.title, artist: row.artist, album: row.album, genre: row.genre,
            comment: row.comment, rating: row.rating.map(u8::try_from).transpose()?,
            color, my_tag: None,
        });
    }
    Ok(TrackMetadataEdit {
        color,
        ..Default::default()
    })
}

pub(super) fn ensure_source_metadata(connection: &mut SqliteConnection) -> Result<()> {
    connection.batch_execute(
        "CREATE TABLE IF NOT EXISTS track_source_metadata (
            track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
            genre TEXT, comment TEXT, rating INTEGER CHECK (rating BETWEEN 0 AND 5)
         );
         CREATE TABLE IF NOT EXISTS track_source_tempos (
            track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
            bpm REAL NOT NULL CHECK (bpm > 0)
         );
         CREATE TABLE IF NOT EXISTS track_added_dates (
            track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
            day TEXT NOT NULL
         );
         CREATE TRIGGER IF NOT EXISTS record_track_date_added AFTER INSERT ON tracks BEGIN
            INSERT INTO track_added_dates (track_id, day) VALUES (new.id, CURRENT_DATE);
         END;",
    )?;
    Ok(())
}

pub(super) fn refresh_source_metadata(
    connection: &mut SqliteConnection,
    id: i64,
    genre: Option<&str>,
    comment: Option<&str>,
    rating: Option<u8>,
) -> Result<()> {
    sql_query(
        "INSERT INTO track_source_metadata (track_id, genre, comment, rating)
         VALUES (?, ?, ?, ?)
         ON CONFLICT (track_id) DO UPDATE SET
           genre = excluded.genre, comment = excluded.comment, rating = excluded.rating",
    )
    .bind::<BigInt, _>(id)
    .bind::<Nullable<Text>, _>(genre)
    .bind::<Nullable<Text>, _>(comment)
    .bind::<Nullable<Integer>, _>(rating.map(i32::from))
    .execute(connection)?;
    Ok(())
}

pub(super) fn table_exists(connection: &mut SqliteConnection, name: &str) -> Result<bool> {
    Ok(
        sql_query("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = ?) AS id")
            .bind::<Text, _>(name)
            .get_result::<Id>(connection)?
            .id
            != 0,
    )
}

pub(super) fn metadata_projection(connection: &mut SqliteConnection) -> Result<(String, String)> {
    let source = table_exists(connection, "track_source_metadata")?;
    let edited = table_exists(connection, "track_metadata_edits")?;
    let aliases = alias_table_exists(connection)?;
    let mut joins = String::new();
    if source {
        joins.push_str(" LEFT JOIN track_source_metadata sm ON sm.track_id = t.id");
    }
    if edited {
        joins.push_str(" LEFT JOIN track_metadata_edits me ON me.track_id = t.id");
    }
    let mut fields = Vec::new();
    for (name, inherited, alias, empty) in [
        ("title", "t.title", "alt.title", "''"),
        ("artist", "t.artist", "alt.artist", "''"),
        ("album", "t.album", "alt.album", "''"),
        (
            "genre",
            if source { "sm.genre" } else { "NULL" },
            "asm.genre",
            "''",
        ),
        (
            "comment",
            if source { "sm.comment" } else { "NULL" },
            "asm.comment",
            "''",
        ),
        (
            "rating",
            if source { "sm.rating" } else { "NULL" },
            "asm.rating",
            "0",
        ),
    ] {
        let inherited = if aliases && inherited != "NULL" {
            let source_join = if alias.starts_with("asm.") {
                "JOIN track_source_metadata asm ON asm.track_id = a.alias_id"
            } else {
                "JOIN tracks alt ON alt.id = a.alias_id"
            };
            format!(
                "coalesce(nullif({inherited}, {empty}), (
                SELECT {alias} FROM duplicate_track_aliases a {source_join}
                WHERE a.canonical_id = t.id AND nullif({alias}, {empty}) IS NOT NULL
                ORDER BY a.alias_id LIMIT 1))"
            )
        } else {
            inherited.to_owned()
        };
        let effective = if edited {
            format!("coalesce(me.{name}, {inherited})")
        } else {
            inherited
        };
        fields.push(format!("nullif({effective}, {empty}) AS {name}"));
    }
    let (color, color_join) = track_color_projection(connection, aliases)?;
    fields.push(color.to_owned());
    fields.push(my_tag_projection(connection)?.to_owned());
    joins.push_str(color_join);
    Ok((fields.join(", "), joins))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rbox::{DeviceLibrary, OneLibrary};

    use super::*;
    use crate::{
        catalog_playlist_tracks, export_catalog_playlist, import_rekordbox_playlist,
        preview_catalog_sync, sync_catalog_playlist,
    };

    #[test]
    fn catalog_metadata_survives_reimport_and_exports_to_both_libraries() -> super::Result<()> {
        let dir = tempfile::tempdir()?;
        let catalog = dir.path().join("wavebox.sqlite");
        let xml = dir.path().join("collection.xml");
        let audio = dir.path().join("One.wav");
        let mut wav = hound::WavWriter::create(
            &audio,
            hound::WavSpec {
                channels: 1,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        for _ in 0..44_100 {
            wav.write_sample(256_i16)?;
        }
        wav.finalize()?;
        let uri = url::Url::from_file_path(&audio).map_err(|_| "fixture audio path is invalid")?;
        let write_xml = |album: &str| {
            fs::write(
                &xml,
                format!(
                    r#"<DJ_PLAYLISTS>
                <COLLECTION Entries="1"><TRACK TrackID="7" Name="From XML" Artist="Old artist" Album="{album}" Genre="Imported genre" Rating="102" Comments="Old note" Location="{uri}"/></COLLECTION>
                <PLAYLISTS><NODE Type="0" Name="ROOT"><NODE Type="1" Name="Set" KeyType="0" Entries="1"><TRACK Key="7"/></NODE></NODE></PLAYLISTS>
                </DJ_PLAYLISTS>"#
                ),
            )
        };
        write_xml("First album")?;
        let playlist = import_rekordbox_playlist(&xml, &catalog, &["Set".into()])?.playlist_id;
        let initial = &catalog_playlist_tracks(&catalog, playlist)?[0];
        assert_eq!(initial.genre.as_deref(), Some("Imported genre"));
        assert_eq!(initial.rating, Some(2));
        let edit = TrackMetadataEdit {
            artist: Some("New artist".into()),
            genre: Some("House".into()),
            comment: Some("Play early".into()),
            rating: Some(4),
            ..Default::default()
        };
        assert!(edit_catalog_metadata(&catalog, &[initial.id, i64::MAX], &edit).is_err());
        assert_eq!(
            catalog_playlist_tracks(&catalog, playlist)?[0].artist,
            initial.artist
        );
        assert_eq!(
            edit_catalog_metadata(&catalog, &[initial.id, initial.id], &edit)?,
            1
        );
        write_xml("Updated album")?;
        import_rekordbox_playlist(&xml, &catalog, &["Set".into()])?;
        let edited = &catalog_playlist_tracks(&catalog, playlist)?[0];
        assert_eq!(edited.artist.as_deref(), Some("New artist"));
        assert_eq!(edited.album.as_deref(), Some("Updated album"));

        let export = export_catalog_playlist(&catalog, playlist, dir.path(), false)?;
        let databases = export.join("PIONEER/rekordbox");
        let mut legacy = DeviceLibrary::new(&databases)?;
        let modern = OneLibrary::from_path(databases.join("exportLibrary.db"))?;
        for track in [
            legacy.get_tracks()?.remove(0),
            modern.get_tracks()?.remove(0),
        ] {
            assert_eq!(track.artist.as_deref(), Some("New artist"));
            assert_eq!(track.album.as_deref(), Some("Updated album"));
            assert_eq!(track.genre.as_deref(), Some("House"));
            assert_eq!(track.rating, Some(4));
            assert_eq!(track.commnt.as_deref(), Some("Play early"));
        }
        let empty_usb = dir.path().join("usb");
        fs::create_dir(&empty_usb)?;
        let stale = preview_catalog_sync(&catalog, playlist, &empty_usb, false)?;
        edit_catalog_metadata(
            &catalog,
            &[edited.id],
            &TrackMetadataEdit {
                comment: Some(String::new()),
                rating: Some(0),
                ..Default::default()
            },
        )?;
        let cleared = &catalog_playlist_tracks(&catalog, playlist)?[0];
        assert_eq!(cleared.comment, None);
        assert_eq!(cleared.rating, None);
        assert!(
            sync_catalog_playlist(stale)
                .unwrap_err()
                .to_string()
                .contains("playlist changed since preview")
        );
        Ok(())
    }
}
