use std::{error::Error, fs, path::Path};

use wavebox::{
    M3uIssueKind, TrackMetadataEdit, add_local_audio, catalog_playlist_tracks, catalog_playlists,
    catalog_tracks, create_native_folder, create_native_playlist, edit_catalog_metadata,
    export_m3u_playlist, import_m3u_playlist,
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

fn audio(path: &Path) -> Result<()> {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for _ in 0..1024 {
        writer.write_sample(400_i16)?;
    }
    writer.finalize()?;
    Ok(())
}

#[test]
fn imports_local_paths_and_repeats_with_existing_catalog_metadata() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite");
    let first = dir.path().join(" Élan & Friends.wav");
    let second = dir.path().join("Second.wav");
    audio(&first)?;
    audio(&second)?;
    fs::write(dir.path().join("notes.txt"), "Not audio")?;
    let existing = create_native_playlist(&catalog, "Existing")?;
    add_local_audio(&catalog, existing, std::slice::from_ref(&first))?;
    let existing_id = catalog_playlist_tracks(&catalog, existing)?[0].id;
    edit_catalog_metadata(
        &catalog,
        &[existing_id],
        &TrackMetadataEdit {
            title: Some("Prepared track".into()),
            ..Default::default()
        },
    )?;

    let source = dir.path().join("Set.M3U8");
    let second_url = url::Url::from_file_path(&second).map_err(|_| "invalid fixture path")?;
    fs::write(
        &source,
        format!(
            "\u{feff}#EXTM3U\r\n#EXTINF:1,Ignore this text\r\n Élan & Friends.wav\r\n{}\r\n{}\r\nMissing.wav\r\nnotes.txt\r\nhttps://example.com/remote.mp3\r\n",
            second_url,
            first.display(),
        ),
    )?;
    let folder = create_native_folder(&catalog, "Favorites", &[])?;
    let report = import_m3u_playlist(&source, &catalog, &folder)?;
    let playlist = report.playlist_id.ok_or("playlist missing")?;
    assert!(catalog_playlists(&catalog)?.iter().any(|entry| {
        entry.id == playlist && entry.path == ["Favorites", "Set"] && entry.is_native()
    }));
    assert_eq!(report.entries, 3);
    assert_eq!(
        report
            .issues
            .iter()
            .map(|issue| (issue.entry, issue.kind))
            .collect::<Vec<_>>(),
        [
            (4, M3uIssueKind::Missing),
            (5, M3uIssueKind::Unsupported),
            (6, M3uIssueKind::NonLocal),
        ]
    );
    let tracks = catalog_playlist_tracks(&catalog, playlist)?;
    assert_eq!([tracks[0].id, tracks[2].id], [existing_id, existing_id]);
    assert_eq!(tracks[0].title.as_deref(), Some("Prepared track"));
    assert_eq!(tracks[1].title.as_deref(), Some("Second"));
    assert_eq!(catalog_tracks(&catalog)?.len(), 2);
    assert_eq!(
        import_m3u_playlist(&source, &catalog, &folder)?.playlist_id,
        Some(playlist)
    );
    audio(&dir.path().join("Other.wav"))?;
    fs::write(&source, "Other.wav\n")?;
    assert!(import_m3u_playlist(&source, &catalog, &folder).is_err());
    assert_eq!(catalog_tracks(&catalog)?.len(), 2);
    Ok(())
}

#[test]
fn exports_all_entries_atomically_and_round_trips_playlist_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite");
    let first = dir.path().join("First.wav");
    let second = dir.path().join("Second.wav");
    audio(&first)?;
    audio(&second)?;
    let playlist = create_native_playlist(&catalog, "Original")?;
    add_local_audio(&catalog, playlist, &[second.clone(), first, second.clone()])?;
    let id_list = |id| -> Result<Vec<i64>> {
        Ok(catalog_playlist_tracks(&catalog, id)?
            .into_iter()
            .map(|track| track.id)
            .collect())
    };
    let output = dir.path().join("Copy.m3u");
    let report = export_m3u_playlist(&catalog, playlist, &output)?;
    assert_eq!((report.entries, report.written), (3, true));
    let bytes = fs::read(&output)?;
    assert!(bytes.starts_with(b"#EXTM3U\n"));
    let copied = import_m3u_playlist(&output, &catalog, &[])?
        .playlist_id
        .ok_or("missing playlist")?;
    assert_eq!(id_list(copied)?, id_list(playlist)?);
    assert!(export_m3u_playlist(&catalog, playlist, &output).is_err());

    fs::remove_file(&second)?;
    let incomplete = dir.path().join("Incomplete.m3u8");
    let report = export_m3u_playlist(&catalog, playlist, &incomplete)?;
    assert!(!report.written);
    assert_eq!(
        report
            .issues
            .iter()
            .map(|issue| (issue.entry, issue.kind))
            .collect::<Vec<_>>(),
        [(1, M3uIssueKind::Missing), (3, M3uIssueKind::Missing),]
    );
    assert!(!incomplete.exists());
    assert_eq!(fs::read(&output)?, bytes);
    assert!(export_m3u_playlist(&catalog, i64::MAX, &incomplete).is_err());

    fs::write(
        &second,
        b"The audio file was replaced with unsupported content",
    )?;
    let report = export_m3u_playlist(&catalog, playlist, &incomplete)?;
    assert!(!report.written);
    assert_eq!(report.issues[0].kind, M3uIssueKind::Unsupported);
    assert!(!incomplete.exists());
    Ok(())
}

#[test]
fn all_invalid_m3u_stays_unpublished_and_legacy_text_resolves() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite");
    let invalid = dir.path().join("Invalid.m3u8");
    fs::write(&invalid, b"missing.wav\n")?;
    let report = import_m3u_playlist(&invalid, &catalog, &[])?;
    assert_eq!(report.playlist_id, None);
    assert_eq!(report.issues[0].kind, M3uIssueKind::Missing);
    assert!(!catalog.exists());

    audio(&dir.path().join("Élan.wav"))?;
    let legacy = dir.path().join("Legacy.m3u");
    fs::write(&legacy, b"\xc9lan.wav\r\n")?;
    let report = import_m3u_playlist(&legacy, &catalog, &[])?;
    assert_eq!(report.entries, 1);
    assert!(report.playlist_id.is_some());
    fs::write(&invalid, b"\xc9lan.wav\n")?;
    assert!(import_m3u_playlist(&invalid, &catalog, &[]).is_err());
    Ok(())
}

#[test]
fn pls_import_orders_numbered_paths_and_reports_bad_entries_by_number() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let catalog = directory.path().join("catalog.sqlite");
    let playlist = directory.path().join("Radio Mix.PLS");
    audio(&directory.path().join("First.wav"))?;
    audio(&directory.path().join("Second=Part.wav"))?;
    let source = concat!(
        "\u{feff}[Playlist]\r\nFile10=First.wav\r\nFile2=Second=Part.wav\r\n",
        "File3=https://example.com/stream.mp3\r\nTitle2=Show name\r\n",
        "FILE1=First.wav\r\nFile5=Missing.wav\r\nNumberOfEntries=5\r\nVersion=2\r\n",
    );
    fs::write(&playlist, source)?;
    let report = wavebox::import_pls_playlist(&playlist, &catalog, &[])?;
    assert_eq!(report.entries, 3);
    let rows = catalog_playlist_tracks(&catalog, report.playlist_id.unwrap())?;
    assert_eq!(rows[0].id, rows[2].id);
    assert_eq!(rows[0].title.as_deref(), Some("First"));
    assert_eq!(rows[1].title.as_deref(), Some("Second=Part"));
    assert_eq!(
        (report.issues[0].entry, report.issues[0].kind),
        (3, M3uIssueKind::NonLocal)
    );
    assert_eq!(
        (report.issues[1].entry, report.issues[1].kind),
        (5, M3uIssueKind::Missing)
    );
    assert_eq!(fs::read_to_string(&playlist)?, source);

    let broken = directory.path().join("Broken.pls");
    fs::write(
        &broken,
        "[playlist]\nFile1=First.wav\nFile01=Second=Part.wav\n",
    )?;
    assert!(wavebox::import_pls_playlist(&broken, &catalog, &[]).is_err());
    assert_eq!(catalog_playlists(&catalog)?.len(), 1);
    Ok(())
}
