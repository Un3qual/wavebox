use std::error::Error;
use std::fs;

use rbox::{DeviceLibrary, OneLibrary};
use wavebox::export_fixture;

#[test]
fn exports_a_playable_track_in_both_libraries() -> Result<(), Box<dyn Error>> {
    let parent = tempfile::tempdir()?;
    let root = export_fixture(parent.path())?;
    let db_dir = root.join("PIONEER/rekordbox");
    let mut legacy = DeviceLibrary::new(&db_dir)?;
    let modern = OneLibrary::from_path(db_dir.join("exportLibrary.db"))?;
    let legacy_playlists = legacy.get_playlists()?;
    let modern_playlists = modern.get_playlists()?;
    assert_eq!(legacy_playlists.len(), 1);
    assert_eq!(modern_playlists.len(), 1);
    assert_eq!(legacy_playlists[0].name, "Wavebox USB Test");
    assert_eq!(modern_playlists[0].name, "Wavebox USB Test");

    let legacy_tracks = legacy.get_playlist_contents(legacy_playlists[0].id)?;
    let modern_tracks = modern.get_playlist_contents(modern_playlists[0].id)?;
    assert_eq!(legacy_tracks.len(), 1);
    assert_eq!(modern_tracks.len(), 1);
    assert_eq!(legacy_tracks[0].title, "Intro");
    assert_eq!(modern_tracks[0].title.as_deref(), Some("Intro"));
    assert_eq!(legacy_tracks[0].path, "/Contents/01 Intro.wav");
    assert_eq!(modern_tracks[0].path, "/Contents/01 Intro.wav");
    assert_eq!(fs::read_dir(root.join("Contents"))?.count(), 1);

    let wav = hound::WavReader::open(root.join("Contents/01 Intro.wav"))?;
    assert_eq!(wav.spec().sample_rate, 44_100);
    assert_eq!(wav.spec().channels, 2);
    assert_eq!(wav.spec().bits_per_sample, 16);
    assert_eq!(wav.spec().sample_format, hound::SampleFormat::Int);
    assert_eq!(wav.duration(), 352_800);
    Ok(())
}

#[test]
fn preserves_previous_output_and_parent_files() -> Result<(), Box<dyn Error>> {
    let parent = tempfile::tempdir()?;
    let sentinel = parent.path().join("keep.wav");
    fs::write(&sentinel, "do not overwrite")?;
    let first = export_fixture(parent.path())?;
    let before = ["export.pdb", "exportExt.pdb", "exportLibrary.db"]
        .map(|name| first.join("PIONEER/rekordbox").join(name))
        .map(|path| fs::read(&path).map(|bytes| (path, bytes)));
    let second = export_fixture(parent.path())?;
    let canonical_parent = parent.path().canonicalize()?;
    assert_ne!(first, second);
    assert_eq!(first.parent(), Some(canonical_parent.as_path()));
    assert_eq!(second.parent(), Some(canonical_parent.as_path()));
    assert_eq!(fs::read_to_string(sentinel)?, "do not overwrite");
    for file in before {
        let (path, bytes) = file?;
        assert_eq!(fs::read(path)?, bytes);
    }
    Ok(())
}
