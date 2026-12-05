use std::{fs, path::Path};

use rbox::{DeviceLibrary, OneLibrary};
use wavebox::{
    MyTagEdit, SmartCondition, SmartField, SmartMatchMode, SmartOperator, SmartPlaylistRules,
    TrackColor, TrackMetadataEdit, UsbLibraryFormat, browse_usb_playlists, catalog_playlist_tracks,
    create_smart_playlist, edit_catalog_metadata, export_catalog_playlist,
    import_rekordbox_playlist, import_usb_playlist_with_audio, preview_usb_playlist,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn audio(path: &Path, amplitude: i16) -> Result {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for frame in 0..22_050 {
        writer.write_sample(if frame % 80 < 40 {
            amplitude
        } else {
            -amplitude
        })?;
    }
    writer.finalize()?;
    Ok(())
}

#[test]
fn batch_tags_and_track_colors_survive_reopen_and_supported_usb_conversion() -> Result {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite");
    let xml = dir.path().join("collection.xml");
    let first = dir.path().join("First.wav");
    let second = dir.path().join("Second.wav");
    audio(&first, 1_000)?;
    audio(&second, 1_300)?;
    let first = url::Url::from_file_path(first).map_err(|_| "Invalid audio path")?;
    let second = url::Url::from_file_path(second).map_err(|_| "Invalid audio path")?;
    let source = |color| {
        fs::write(
            &xml,
            format!(
                r#"<DJ_PLAYLISTS><COLLECTION>
              <TRACK TrackID="1" Name="First" Location="{first}" Colour="{color}"/>
              <TRACK TrackID="2" Name="Second" Location="{second}" Colour="0x00FF00"/>
            </COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT"><NODE Type="1" Name="Set" KeyType="0" Entries="2">
              <TRACK Key="1"/><TRACK Key="2"/>
            </NODE></NODE></PLAYLISTS></DJ_PLAYLISTS>"#
            ),
        )
    };
    source("0x0000FF")?;
    let playlist = ["Set".to_string()];
    let id = import_rekordbox_playlist(&xml, &catalog, &playlist)?.playlist_id;
    let tracks = catalog_playlist_tracks(&catalog, id)?;
    assert_eq!(tracks[0].color(), Some(TrackColor::Blue));
    assert_eq!(tracks[1].color(), Some(TrackColor::Green));
    assert!(tracks[0].my_tags().is_empty());
    let ids = [tracks[0].id, tracks[1].id];
    let batch = TrackMetadataEdit {
        color: Some(Some(TrackColor::Orange)),
        my_tag: Some(MyTagEdit::Assign(" Énergie ".into())),
        ..Default::default()
    };
    assert!(edit_catalog_metadata(&catalog, &[ids[0], i64::MAX], &batch).is_err());
    assert!(
        catalog_playlist_tracks(&catalog, id)?[0]
            .my_tags()
            .is_empty()
    );
    assert_eq!(edit_catalog_metadata(&catalog, &ids, &batch)?, 2);
    assert_eq!(
        catalog_playlist_tracks(&catalog, id)?
            .iter()
            .map(|track| track.my_tags().to_vec())
            .collect::<Vec<_>>(),
        [vec!["Énergie".to_string()], vec!["Énergie".to_string()]],
    );
    edit_catalog_metadata(
        &catalog,
        &ids[1..],
        &TrackMetadataEdit {
            color: Some(None),
            my_tag: Some(MyTagEdit::Remove("éNERGIE".into())),
            ..Default::default()
        },
    )?;
    source("0xFF0000")?;
    import_rekordbox_playlist(&xml, &catalog, &playlist)?;
    let tracks = catalog_playlist_tracks(&catalog, id)?;
    assert_eq!(tracks[0].my_tags(), ["Énergie"]);
    assert!(tracks[1].my_tags().is_empty());
    assert_eq!(tracks[0].color(), Some(TrackColor::Orange));
    assert_eq!(tracks[1].color(), None);
    let smart = create_smart_playlist(
        &catalog,
        "Orange energy",
        &[],
        &SmartPlaylistRules::from_conditions(
            SmartMatchMode::All,
            vec![
                SmartCondition::new(SmartField::MyTag, SmartOperator::Is, "énergie"),
                SmartCondition::new(SmartField::Color, SmartOperator::Is, "orange"),
            ],
        )?,
    )?;
    assert_eq!(
        catalog_playlist_tracks(&catalog, smart)?
            .iter()
            .map(|track| track.id)
            .collect::<Vec<_>>(),
        [ids[0]]
    );

    let usb =
        export_catalog_playlist(&catalog, id, dir.path(), false).map_err(|e| e.to_string())?;
    let databases = usb.join("PIONEER/rekordbox");
    let mut legacy = DeviceLibrary::new(&databases)?;
    let modern = OneLibrary::from_path(databases.join("exportLibrary.db"))?;
    for tracks in [legacy.get_tracks()?, modern.get_tracks()?] {
        assert_eq!(
            tracks
                .iter()
                .find(|track| track.title.as_deref() == Some("First"))
                .and_then(|track| track.color),
            Some(TrackColor::Orange.device_id())
        );
    }
    let browse = browse_usb_playlists(&usb)?;
    for format in [
        UsbLibraryFormat::DeviceLibrary,
        UsbLibraryFormat::OneLibrary,
    ] {
        let choice = browse
            .playlists()
            .iter()
            .position(|choice| choice.format == format)
            .ok_or("Missing exported playlist")?;
        let imported = tempfile::tempdir_in(dir.path())?;
        let audio = imported.path().join("Music");
        fs::create_dir(&audio)?;
        let catalog = imported.path().join("catalog.sqlite");
        let review = preview_usb_playlist(&browse, choice, &catalog)?;
        let report = import_usb_playlist_with_audio(&review, false, &audio)?;
        let tracks = catalog_playlist_tracks(&catalog, report.playlist_ids[0])?;
        assert_eq!(tracks[0].color(), Some(TrackColor::Orange));
        assert_eq!(tracks[1].color(), None);
    }
    Ok(())
}

#[test]
fn organizing_legacy_my_tags_preserves_track_assignments_after_reopen() -> Result {
    use wavebox::{MyTagLibraryEdit, catalog_my_tags, edit_catalog_my_tags};

    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite");
    let playlist = wavebox::create_native_playlist_in(&catalog, "Set", &[])?;
    let file = dir.path().join("Track.wav");
    audio(&file, 1_000)?;
    wavebox::add_local_audio(&catalog, playlist, &[file])?;
    let id = catalog_playlist_tracks(&catalog, playlist)?[0].id;
    edit_catalog_metadata(
        &catalog,
        &[id],
        &TrackMetadataEdit {
            my_tag: Some(MyTagEdit::Assign("Énergie".into())),
            ..Default::default()
        },
    )?;
    let old = catalog_my_tags(&catalog)?;
    assert!(old.categories.is_empty());
    let tag = &old.tags[0];
    assert_eq!((&*tag.name, tag.category), ("Énergie", None));

    let grouped = edit_catalog_my_tags(&catalog, &MyTagLibraryEdit::CreateCategory("Mood".into()))?;
    let category = grouped.categories[0].id;
    assert!(
        edit_catalog_my_tags(&catalog, &MyTagLibraryEdit::CreateCategory("mOoD".into())).is_err()
    );
    edit_catalog_my_tags(
        &catalog,
        &MyTagLibraryEdit::GroupTag {
            tag: tag.id,
            category: Some(category),
        },
    )?;
    edit_catalog_my_tags(
        &catalog,
        &MyTagLibraryEdit::RenameCategory {
            category,
            name: "Energy".into(),
        },
    )?;
    let reopened = catalog_my_tags(&catalog)?;
    assert_eq!(
        (&*reopened.categories[0].name, reopened.tags[0].category),
        ("Energy", Some(category))
    );

    edit_catalog_my_tags(&catalog, &MyTagLibraryEdit::RemoveCategory(category))?;
    assert_eq!(catalog_my_tags(&catalog)?.tags[0], *tag);
    assert_eq!(
        catalog_playlist_tracks(&catalog, playlist)?[0].my_tags(),
        ["Énergie"]
    );
    Ok(())
}
