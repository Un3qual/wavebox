use super::*;
use crate::{PreparationEdit, catalog_playlist_tracks, catalog_track_preparation};
use rbox::{DeviceLibrary, OneLibrary, anlz::Anlz};

#[test]
fn exported_catalog_uses_saved_preparation_and_preserves_repeated_entries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let audio = dir.path().join("Élan.wav");
    let fixture_dir = crate::export_fixture(dir.path()).map_err(|error| error.to_string())?;
    fs::copy(fixture_dir.join("Contents/02 Élan.wav"), &audio)?;
    let location = url::Url::from_file_path(&audio).map_err(|()| "Invalid audio location")?;
    let xml = dir.path().join("import.xml");
    fs::write(
        &xml,
        format!(
            r#"<DJ_PLAYLISTS Version="1.0.0"><COLLECTION Entries="1">
                <TRACK TrackID="1" Name="Élan" Artist="Fixture Artist" Album="Fixture Album" Location="{location}">
                    <TEMPO Inizio="0.125" Bpm="120.5" Metro="4/4" Battito="1"/>
                    <TEMPO Inizio="2.120" Bpm="124" Metro="4/4" Battito="3"/>
                    <POSITION_MARK Name="Start here" Type="0" Start="1.125" Num="2"/>
                    <POSITION_MARK Name="Break loop" Type="4" Start="2.125" End="3.250" Num="-1"/>
                </TRACK>
            </COLLECTION><PLAYLISTS><NODE Type="0" Name="ROOT" Count="1">
                <NODE Type="1" Name="Practice" KeyType="0" Entries="2">
                    <TRACK Key="1"/><TRACK Key="1"/>
                </NODE>
            </NODE></PLAYLISTS></DJ_PLAYLISTS>"#,
        ),
    )?;
    let catalog = dir.path().join("catalog.sqlite");
    let id = crate::import_rekordbox_playlist(&xml, &catalog, &["Practice".into()])?.playlist_id;
    let track_id = catalog_playlist_tracks(&catalog, id)?[0].id;
    let before = catalog_track_preparation(&catalog, track_id)?.marks;
    let mut after = before.clone();
    after[0].start_us = 1_500_000;
    crate::save_track_preparation(
        &catalog,
        track_id,
        PreparationEdit::Marks {
            before: &before,
            after: &after,
        },
    )?;

    let parent = dir.path().join("packages");
    fs::create_dir(&parent)?;
    let output = export_catalog_playlist(&catalog, id, &parent, true)?;
    let databases = output.join(".PIONEER/rekordbox");
    let mut legacy = DeviceLibrary::new(&databases)?;
    let modern = OneLibrary::from_path(databases.join("exportLibrary.db"))?;
    let legacy_playlist = &legacy.get_playlists()?[0];
    let modern_playlist = &modern.get_playlists()?[0];
    assert_eq!(legacy_playlist.name, "Practice");
    assert_eq!(modern_playlist.name, "Practice");
    let legacy_tracks = legacy.get_playlist_contents(legacy_playlist.id)?;
    let modern_tracks = modern.get_playlist_contents(modern_playlist.id)?;
    assert_eq!(legacy_tracks.len(), 2);
    assert_eq!(modern_tracks.len(), 2);
    assert_eq!(legacy_tracks[0].path, legacy_tracks[1].path);
    assert_eq!(modern_tracks[0].path, legacy_tracks[0].path);
    assert_eq!(modern_tracks[1].path, modern_tracks[0].path);
    assert_eq!(legacy.get_artists()?[0].name, "Fixture Artist");
    assert_eq!(legacy.get_albums()?[0].name, "Fixture Album");
    assert_eq!(modern.get_artists()?[0].name, "Fixture Artist");
    assert_eq!(modern.get_albums()?[0].name, "Fixture Album");
    let copied = output.join(legacy_tracks[0].path.trim_start_matches('/'));
    assert_eq!(fs::read(copied)?, fs::read(&audio)?);
    let dat_path = output.join(legacy_tracks[0].analysis_path.trim_start_matches('/'));
    let mut dat = Anlz::load(&dat_path)?;
    let mut ext = Anlz::load(dat_path.with_extension("EXT"))?;
    let mut three_band = Anlz::load(dat_path.with_extension("2EX"))?;
    let grid = &dat.get_beat_grid()?.unwrap().beats;
    assert_eq!(grid[0].tempo, 12_050);
    assert!(
        grid.iter()
            .any(|beat| beat.time == 2_120 && beat.beat_number == 3 && beat.tempo == 12_400)
    );
    let cue = &dat.get_hot_cues()?.unwrap().cues[0];
    assert_eq!((cue.hot_cue, cue.time), (3, 1_500));
    let saved_loop = &dat.get_memory_cues()?.unwrap().cues[0];
    assert_eq!((saved_loop.time, saved_loop.loop_time), (2_125, 3_250));
    let cue = &ext.get_extended_hot_cues()?.unwrap().cues[0];
    assert_eq!(cue.comment.to_string(), "Start here");
    assert!(dat.get_waveform_preview()?.is_some());
    assert!(ext.get_waveform_detail()?.is_some());
    assert!(three_band.get_waveform_3band_detail()?.is_some());

    fs::remove_file(audio)?;
    let error = export_catalog_playlist(&catalog, id, &parent, true).unwrap_err();
    assert!(error.to_string().contains("Élan"));
    assert_eq!(fs::read_dir(parent)?.count(), 1);
    Ok(())
}
