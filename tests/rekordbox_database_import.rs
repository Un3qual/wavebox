use std::{fs, path::Path};

use diesel::{RunQueryDsl, connection::SimpleConnection, sql_query, sql_types::Text};
use rbox::{
    db::{ConnectionOptions, connection::OpenMode},
    masterdb,
};
use wavebox::{
    CueColor, MarkKind, catalog_playlist_tracks, catalog_playlists, catalog_track_preparation,
    import_rekordbox_database,
};

type Result = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn create_database(path: &Path, audio: &Path) -> Result {
    let options = ConnectionOptions {
        open_mode: OpenMode::ReadWriteCreate,
        ..Default::default()
    };
    let mut connection = masterdb::establish_connection(path, &options)?;
    connection.batch_execute(r#"
        CREATE TABLE djmdArtist (ID TEXT, Name TEXT);
        CREATE TABLE djmdAlbum (ID TEXT, Name TEXT);
        CREATE TABLE djmdGenre (ID TEXT, Name TEXT);
        CREATE TABLE djmdKey (ID TEXT, ScaleName TEXT);
        CREATE TABLE djmdContent (
            ID TEXT PRIMARY KEY, Title TEXT, FolderPath TEXT, ArtistID TEXT, AlbumID TEXT, GenreID TEXT,
            KeyID TEXT, Commnt TEXT, Rating INTEGER, ColorID TEXT, AnalysisDataPath TEXT, rb_local_deleted INTEGER, BPM INTEGER
        );
        CREATE TABLE djmdCue (
            ID TEXT, ContentID TEXT, InMsec INTEGER, OutMsec INTEGER, Kind INTEGER, Color INTEGER,
            ColorTableIndex INTEGER, Comment TEXT, ActiveLoop INTEGER, rb_local_deleted INTEGER
        );
        CREATE TABLE djmdPlaylist (ID TEXT, Name TEXT, ParentID TEXT, Attribute INTEGER, Seq INTEGER, rb_local_deleted INTEGER);
        CREATE TABLE djmdSongPlaylist (ID TEXT, PlaylistID TEXT, ContentID TEXT, TrackNo INTEGER, rb_local_deleted INTEGER);
        INSERT INTO djmdArtist VALUES ('a', 'Artist');
        INSERT INTO djmdAlbum VALUES ('b', 'Album');
        INSERT INTO djmdGenre VALUES ('g', 'House');
        INSERT INTO djmdKey VALUES ('k', 'Fm');
        INSERT INTO djmdContent (ID, Title, FolderPath, rb_local_deleted, BPM) VALUES ('22', 'Missing', 'C:\Music\Missing %20.wav', 0, 0), ('33', 'Deleted', NULL, 1, NULL);
        INSERT INTO djmdCue VALUES
            ('1', '11', 1234, -1, 0, 2, 2, 'Memory', 0, 0),
            ('2', '11', 8000, 9250, 8, -1, NULL, 'Hot loop H', 0, 0),
            ('3', '11', 9000, -1, 9, -1, NULL, 'Unsupported', 0, 0);
        INSERT INTO djmdPlaylist VALUES
            ('later', 'Later', 'root', 0, 3, 0),
            ('nested', 'Nested', 'folder', 1, 1, 0),
            ('mix', 'Mix', 'nested', 0, 1, 0),
            ('folder', 'Folder', 'root', 1, 1, 0),
            ('empty', 'Empty folder', 'root', 1, 2, 0);
        INSERT INTO djmdSongPlaylist VALUES
            ('1', 'mix', '11', 3, 0), ('2', 'mix', '11', 1, 0), ('3', 'mix', '22', 2, 0),
            ('4', 'mix', '33', 4, 1);
    "#)?;
    sql_query("INSERT INTO djmdContent VALUES ('11', 'Prepared', ?, 'a', 'b', 'g', 'k', 'Comment', 5, '7', NULL, 0, 12345)")
        .bind::<Text, _>(audio.to_str().unwrap()).execute(&mut connection)?;
    Ok(())
}

#[test]
fn imports_native_database_hierarchy_metadata_and_preparation_read_only() -> Result {
    let directory = tempfile::tempdir()?;
    let unpacked = directory.path().join("backup");
    let library = unpacked.join("rekordbox");
    fs::create_dir_all(&library)?;
    let source = library.join("master.db");
    let media = directory.path().join("Élan.wav");
    fs::write(&media, b"audio reference")?;
    create_database(&source, &media)?;
    let original = fs::read(&source)?;
    let catalog = directory.path().join("catalog.sqlite");
    let report = import_rekordbox_database(&unpacked, &catalog)?;
    assert_eq!((report.tracks, report.playlists, report.missing), (2, 2, 1));
    assert!(
        report
            .warnings
            .iter()
            .any(|issue| issue.kind == "unsupported_position_mark")
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|issue| issue.kind == "empty_playlist_folder")
    );
    let playlists = catalog_playlists(&catalog)?;
    assert_eq!(playlists[1].path, ["Folder", "Nested", "Mix"]);
    assert_eq!(playlists[2].path, ["Later"]);
    let rows = catalog_playlist_tracks(&catalog, playlists[1].id)?;
    assert_eq!(
        rows.iter()
            .map(|row| row.title.as_deref())
            .collect::<Vec<_>>(),
        [Some("Prepared"), Some("Missing"), Some("Prepared")]
    );
    assert_eq!(rows.first().unwrap().artist.as_deref(), Some("Artist"));
    assert_eq!(rows[0].album.as_deref(), Some("Album"));
    assert_eq!(rows[0].genre.as_deref(), Some("House"));
    assert_eq!(rows[0].local_path.as_deref(), media.to_str());
    assert_eq!(rows[1].location, "file:///C:/Music/Missing%20%2520.wav");
    assert_eq!(rows[0].rating, Some(5));
    assert_eq!(rows[0].key_code, Some(17));
    assert_eq!(rows[0].bpm, Some(123.45));
    assert_eq!(rows[1].bpm, None);
    let preparation = catalog_track_preparation(&catalog, rows[0].id)?;
    assert!(preparation.grid.is_empty());
    let marks = preparation.marks;
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[0].color, Some(CueColor::Red));
    assert_eq!(marks[0].start_us, 1_234_000);
    assert_eq!(marks[1].kind, MarkKind::Loop);
    assert_eq!(marks[1].slot, Some(7));
    assert_eq!(marks[1].end_us, Some(9_250_000));
    assert_eq!(
        import_rekordbox_database(&source, &catalog)?.collection_id,
        report.collection_id
    );
    assert_eq!(fs::read(source)?, original);
    assert_eq!(fs::read(media)?, b"audio reference");
    assert_eq!(fs::read_dir(library)?.count(), 1);
    Ok(())
}

#[test]
fn refuses_a_native_database_with_a_journal_before_creating_the_catalog() -> Result {
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("master.db");
    fs::write(&source, b"source")?;
    let wal = directory.path().join("master.db-wal");
    fs::write(&wal, b"uncommitted snapshot")?;
    let catalog = directory.path().join("catalog.sqlite");
    let error = import_rekordbox_database(&source, &catalog).unwrap_err();
    assert!(error.to_string().contains("journal"));
    assert!(!catalog.exists());
    assert_eq!(fs::read(wal)?, b"uncommitted snapshot");
    Ok(())
}

#[test]
fn imports_flat_native_history_in_play_order_with_repeats() -> Result {
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("master.db");
    create_database(&source, &directory.path().join("track.wav"))?;
    let options = ConnectionOptions::default();
    let mut connection = masterdb::establish_connection(&source, &options)?;
    connection.batch_execute(r#"
        CREATE TABLE djmdHistory (ID TEXT, Name TEXT, ParentID TEXT, Attribute INTEGER, Seq INTEGER, rb_local_deleted INTEGER);
        CREATE TABLE djmdSongHistory (ID TEXT, HistoryID TEXT, ContentID TEXT, TrackNo INTEGER, rb_local_deleted INTEGER);
        INSERT INTO djmdHistory VALUES
            ('2', 'Friday', 'root', 0, 2, 0),
            ('folder', 'History Folder', 'root', 1, 3, 0),
            ('1', 'Thursday', 'root', 0, 1, 0),
            ('nested', 'Nested', 'folder', 0, 1, 0);
        INSERT INTO djmdSongHistory VALUES
            ('r3', '2', '11', 4, 0), ('r2', '2', '22', 2, 0), ('r1', '2', '11', 1, 0),
            ('lost', '2', 'missing', 3, 0), ('deleted', '2', '22', 5, 1);
    "#)?;
    drop(connection);
    let catalog = directory.path().join("catalog.sqlite");
    let report = import_rekordbox_database(&source, &catalog)?;
    assert_eq!(report.playlists, 4);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.kind == "unsupported_history_shape")
    );
    assert!(report.warnings.iter().any(
        |warning| warning.kind == "unavailable_history_entry" && warning.track_key == "missing"
    ));
    let lists = catalog_playlists(&catalog)?;
    assert_eq!(lists[3].path, ["Rekordbox History", "Thursday"]);
    assert_eq!(lists[4].path, ["Rekordbox History", "Friday"]);
    let plays = catalog_playlist_tracks(&catalog, lists[4].id)?;
    assert_eq!(
        plays
            .iter()
            .map(|track| track.title.as_deref())
            .collect::<Vec<_>>(),
        [Some("Prepared"), Some("Missing"), Some("Prepared")]
    );
    Ok(())
}
