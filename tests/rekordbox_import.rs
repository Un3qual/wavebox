#[path = "support/audio.rs"]
mod test_audio;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use diesel::{Connection, QueryableByName, RunQueryDsl, SqliteConnection, sql_query};
use serde_json::Value;
use tempfile::TempDir;

const XML: &str = include_str!("fixtures/rekordbox-playlist.xml");

struct Fixture {
    directory: TempDir,
    xml: PathBuf,
    audio: PathBuf,
    catalog: PathBuf,
    original: String,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let xml = root.join("source.xml");
        let audio = root.join("Élan %20.wav");
        let catalog = root.join("catalog.sqlite");
        let location = url::Url::from_directory_path(root).unwrap();
        let original = XML.replace("@MEDIA@", location.path().trim_matches('/'));
        fs::write(&xml, &original).unwrap();
        test_audio::write_wav(&audio, 1, 44_100, [1_i16]).unwrap();
        Self {
            directory,
            xml,
            audio,
            catalog,
            original,
        }
    }

    fn import(&self) -> Output {
        self.import_path(&self.xml, &["Test & Sets", "A/B"])
    }

    fn import_path(&self, xml: &Path, playlist: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wavebox-import-playlist"))
            .arg(xml)
            .arg(&self.catalog)
            .args(playlist)
            .output()
            .unwrap()
    }

    fn connect(&self) -> SqliteConnection {
        SqliteConnection::establish(self.catalog.to_str().unwrap()).unwrap()
    }
}

#[derive(QueryableByName, Debug, PartialEq, Eq)]
struct TextValue {
    #[diesel(sql_type = diesel::sql_types::Text)]
    value: String,
}

fn rows(fixture: &Fixture, query: &str) -> Vec<String> {
    sql_query(query)
        .load::<TextValue>(&mut fixture.connect())
        .unwrap()
        .into_iter()
        .map(|row| row.value)
        .collect()
}

fn entries(fixture: &Fixture) -> Vec<String> {
    rows(fixture, "SELECT p.id || ':' || e.position || ':' || t.id || ':' || t.external_key AS value
        FROM playlist_entries e JOIN playlists p ON p.id=e.playlist_id JOIN tracks t ON t.id=e.track_id
        ORDER BY p.id, e.position")
}

fn marks(fixture: &Fixture) -> Vec<String> {
    rows(
        fixture,
        "SELECT kind || ':' || ifnull(slot,'memory') || ':' || start_us || ':' ||
        ifnull(end_us,'-') || ':' || name AS value FROM position_marks ORDER BY track_id, ordinal",
    )
}

fn grids(fixture: &Fixture) -> Vec<String> {
    rows(
        fixture,
        "SELECT start_us || ':' || bpm || ':' || meter || ':' || beat AS value
        FROM grid_anchors ORDER BY track_id, ordinal",
    )
}

fn succeeded(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn catalog_tracks_reads_each_id_including_unlisted_native_audio() {
    use wavebox::{
        MusicalKey, PlaylistEntrySelection, PreparationEdit, add_local_audio,
        catalog_playlist_tracks, catalog_track_preparation, catalog_tracks, create_native_playlist,
        remove_playlist_entries, save_detected_key, save_track_preparation,
    };

    let fixture = Fixture::new();
    let report = succeeded(fixture.import());
    let imported = report["playlist_id"].as_i64().unwrap();
    let rows = catalog_playlist_tracks(&fixture.catalog, imported).unwrap();
    let [first, second, repeated] = rows.as_slice() else {
        panic!("expected three playlist entries");
    };
    assert_eq!(first.id, repeated.id);
    assert_eq!(
        catalog_tracks(&fixture.catalog)
            .unwrap()
            .iter()
            .map(|track| (track.id, track.bpm, track.key_code))
            .collect::<Vec<_>>(),
        [(first.id, Some(120.0), None), (second.id, None, None)],
    );

    let native = create_native_playlist(&fixture.catalog, "Native").unwrap();
    add_local_audio(
        &fixture.catalog,
        native,
        std::slice::from_ref(&fixture.audio),
    )
    .unwrap();
    let local = catalog_playlist_tracks(&fixture.catalog, native).unwrap()[0].id;
    remove_playlist_entries(
        &fixture.catalog,
        native,
        &[PlaylistEntrySelection {
            position: 0,
            track_id: local,
        }],
    )
    .unwrap();

    let key = MusicalKey::from_code(7).unwrap();
    save_detected_key(&fixture.catalog, first.id, &fixture.audio, key).unwrap();
    let preparation = catalog_track_preparation(&fixture.catalog, first.id).unwrap();
    let mut grid = preparation.grid.clone();
    grid[0].bpm = 128.5;
    save_track_preparation(
        &fixture.catalog,
        first.id,
        PreparationEdit::Grid {
            before: &preparation.grid,
            after: &grid,
        },
    )
    .unwrap();
    assert_eq!(
        catalog_tracks(&fixture.catalog)
            .unwrap()
            .iter()
            .map(|track| (track.id, track.bpm, track.key_code))
            .collect::<Vec<_>>(),
        [
            (first.id, Some(128.5), Some(key.code())),
            (second.id, None, None),
            (local, None, None)
        ],
    );
}

#[test]
fn adding_a_hot_cue_keeps_existing_cues_and_never_replaces_an_occupied_pad() {
    use wavebox::{
        MarkKind, PositionMark, PreparationEdit, catalog_playlist_tracks,
        catalog_track_preparation, save_track_preparation,
    };

    let fixture = Fixture::new();
    let report = succeeded(fixture.import());
    let id = catalog_playlist_tracks(&fixture.catalog, report["playlist_id"].as_i64().unwrap())
        .unwrap()[0]
        .id;
    let original = catalog_track_preparation(&fixture.catalog, id).unwrap();
    let add = |slot, position_us| {
        save_track_preparation(
            &fixture.catalog,
            id,
            PreparationEdit::AddHotCue { slot, position_us },
        )
    };

    let saved = add(3, 750_000).unwrap();
    let mut expected = original.clone();
    expected.marks.push(PositionMark {
        name: String::new(),
        kind: MarkKind::Cue,
        slot: Some(3),
        start_us: 750_000,
        end_us: None,
        color: None,
    });
    assert_eq!(saved, expected);
    for existing in [0, 3, 7] {
        assert_eq!(add(existing, 900_000).unwrap(), expected);
    }
    assert!(add(8, 0).is_err());
    assert!(add(4, -1).is_err());
    assert_eq!(
        catalog_track_preparation(&fixture.catalog, id).unwrap(),
        expected
    );
}

#[test]
fn saved_loop_is_recalled_with_its_endpoints_and_unrelated_marks() {
    use wavebox::{
        MarkKind, PositionMark, PreparationEdit, catalog_playlist_tracks,
        catalog_track_preparation, save_track_preparation,
    };
    let fixture = Fixture::new();
    let report = succeeded(fixture.import());
    let id = catalog_playlist_tracks(&fixture.catalog, report["playlist_id"].as_i64().unwrap())
        .unwrap()[0]
        .id;
    let original = catalog_track_preparation(&fixture.catalog, id).unwrap();
    let mut marks = original.marks.clone();
    marks.push(PositionMark {
        name: "Loop test".into(),
        kind: MarkKind::Loop,
        slot: None,
        start_us: 1_000_000,
        end_us: Some(2_000_000),
        color: None,
    });
    save_track_preparation(
        &fixture.catalog,
        id,
        PreparationEdit::Marks {
            before: &original.marks,
            after: &marks,
        },
    )
    .unwrap();
    let reopened = catalog_track_preparation(&fixture.catalog, id).unwrap();
    assert_eq!(reopened.marks, marks);
    assert_eq!(reopened.grid, original.grid);
}

#[test]
fn preparation_edits_reopen_and_survive_a_source_refresh() {
    use wavebox::{
        PreparationEdit, catalog_playlist_tracks, catalog_track_preparation, save_track_preparation,
    };

    let fixture = Fixture::new();
    let report = succeeded(fixture.import());
    let playlist_id = report["playlist_id"].as_i64().unwrap();
    let id = catalog_playlist_tracks(&fixture.catalog, playlist_id).unwrap()[0].id;
    let before = catalog_track_preparation(&fixture.catalog, id).unwrap();
    assert_eq!(before.marks[0].start_us, 1_250_000);
    assert_eq!(before.grid.len(), 2);

    let mut edited = before.clone();
    edited.marks[0].start_us = 2_125_000;
    let saved = save_track_preparation(
        &fixture.catalog,
        id,
        PreparationEdit::Marks {
            before: &before.marks,
            after: &edited.marks,
        },
    )
    .unwrap();
    assert_eq!(saved, edited);
    assert_eq!(
        catalog_track_preparation(&fixture.catalog, id).unwrap(),
        edited
    );

    let source_update = fixture
        .original
        .replace("Start=\"1.250\"", "Start=\"1.500\"")
        .replace("Bpm=\"120\"", "Bpm=\"122.12345678901234\"");
    fs::write(&fixture.xml, source_update).unwrap();
    succeeded(fixture.import());
    let refreshed = catalog_track_preparation(&fixture.catalog, id).unwrap();
    assert_eq!(refreshed.marks, edited.marks);
    assert_eq!(refreshed.grid[0].bpm, 122.12345678901234);
    assert!(marks(&fixture).contains(&"cue:0:1500000:-:First".to_owned()));

    let mut grid_edit = refreshed.clone();
    grid_edit.grid[0].bpm = 127.32824752839609;
    let saved = save_track_preparation(
        &fixture.catalog,
        id,
        PreparationEdit::Grid {
            before: &refreshed.grid,
            after: &grid_edit.grid,
        },
    )
    .unwrap();
    assert_eq!(saved.grid[1], before.grid[1]);
    assert_eq!(
        catalog_track_preparation(&fixture.catalog, id).unwrap(),
        saved
    );
    let mut next_edit = saved.clone();
    next_edit.grid[0].bpm = 123.25;
    let saved = save_track_preparation(
        &fixture.catalog,
        id,
        PreparationEdit::Grid {
            before: &saved.grid,
            after: &next_edit.grid,
        },
    )
    .unwrap();
    assert_eq!(
        catalog_playlist_tracks(&fixture.catalog, playlist_id).unwrap()[0].bpm,
        Some(123.25)
    );

    assert!(
        save_track_preparation(
            &fixture.catalog,
            id,
            PreparationEdit::Grid {
                before: &refreshed.grid,
                after: &refreshed.grid,
            }
        )
        .is_err()
    );
    assert_eq!(
        catalog_track_preparation(&fixture.catalog, id).unwrap(),
        saved
    );
}

#[test]
fn reopens_ordered_metadata_cues_loops_and_grid() {
    let fixture = Fixture::new();
    let audio = fs::read(&fixture.audio).unwrap();
    let report = succeeded(fixture.import());
    assert_eq!(report["entries"], 3);
    assert_eq!(report["tracks"], 2);
    assert!(
        report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| { warning["track_key"] == "7" && warning["kind"] == "missing_media" })
    );

    let playlist = entries(&fixture);
    assert_eq!(
        playlist
            .iter()
            .map(|entry| entry.rsplit(':').next().unwrap())
            .collect::<Vec<_>>(),
        ["42", "7", "42"]
    );
    assert_eq!(playlist[0].split(':').nth(2), playlist[2].split(':').nth(2));
    assert_eq!(
        rows(
            &fixture,
            "SELECT title || ':' || artist || ':' || album AS value FROM tracks WHERE external_key='42'"
        ),
        ["Élan & Friends:Mina:Night Set"]
    );
    assert_eq!(
        marks(&fixture),
        [
            "cue:0:1250000:-:First",
            "cue:memory:2250000:-:Memory",
            "loop:memory:3000000:4500000:Saved",
            "loop:7:5000000:6500000:Hot loop"
        ]
    );
    assert_eq!(
        grids(&fixture),
        ["25000:120.0:4/4:1", "5250000:124.5:3/4:2"]
    );
    assert_eq!(fs::read_to_string(&fixture.xml).unwrap(), fixture.original);
    assert_eq!(fs::read(&fixture.audio).unwrap(), audio);

    let paths = wavebox::rekordbox_playlist_paths(&fixture.xml).unwrap();
    assert_eq!(
        paths,
        [
            vec!["Test & Sets", "A/B"],
            vec!["Test & Sets", "Empty"],
            vec!["Other", "A/B"]
        ]
    );
    let playlists = wavebox::catalog_playlists(&fixture.catalog).unwrap();
    assert_eq!(playlists.len(), 1);
    assert_eq!(playlists[0].path, ["Test & Sets", "A/B"]);
    let tracks = wavebox::catalog_playlist_tracks(&fixture.catalog, playlists[0].id).unwrap();
    assert_eq!(tracks[0].id, tracks[2].id);
    assert_eq!(tracks[0].bpm, Some(120.0));
    assert_eq!(
        tracks[0].local_path.as_deref().map(Path::new),
        Some(fixture.audio.as_path())
    );
    assert_eq!(tracks[1].title.as_deref(), Some("Missing"));
}

#[test]
fn reruns_keep_ids_and_refresh_only_the_selected_import() {
    let fixture = Fixture::new();
    succeeded(fixture.import());
    succeeded(fixture.import_path(&fixture.xml, &["Other", "A/B"]));
    let second_source = fixture.directory.path().join("different.xml");
    fs::write(&second_source, &fixture.original).unwrap();
    succeeded(fixture.import_path(&second_source, &["Test & Sets", "A/B"]));
    let previous = entries(&fixture);
    assert_ne!(previous[0].split(':').nth(2), previous[5].split(':').nth(2));
    let previous_marks = marks(&fixture);
    succeeded(fixture.import());
    assert_eq!(entries(&fixture), previous);
    assert_eq!(marks(&fixture), previous_marks);

    let edited = fixture
        .original
        .replace("Start=\"1.250\"", "Start=\"1.5\"")
        .replace(
            "<TRACK Key=\"42\"/><TRACK Key=\"7\"/>",
            "<TRACK Key=\"7\"/><TRACK Key=\"42\"/>",
        );
    fs::write(&fixture.xml, edited).unwrap();
    succeeded(fixture.import());
    let updated = entries(&fixture);
    assert_eq!(updated[0].rsplit(':').next(), Some("7"));
    assert_eq!(updated[1].split(':').nth(2), previous[0].split(':').nth(2));
    assert_eq!(updated[3..], previous[3..]);
    assert_eq!(marks(&fixture)[0], "cue:0:1500000:-:First");
    assert_eq!(marks(&fixture)[4..], previous_marks[4..]);
}

#[test]
fn selected_refresh_ignores_invalid_unrelated_rows_and_preserves_collection_metadata() {
    let fixture = Fixture::new();
    let source = fixture
        .original
        .replace("TrackID=\"42\"", "TrackID=\"42\" Label=\"Original\"");
    fs::write(&fixture.xml, &source).unwrap();
    wavebox::import_rekordbox_collection(&fixture.xml, &fixture.catalog).unwrap();
    let playlists = || {
        wavebox::catalog_playlists(&fixture.catalog)
            .unwrap()
            .into_iter()
            .map(|playlist| (playlist.id, playlist.path))
            .collect::<Vec<_>>()
    };
    let before = playlists();
    let previous_entries = entries(&fixture);

    fs::write(
        &fixture.xml,
        source
            .replace("TrackID=\"9\"", "UnknownID=\"9\"")
            .replace("KeyType=\"1\"", "KeyType=\"unsupported\"")
            .replace("Label=\"Original\"", "Label=\"Updated\""),
    )
    .unwrap();
    assert!(wavebox::import_rekordbox_collection(&fixture.xml, &fixture.catalog).is_err());
    let report = succeeded(fixture.import());
    assert_eq!(report["playlist_id"], before[1].0);
    assert_eq!(report["warnings"][1]["kind"], "missing_media");
    assert_eq!(playlists(), before);
    assert_eq!(entries(&fixture), previous_entries);
    assert_eq!(
        rows(
            &fixture,
            "SELECT label AS value FROM rekordbox_track_metadata"
        ),
        ["Original"]
    );
}

#[test]
fn rejects_unrelated_databases_and_rolls_back_failed_refreshes() {
    let fixture = Fixture::new();
    sql_query("CREATE TABLE unrelated(name TEXT)")
        .execute(&mut fixture.connect())
        .unwrap();
    assert!(!fixture.import().status.success());
    let tables = rows(
        &fixture,
        "SELECT name AS value FROM sqlite_schema WHERE type='table'",
    );
    assert_eq!(tables, ["unrelated"]);

    let fixture = Fixture::new();
    sql_query("VACUUM").execute(&mut fixture.connect()).unwrap();
    let unrelated = fs::read(&fixture.catalog).unwrap();
    assert!(!fixture.import().status.success());
    assert_eq!(fs::read(&fixture.catalog).unwrap(), unrelated);

    let fixture = Fixture::new();
    fs::write(&fixture.audio, b"").unwrap();
    assert!(
        wavebox::import_rekordbox_playlist(
            &fixture.xml,
            &fixture.audio,
            &["Test & Sets".into(), "A/B".into()]
        )
        .is_err()
    );
    assert_eq!(fs::read(&fixture.audio).unwrap(), b"");

    let fixture = Fixture::new();
    succeeded(fixture.import());
    let previous = (entries(&fixture), marks(&fixture), grids(&fixture));
    fs::write(&fixture.xml, "<truncated>").unwrap();
    assert!(!fixture.import().status.success());
    assert_eq!(
        (entries(&fixture), marks(&fixture), grids(&fixture)),
        previous
    );

    fs::write(
        &fixture.xml,
        fixture.original.replace("Night Set", "Changed"),
    )
    .unwrap();
    sql_query(
        "CREATE TRIGGER fail_refresh BEFORE INSERT ON grid_anchors
        BEGIN SELECT RAISE(ABORT, 'test rollback'); END",
    )
    .execute(&mut fixture.connect())
    .unwrap();
    let failed = fixture.import();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("test rollback"));
    assert_eq!(
        (entries(&fixture), marks(&fixture), grids(&fixture)),
        previous
    );
    assert_eq!(
        rows(
            &fixture,
            "SELECT album AS value FROM tracks WHERE external_key='42'"
        ),
        ["Night Set"]
    );
}

#[test]
fn a_detected_grid_cannot_replace_a_grid_or_use_a_stale_audio_path() {
    use wavebox::{
        GridAnchor, PreparationEdit, add_local_audio, catalog_playlist_tracks,
        catalog_track_preparation, create_native_playlist, save_track_preparation,
    };

    let fixture = Fixture::new();
    let playlist = create_native_playlist(&fixture.catalog, "Local tracks").unwrap();
    assert_eq!(
        add_local_audio(
            &fixture.catalog,
            playlist,
            std::slice::from_ref(&fixture.audio)
        )
        .unwrap()
        .added,
        1
    );
    let track = &catalog_playlist_tracks(&fixture.catalog, playlist).unwrap()[0];
    let path = Path::new(track.local_path.as_deref().unwrap());
    let anchor = GridAnchor {
        start_us: 100_000,
        bpm: 124.0,
        meter: "4/4".to_owned(),
        beat: 1,
    };
    let incorrect = fixture.directory.path().join("moved.wav");
    assert!(
        save_track_preparation(
            &fixture.catalog,
            track.id,
            PreparationEdit::DetectedGrid {
                media: &incorrect,
                anchor: &anchor
            }
        )
        .is_err()
    );
    assert!(
        catalog_track_preparation(&fixture.catalog, track.id)
            .unwrap()
            .grid
            .is_empty()
    );
    let manual = GridAnchor {
        bpm: 128.0,
        ..anchor.clone()
    };
    save_track_preparation(
        &fixture.catalog,
        track.id,
        PreparationEdit::Grid {
            before: &[],
            after: std::slice::from_ref(&manual),
        },
    )
    .unwrap();
    assert!(
        save_track_preparation(
            &fixture.catalog,
            track.id,
            PreparationEdit::DetectedGrid {
                media: path,
                anchor: &anchor
            }
        )
        .is_err()
    );
    assert_eq!(
        catalog_track_preparation(&fixture.catalog, track.id)
            .unwrap()
            .grid,
        [manual]
    );
}
