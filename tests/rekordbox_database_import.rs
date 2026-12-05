use std::{fs, path::Path};

use diesel::{RunQueryDsl, connection::SimpleConnection, sql_query, sql_types::Text};
use rbox::{
    db::{ConnectionOptions, connection::OpenMode},
    masterdb,
};
use wavebox::{
    CueColor, MarkKind, RekordboxMigrationAction, SmartCondition, SmartField, SmartMatchMode,
    SmartOperator, SmartPlaylistRules, catalog_playlist_tracks, catalog_playlists,
    catalog_track_preparation, import_rekordbox_collection, import_rekordbox_database,
    save_smart_playlist_rules,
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
fn imports_nested_native_history_in_play_order_with_repeats() -> Result {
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
            ('subfolder', 'Weekend', 'folder', 1, 1, 0),
            ('nested', 'Nested', 'subfolder', 0, 1, 0);
        INSERT INTO djmdSongHistory VALUES
            ('r3', '2', '11', 4, 0), ('r2', '2', '22', 2, 0), ('r1', '2', '11', 1, 0),
            ('lost', '2', 'missing', 3, 0), ('deleted', '2', '22', 5, 1),
            ('n2', 'nested', '11', 2, 0), ('n1', 'nested', '11', 1, 0);
    "#)?;
    drop(connection);
    let catalog = directory.path().join("catalog.sqlite");
    let report = import_rekordbox_database(&source, &catalog)?;
    assert_eq!(report.playlists, 5);
    assert_eq!(report.rekordbox.history_items_skipped, 0);
    assert!(report.warnings.iter().any(
        |warning| warning.kind == "unavailable_history_entry" && warning.track_key == "missing"
    ));
    let lists = catalog_playlists(&catalog)?;
    assert_eq!(lists[3].path, ["Rekordbox History", "Thursday"]);
    assert_eq!(lists[4].path, ["Rekordbox History", "Friday"]);
    assert_eq!(
        lists[5].path,
        ["Rekordbox History", "History Folder", "Weekend", "Nested"]
    );
    let nested = catalog_playlist_tracks(&catalog, lists[5].id)?;
    assert_eq!(
        nested
            .iter()
            .map(|track| track.title.as_deref())
            .collect::<Vec<_>>(),
        [Some("Prepared"), Some("Prepared")]
    );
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

#[test]
fn migration_reports_the_original_paths_and_dispositions_of_unsupported_items() -> Result {
    use RekordboxMigrationAction::{SkippedHistoryType, SmartPlaylistSnapshot};

    let directory = tempfile::tempdir()?;
    let source = directory.path().join("master.db");
    create_database(&source, &directory.path().join("track.wav"))?;
    let mut connection = masterdb::establish_connection(&source, &ConnectionOptions::default())?;
    connection.batch_execute(r#"
        ALTER TABLE djmdPlaylist ADD COLUMN SmartList TEXT;
        INSERT INTO djmdPlaylist VALUES ('smart', 'Peak Time', 'nested', 4, 2, 0, '<NODE Id="18" LogicalOperator="1" AutomaticUpdate="0"><CONDITION PropertyName="genre" Operator="1" ValueUnit="" ValueLeft="House" ValueRight=""/><CONDITION PropertyName="counter" Operator="3" ValueUnit="" ValueLeft="10" ValueRight=""/></NODE>');
        INSERT INTO djmdSongPlaylist VALUES ('s1', 'smart', '11', 1, 0), ('s2', 'smart', '11', 2, 0), ('s3', 'smart', 'missing', 3, 0);
        CREATE TABLE djmdHistory (ID TEXT, Name TEXT, ParentID TEXT, Attribute INTEGER, Seq INTEGER, rb_local_deleted INTEGER);
        CREATE TABLE djmdSongHistory (ID TEXT, HistoryID TEXT, ContentID TEXT, TrackNo INTEGER, rb_local_deleted INTEGER);
        INSERT INTO djmdHistory VALUES ('weekend', 'Weekend', 'root', 1, 1, 0), ('nested-gig', 'Late Set', 'weekend', 3, 1, 0);
        INSERT INTO djmdSongHistory VALUES ('h1', 'nested-gig', '11', 1, 0);
    "#)?;
    drop(connection);
    let catalog = directory.path().join("catalog.sqlite");
    let source_bytes = fs::read(&source)?;
    let report = import_rekordbox_database(&source, &catalog)?.rekordbox;
    assert_eq!(report.smart_playlists_snapshotted, 1);
    assert_eq!(report.history_items_skipped, 1);
    let smart = report
        .items
        .iter()
        .find(|item| item.action == SmartPlaylistSnapshot)
        .unwrap();
    assert_eq!(smart.source_id, "smart");
    assert_eq!(smart.path, ["Folder", "Nested", "Peak Time"]);
    assert_eq!((smart.entries, smart.rule_count), (2, Some(2)));
    assert!(
        smart
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("Condition 2") && reason.contains("counter"))
    );
    let nested = report
        .items
        .iter()
        .find(|item| item.action == SkippedHistoryType)
        .unwrap();
    assert_eq!(nested.path, ["Weekend", "Late Set"]);
    assert_eq!(nested.entries, 1);
    let playlists = catalog_playlists(&catalog)?;
    let snapshot = playlists
        .iter()
        .find(|playlist| playlist.path == smart.path)
        .unwrap();
    assert_eq!(catalog_playlist_tracks(&catalog, snapshot.id)?.len(), 2);
    assert_eq!(fs::read(&source)?, source_bytes);
    Ok(())
}

#[test]
fn native_smart_rules_use_hundredths_and_source_dates_and_keep_catalog_edits() -> Result {
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("master.db");
    create_database(&source, &directory.path().join("track.wav"))?;
    let mut connection = masterdb::establish_connection(&source, &ConnectionOptions::default())?;
    connection.batch_execute(r#"
        ALTER TABLE djmdContent ADD COLUMN StockDate TEXT;
        ALTER TABLE djmdContent ADD COLUMN LabelID TEXT;
        ALTER TABLE djmdContent ADD COLUMN DJPlayCount INTEGER;
        CREATE TABLE djmdLabel (ID TEXT, Name TEXT);
        INSERT INTO djmdLabel VALUES ('label', 'Fictional Records');
        UPDATE djmdContent SET StockDate = '2024-02-29', DJPlayCount = 7, LabelID = 'label' WHERE ID = '11';
        ALTER TABLE djmdPlaylist ADD COLUMN SmartList TEXT;
        INSERT INTO djmdPlaylist VALUES ('18', 'Peak Time', 'nested', 4, 2, 0,
           '<NODE Id="18" LogicalOperator="1" AutomaticUpdate="0"><CONDITION PropertyName="bpm" Operator="5" ValueUnit="" ValueLeft="12345" ValueRight="12800"/><CONDITION PropertyName="stockDate" Operator="1" ValueUnit="" ValueLeft="2024-02-29" ValueRight=""/></NODE>');
    "#)?;
    drop(connection);
    let catalog = directory.path().join("catalog.sqlite");
    let report = import_rekordbox_database(&source, &catalog)?;
    assert_eq!(report.rekordbox.smart_playlists_snapshotted, 0);
    let playlists = catalog_playlists(&catalog)?;
    let smart = playlists
        .iter()
        .find(|playlist| playlist.path.last().is_some_and(|name| name == "Peak Time"))
        .unwrap();
    let rules = smart.smart_rules.as_ref().unwrap();
    assert_eq!(rules.conditions[0].operator, SmartOperator::Between);
    assert_eq!(rules.conditions[0].value, "123.45");
    assert_eq!(rules.conditions[0].end.as_deref(), Some("128"));
    let rows = catalog_playlist_tracks(&catalog, smart.id)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].date_added.as_deref(), Some("2024-02-29"));
    assert_eq!(rows[0].label.as_deref(), Some("Fictional Records"));
    assert_eq!(rows[0].play_count, Some(7));
    assert_eq!(rows[0].title.as_deref(), Some("Prepared"));
    let edited = SmartPlaylistRules::from_conditions(
        SmartMatchMode::Any,
        vec![SmartCondition::new(
            SmartField::Title,
            SmartOperator::Is,
            "Missing",
        )],
    )?;
    save_smart_playlist_rules(&catalog, smart.id, &edited)?;
    let unrelated = directory.path().join("unrelated.xml");
    fs::write(
        &unrelated,
        r#"<DJ_PLAYLISTS><COLLECTION Entries="1">
      <TRACK TrackID="1" Name="Missing" Location="file:///tmp/unrelated.wav"/>
    </COLLECTION></DJ_PLAYLISTS>"#,
    )?;
    import_rekordbox_collection(&unrelated, &catalog)?;
    import_rekordbox_database(&source, &catalog)?;
    let after = catalog_playlist_tracks(&catalog, smart.id)?;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].title.as_deref(), Some("Missing"));
    Ok(())
}

#[test]
fn native_any_rules_match_each_supported_condition_and_refresh_to_saved_entries() -> Result {
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("master.db");
    create_database(&source, &directory.path().join("track.wav"))?;
    let mut connection = masterdb::establish_connection(&source, &ConnectionOptions::default())?;
    connection.batch_execute(r#"
        ALTER TABLE djmdPlaylist ADD COLUMN SmartList TEXT;
        INSERT INTO djmdPlaylist VALUES ('18', 'Either', 'root', 4, 4, 0,
           '<NODE Id="18" LogicalOperator="2" AutomaticUpdate="0"><CONDITION PropertyName="name" Operator="10" ValueUnit="" ValueLeft="Miss" ValueRight=""/><CONDITION PropertyName="key" Operator="1" ValueUnit="" ValueLeft="Fm" ValueRight=""/></NODE>');
        INSERT INTO djmdSongPlaylist VALUES ('snapshot', '18', '11', 1, 0);
    "#)?;
    drop(connection);
    let catalog = directory.path().join("catalog.sqlite");
    let report = import_rekordbox_database(&source, &catalog)?;
    assert_eq!(report.rekordbox.smart_playlists_translated, 1);
    let lists = catalog_playlists(&catalog)?;
    let list = lists.iter().find(|list| list.path == ["Either"]).unwrap();
    let rules = list.smart_rules.as_ref().unwrap();
    assert_eq!(rules.match_mode, SmartMatchMode::Any);
    assert_eq!(catalog_playlist_tracks(&catalog, list.id)?.len(), 2);

    let mut connection = masterdb::establish_connection(&source, &ConnectionOptions::default())?;
    connection
        .batch_execute("UPDATE djmdPlaylist SET SmartList = 'invalid xml' WHERE ID = '18'")?;
    drop(connection);
    let report = import_rekordbox_database(&source, &catalog)?;
    assert_eq!(report.rekordbox.smart_playlists_snapshotted, 1);
    let lists = catalog_playlists(&catalog)?;
    assert!(
        lists
            .iter()
            .find(|playlist| playlist.id == list.id)
            .unwrap()
            .smart_rules
            .is_none()
    );
    let rows = catalog_playlist_tracks(&catalog, list.id)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title.as_deref(), Some("Prepared"));
    Ok(())
}

fn write_backup_zip(path: &Path, files: &[(&str, &[u8])]) -> Result {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(fs::File::create(path)?);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in files {
        zip.start_file(*name, options)?;
        zip.write_all(bytes)?;
    }
    zip.finish()?;
    Ok(())
}

#[test]
fn imports_a_backup_zip_with_matched_analysis_and_keeps_its_source_identity() -> Result {
    use rbox::anlz::{Anlz, BeatGrid};
    let root = tempfile::tempdir()?;
    let raw_database = root.path().join("source.db");
    create_database(&raw_database, &root.path().join("unavailable.wav"))?;
    let dat = "PIONEER/USBANLZ/378/38188-2cab-4c9e-b555-af14893be959/ANLZ0000.DAT";
    let absent = "PIONEER/USBANLZ/999/absent-analysis/ANLZ0000.DAT";
    let mut connection =
        masterdb::establish_connection(&raw_database, &ConnectionOptions::default())?;
    for (id, name) in [("11", dat), ("22", absent)] {
        sql_query("UPDATE djmdContent SET AnalysisDataPath = ? WHERE id = ?")
            .bind::<Text, _>(format!("/{name}"))
            .bind::<Text, _>(id)
            .execute(&mut connection)?;
    }
    drop(connection);
    let analysis = root.path().join("ANLZ0000.DAT");
    let mut anlz = Anlz::new_dat(&analysis)?;
    anlz.set_beat_grid(BeatGrid::new_static_bpm(120.0, 250, 2_000)?)?;
    anlz.dump_copy(&analysis)?;
    let database_bytes = fs::read(&raw_database)?;
    let expected_dat = fs::read(analysis)?;
    let zip = root.path().join("rekordbox_bak.ZIP");
    write_backup_zip(
        &zip,
        &[
            ("master.db", &database_bytes),
            (&format!("share/{dat}"), &expected_dat),
            ("rekordbox_bak/Copied Music.wav", b"optional audio"),
        ],
    )?;
    let initial_zip = fs::read(&zip)?;
    let catalog = root.path().join("catalog.sqlite");
    let first = import_rekordbox_database(&zip, &catalog)?;
    assert_eq!((first.tracks, first.playlists, first.missing), (2, 2, 2));
    assert!(
        first
            .warnings
            .iter()
            .any(|warning| warning.track_key == "22" && warning.kind == "beatgrid_unavailable")
    );
    let rows = catalog_playlist_tracks(&catalog, first.collection_id)?;
    let track = rows
        .iter()
        .find(|track| track.title.as_deref() == Some("Prepared"))
        .unwrap();
    let grid = catalog_track_preparation(&catalog, track.id)?.grid;
    assert_eq!(grid.len(), 1);
    assert_eq!((grid[0].bpm, grid[0].start_us), (120.0, 250_000));
    assert_eq!(
        catalog_playlists(&catalog)?[0].source,
        zip.canonicalize()?.display().to_string()
    );
    assert_eq!(
        import_rekordbox_database(&zip, &catalog)?.collection_id,
        first.collection_id
    );
    assert_eq!(fs::read(&zip)?, initial_zip);
    assert!(!root.path().join("rekordbox_bak").exists());
    Ok(())
}

#[test]
fn rejects_unsafe_or_partial_backup_archives_before_creating_the_catalog() -> Result {
    let root = tempfile::tempdir()?;
    let zip = root.path().join("backup.zip");
    let catalog = root.path().join("catalog.sqlite");
    for (entries, diagnostic) in [
        (&[("music.wav", &b"foo"[..])][..], "master.db at its root"),
        (
            &[("master.db", &b"foo"[..]), ("MASTER.DB", &b"foo"[..])][..],
            "duplicate",
        ),
        (
            &[("master.db", &b"foo"[..]), ("master.db-wal", &b"foo"[..])][..],
            "journal",
        ),
        (
            &[("master.db", &b"foo"[..]), ("../unwanted.wav", &b"foo"[..])][..],
            "unsafe",
        ),
    ] {
        write_backup_zip(&zip, entries)?;
        let error = import_rekordbox_database(&zip, &catalog).unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert!(!catalog.exists());
    }
    fs::write(&zip, b"PK\x03\x04unfinished archive")?;
    assert!(import_rekordbox_database(&zip, &catalog).is_err());
    assert!(!catalog.exists());
    Ok(())
}
