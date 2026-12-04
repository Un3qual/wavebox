use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rbox::anlz::{Anlz, CueStatus, CueType};
use rbox::{DeviceLibrary, OneLibrary};
use wavebox::export_fixture;

#[test]
fn writes_legacy_page_reserves_and_export_track_count() -> Result<(), Box<dyn Error>> {
    const EXPORT_PROPERTIES: usize = 19;
    let parent = tempfile::tempdir()?;
    let root = export_fixture(parent.path())?;
    let pdb = fs::read(root.join("PIONEER/rekordbox/export.pdb"))?;
    let page_size = le_word(&pdb, 4);
    let table_count = le_word(&pdb, 8);
    assert_eq!(table_count, 20);
    for table in 0..table_count {
        let candidate = le_word(&pdb, 28 + 16 * table + 4);
        let start = candidate * page_size;
        let page = pdb
            .get(start..start + page_size)
            .unwrap_or_else(|| panic!("missing empty candidate page for table {table}"));
        assert!(page.iter().all(|&byte| byte == 0), "table {table}");
    }
    let properties_data_page = le_word(&pdb, 28 + 16 * EXPORT_PROPERTIES + 12);
    let track_count = le_word(&pdb, properties_data_page * page_size + 0x28 + 4);
    assert_eq!(track_count, 3);
    Ok(())
}

fn le_word(bytes: &[u8], offset: usize) -> usize {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
}

#[test]
fn retains_order_and_shared_device_paths() -> Result<(), Box<dyn Error>> {
    let parent = tempfile::tempdir()?;
    let root = export_fixture(parent.path())?;
    check_device_paths(&root, "PIONEER")?;
    Ok(())
}

#[test]
fn cli_writes_hfs_plus_library_and_analysis_under_hidden_root() -> Result<(), Box<dyn Error>> {
    let parent = tempfile::tempdir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_wavebox-export-fixture"))
        .arg("--hfs-plus")
        .arg(parent.path())
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout)?;
    let root = Path::new(stdout.trim());
    assert!(!root.join("PIONEER").exists());
    check_device_paths(root, ".PIONEER")?;
    Ok(())
}

#[test]
fn cli_updates_and_recovers_managed_hfs_plus_fixture() -> Result<(), Box<dyn Error>> {
    let parent = tempfile::tempdir()?;
    let root = parent.path().canonicalize()?;
    let binary = env!("CARGO_BIN_EXE_wavebox-export-fixture");
    for revision in ["original", "edited"] {
        let output = Command::new(binary)
            .args(["--hfs-plus", "--managed", revision])
            .arg(&root)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(Path::new(String::from_utf8(output.stdout)?.trim()), root);
        if revision == "original" {
            check_device_paths(&root, ".PIONEER")?;
        }
    }
    let output = Command::new(binary).arg("--recover").arg(&root).output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(Path::new(String::from_utf8(output.stdout)?.trim()), root);

    let db_dir = root.join(".PIONEER/rekordbox");
    let mut legacy = DeviceLibrary::new(&db_dir)?;
    let playlist_id = legacy.get_playlists()?[0].id;
    let tracks = legacy.get_playlist_contents(playlist_id)?;
    assert_eq!(
        tracks
            .iter()
            .map(|track| track.title.as_str())
            .collect::<Vec<_>>(),
        ["Intro", "Élan", "Finale"]
    );
    let mut dat = Anlz::load(device_path(&root, &tracks[0].analysis_path)?)?;
    assert_eq!(dat.get_hot_cues()?.unwrap().cues[0].time, 1_250);
    assert!(!root.join("PIONEER").exists());
    Ok(())
}

fn check_device_paths(root: &Path, library_dir: &str) -> Result<(), Box<dyn Error>> {
    let db_dir = root.join(library_dir).join("rekordbox");
    let mut legacy = DeviceLibrary::new(&db_dir)?;
    assert!(legacy.has_extended());
    let modern = OneLibrary::from_path(db_dir.join("exportLibrary.db"))?;
    let legacy_playlists = legacy.get_playlists()?;
    let modern_playlists = modern.get_playlists()?;
    assert_eq!(legacy_playlists.len(), 1);
    assert_eq!(modern_playlists.len(), 1);
    assert_eq!(legacy_playlists[0].name, "Wavebox USB Test");
    assert_eq!(modern_playlists[0].name, "Wavebox USB Test");

    let legacy_tracks = legacy.get_playlist_contents(legacy_playlists[0].id)?;
    let modern_tracks = modern.get_playlist_contents(modern_playlists[0].id)?;
    let paths = [
        "/Contents/03 Finale.wav",
        "/Contents/01 Intro.wav",
        "/Contents/02 Élan.wav",
    ];
    assert_eq!(
        legacy_tracks
            .iter()
            .map(|track| track.path.as_str())
            .collect::<Vec<_>>(),
        paths
    );
    assert_eq!(
        modern_tracks
            .iter()
            .map(|track| track.path.as_str())
            .collect::<Vec<_>>(),
        paths
    );
    assert_eq!(fs::read_dir(root.join("Contents"))?.count(), 3);
    let player_analysis_paths = [
        "USBANLZ/P044/00014840/ANLZ0000.DAT",
        "USBANLZ/P047/00014455/ANLZ0000.DAT",
        "USBANLZ/P027/0000A545/ANLZ0000.DAT",
    ];
    for ((legacy, modern), player_path) in legacy_tracks
        .iter()
        .zip(&modern_tracks)
        .zip(player_analysis_paths)
    {
        assert_eq!(
            legacy.analysis_path,
            format!("/{library_dir}/{player_path}")
        );
        assert_eq!(
            Some(legacy.analysis_path.as_str()),
            modern.analysis_data_file_path.as_deref()
        );
        assert!(device_path(root, &legacy.path)?.is_file());
        let dat = device_path(root, &legacy.analysis_path)?;
        for extension in ["DAT", "EXT", "2EX"] {
            let mut analysis = Anlz::load(dat.with_extension(extension))?;
            assert_eq!(analysis.get_path()?.as_deref(), Some(legacy.path.as_str()));
        }
    }

    let wav = hound::WavReader::open(root.join("Contents/01 Intro.wav"))?;
    assert_eq!(wav.spec().sample_rate, 44_100);
    assert_eq!(wav.spec().channels, 2);
    assert_eq!(wav.spec().bits_per_sample, 16);
    assert_eq!(wav.spec().sample_format, hound::SampleFormat::Int);
    assert_eq!(wav.duration(), 352_800);
    Ok(())
}

#[test]
fn preserves_fixture_preparation() -> Result<(), Box<dyn Error>> {
    let parent = tempfile::tempdir()?;
    let root = export_fixture(parent.path())?;
    let mut legacy = DeviceLibrary::new(root.join("PIONEER/rekordbox"))?;
    let track = legacy
        .get_contents()?
        .into_iter()
        .find(|track| track.path == "/Contents/01 Intro.wav")
        .expect("intro track");
    assert_eq!(track.bpmx100, 12_000);
    let dat_path = device_path(&root, &track.analysis_path)?;
    let mut dat = Anlz::load(&dat_path)?;
    let grid = dat.get_beat_grid()?.expect("beatgrid");
    assert_eq!(
        (
            grid.beats[0].time,
            grid.beats[0].beat_number,
            grid.beats[0].tempo
        ),
        (500, 1, 12_000)
    );
    assert_eq!(grid.beats[1].time, 1_000);
    let hot = &dat.get_hot_cues()?.expect("hot cues").cues[0];
    assert_eq!(
        (hot.hot_cue, hot.time, &hot.cue_type),
        (1, 1_000, &CueType::Point)
    );
    let memory = &dat.get_memory_cues()?.expect("memory cues").cues;
    assert_eq!(
        (memory[0].time, &memory[0].cue_type),
        (1_500, &CueType::Point)
    );
    assert_eq!(
        (
            memory[1].time,
            memory[1].loop_time,
            &memory[1].cue_type,
            &memory[1].status
        ),
        (2_000, 4_000, &CueType::Loop, &CueStatus::Active)
    );
    let preview = &dat.get_waveform_preview()?.expect("preview").data;
    assert_eq!(preview.len(), 400);
    assert!(preview.iter().any(|column| column.height() > 2));

    let mut ext = Anlz::load(dat_path.with_extension("EXT"))?;
    assert_eq!(
        ext.get_waveform_detail()?.expect("detail").data.len(),
        1_200
    );
    let extended = &ext
        .get_extended_memory_cues()?
        .expect("extended memory")
        .cues[1];
    assert_eq!(
        (extended.time, extended.loop_time, extended.loop_numerator),
        (2_000, 4_000, 4)
    );
    Ok(())
}

fn device_path(root: &Path, path: &str) -> Result<PathBuf, Box<dyn Error>> {
    Ok(root.join(path.strip_prefix('/').ok_or("missing device path root")?))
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
