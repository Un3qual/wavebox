use std::{fs, path::Path};

use roxmltree::{Document, Node};
use wavebox::{
    CueColor, GridAnchor, MarkKind, MusicalKey, PositionMark, PreparationEdit, SmartCondition,
    SmartField, SmartOperator, SmartPlaylistRules, TrackMetadataEdit, catalog_track_preparation,
    catalog_tracks, create_native_folder, create_smart_playlist, edit_catalog_metadata,
    export_rekordbox_collection, import_rekordbox_collection, rekordbox_playlist_paths,
    save_detected_key, save_track_preparation,
};

const FIXTURE: &str = include_str!("fixtures/rekordbox-playlist.xml");
type Result = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn child<'a, 'input>(parent: Node<'a, 'input>, name: &str) -> Node<'a, 'input> {
    parent
        .children()
        .find(|node| node.has_tag_name(name))
        .unwrap()
}

fn import_fixture(root: &Path, catalog: &Path) -> Result {
    let source = root.join("input.xml");
    let url = url::Url::from_file_path(root).unwrap();
    fs::write(
        &source,
        FIXTURE
            .replace("@MEDIA@", url.path().trim_matches('/'))
            .replace(
                "Name=\"Missing\"",
                "Name=\"Missing\" AverageBpm=\"120,25\" Tonality=\"8A\" DateAdded=\"2024-02-29\" Label=\"A &amp; B Records\" PlayCount=\"7\"",
            ),
    )?;
    import_rekordbox_collection(&source, catalog)?;
    Ok(())
}

#[test]
fn exports_collection_tracks_effective_preparation_and_nested_order() -> Result {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite");
    fs::write(dir.path().join("Élan %20.wav"), b"audio reference")?;
    import_fixture(dir.path(), &catalog)?;
    let empty_folder = create_native_folder(&catalog, "Later", &[])?;
    create_native_folder(&catalog, "Ideas", &empty_folder)?;
    let track = catalog_tracks(&catalog)?
        .into_iter()
        .find(|track| track.title.as_deref() == Some("Élan & Friends"))
        .unwrap();
    let original = catalog_track_preparation(&catalog, track.id)?;
    let marks = [
        PositionMark {
            name: "Hot <&\"cue>".into(),
            kind: MarkKind::Cue,
            slot: Some(7),
            start_us: 1_234_567,
            end_us: None,
            color: Some(CueColor::Blue),
        },
        PositionMark {
            name: "Memory".into(),
            kind: MarkKind::Cue,
            slot: None,
            start_us: 2_000_000,
            end_us: None,
            color: None,
        },
        PositionMark {
            name: "Loop".into(),
            kind: MarkKind::Loop,
            slot: None,
            start_us: 3_000_000,
            end_us: Some(4_500_001),
            color: None,
        },
    ];
    let grid = [
        GridAnchor {
            start_us: -12_345,
            bpm: 127.5,
            meter: "4/4".into(),
            beat: 1,
        },
        GridAnchor {
            start_us: 2_432_109,
            bpm: 128.1,
            meter: "3/4".into(),
            beat: 2,
        },
    ];
    save_track_preparation(
        &catalog,
        track.id,
        PreparationEdit::Marks {
            before: &original.marks,
            after: &marks,
        },
    )?;
    save_track_preparation(
        &catalog,
        track.id,
        PreparationEdit::Grid {
            before: &original.grid,
            after: &grid,
        },
    )?;
    edit_catalog_metadata(
        &catalog,
        &[track.id],
        &TrackMetadataEdit {
            comment: Some("Line one\nLine two\t<&\" ".into()),
            rating: Some(4),
            ..Default::default()
        },
    )?;
    save_detected_key(
        &catalog,
        track.id,
        &dir.path().join("Élan %20.wav"),
        MusicalKey::from_code(17).unwrap(),
    )?;

    let output = dir.path().join("export.xml");
    let report = export_rekordbox_collection(&catalog, &output)?;
    assert_eq!(
        (
            report.tracks,
            report.playlists,
            report.missing_media,
            report.unavailable_media
        ),
        (3, 3, 1, 1)
    );
    let text = fs::read_to_string(&output)?;
    let xml = Document::parse(&text)?;
    let root = xml.root_element();
    assert_eq!(root.attribute("Version"), Some("1.0.0"));
    let collection = child(root, "COLLECTION");
    assert_eq!(collection.attribute("Entries"), Some("3"));
    let exported = collection
        .children()
        .find(|node| node.attribute("Name") == Some("Élan & Friends"))
        .unwrap();
    assert_eq!(exported.attribute("Rating"), Some("204"));
    assert_eq!(exported.attribute("Tonality"), Some("Fm"));
    assert_eq!(
        exported.attribute("Comments"),
        Some("Line one\nLine two\t<&\" ")
    );
    assert_eq!(exported.attribute("AverageBpm"), Some("127.5"));
    let location = exported.attribute("Location").unwrap();
    assert!(
        location.starts_with("file://localhost/") && location.ends_with("/%C3%89lan%20%2520.wav")
    );
    let track_id = exported.attribute("TrackID").unwrap();
    assert_eq!(
        child(exported, "TEMPO").attribute("Inizio"),
        Some("-0.012345")
    );
    let first_mark = child(exported, "POSITION_MARK");
    assert_eq!(first_mark.attribute("Name"), Some("Hot <&\"cue>"));
    assert_eq!(first_mark.attribute("Num"), Some("7"));
    assert_eq!(first_mark.attribute("Start"), Some("1.234567"));
    let root_folder = child(child(root, "PLAYLISTS"), "NODE");
    let first_folder = child(root_folder, "NODE");
    assert_eq!(first_folder.attribute("Name"), Some("Test & Sets"));
    let first_playlist = child(first_folder, "NODE");
    assert_eq!(first_playlist.attribute("Entries"), Some("3"));
    let keys = first_playlist
        .children()
        .filter_map(|node| node.attribute("Key"))
        .collect::<Vec<_>>();
    assert_eq!([keys[0], keys[2]], [track_id, track_id]);
    assert_ne!(keys[1], track_id);
    assert!(root_folder.descendants().any(
        |node| node.attribute("Name") == Some("Ideas") && node.attribute("Count") == Some("0")
    ));
    assert_eq!(
        rekordbox_playlist_paths(&output)?,
        [
            ["Test & Sets", "A/B"],
            ["Test & Sets", "Empty"],
            ["Other", "A/B"]
        ]
    );
    let reimported = dir.path().join("reimported.sqlite");
    import_rekordbox_collection(&output, &reimported)?;
    let result = catalog_tracks(&reimported)?
        .into_iter()
        .find(|track| track.title.as_deref() == Some("Élan & Friends"))
        .unwrap();
    assert_eq!(result.key_code, Some(17));
    let missing = catalog_tracks(&reimported)?
        .into_iter()
        .find(|track| track.title.as_deref() == Some("Missing"))
        .unwrap();
    assert_eq!(missing.bpm, Some(120.25));
    assert_eq!(missing.key_code, Some(21));
    assert_eq!(missing.date_added.as_deref(), Some("2024-02-29"));
    assert_eq!(missing.label.as_deref(), Some("A & B Records"));
    assert_eq!(missing.play_count, Some(7));
    assert!(
        catalog_track_preparation(&reimported, missing.id)?
            .grid
            .is_empty()
    );
    let prep = catalog_track_preparation(&reimported, result.id)?;
    assert_eq!(prep.marks[2].end_us, Some(4_500_001));
    assert_eq!(prep.grid, grid);
    Ok(())
}

#[test]
fn exports_smart_playlist_membership_and_does_not_replace_an_existing_file() -> Result {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite");
    import_fixture(dir.path(), &catalog)?;
    create_smart_playlist(
        &catalog,
        "Smart",
        &[],
        &SmartPlaylistRules {
            conditions: vec![SmartCondition::new(
                SmartField::Artist,
                SmartOperator::Contains,
                "Mina",
            )],
            ..Default::default()
        },
    )?;
    let output = dir.path().join("export.xml");
    fs::write(&output, b"original")?;
    assert!(export_rekordbox_collection(&catalog, &output).is_err());
    assert_eq!(fs::read(&output)?, b"original");
    fs::remove_file(&output)?;
    let report = export_rekordbox_collection(&catalog, &output)?;
    assert_eq!(report.smart_playlists, 1);
    let text = fs::read_to_string(&output)?;
    let xml = Document::parse(&text)?;
    let smart = xml
        .root_element()
        .descendants()
        .find(|node| node.attribute("Name") == Some("Smart"))
        .unwrap();
    assert_eq!(smart.attribute("Entries"), Some("1"));
    Ok(())
}
