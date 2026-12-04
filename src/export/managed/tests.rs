use std::error::Error;
use std::path::Path;
use std::{fs, io};

use super::publish_managed_export;

fn build(root: &Path, library_dir: &str, revision: &str) -> io::Result<()> {
    let contents = root.join("Contents");
    let library = root.join(library_dir);
    fs::create_dir(&contents)?;
    fs::create_dir(&library)?;
    fs::write(contents.join("track.wav"), "unchanged audio")?;
    fs::write(library.join("legacy"), revision)?;
    fs::write(library.join("modern"), revision)
}

fn publish(root: &Path, layout: &str, revision: &str) -> Result<(), Box<dyn Error>> {
    publish_managed_export(root, layout, |stage| Ok(build(stage, layout, revision)?))
}

#[test]
fn managed_replaces_both_libraries_and_reuses_audio() -> Result<(), Box<dyn Error>> {
    for layout in ["PIONEER", ".PIONEER"] {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("outside.txt"), "keep")?;
        publish(root.path(), layout, "original")?;
        let audio = root.path().join("Contents/track.wav");
        let before = fs::metadata(&audio)?.modified()?;
        publish(root.path(), layout, "edited")?;
        for file in ["legacy", "modern"] {
            assert_eq!(
                fs::read_to_string(root.path().join(layout).join(file))?,
                "edited"
            );
        }
        assert_eq!(fs::read_to_string(&audio)?, "unchanged audio");
        assert_eq!(fs::metadata(&audio)?.modified()?, before);
        assert_eq!(fs::read_to_string(root.path().join("outside.txt"))?, "keep");
    }
    Ok(())
}

#[test]
fn managed_refuses_unowned_libraries_audio_and_control_paths() -> Result<(), Box<dyn Error>> {
    for path in [
        "PIONEER", "pioneer", ".PIONEER", "Contents", ".WAVEBOX", ".wavebox",
    ] {
        let root = tempfile::tempdir()?;
        let owned_by_other = root.path().join(path);
        fs::create_dir(&owned_by_other)?;
        fs::write(owned_by_other.join("keep"), "foreign bytes")?;
        assert!(
            publish(root.path(), "PIONEER", "original").is_err(),
            "{path}"
        );
        assert_eq!(
            fs::read_to_string(owned_by_other.join("keep"))?,
            "foreign bytes"
        );
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
    }
    Ok(())
}

#[test]
fn managed_refuses_conflicts_and_preserves_the_completed_export() -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    publish(root.path(), "PIONEER", "original")?;
    let library = root.path().join("PIONEER");
    assert!(publish(root.path(), ".PIONEER", "edited").is_err());

    let extra = library.join("unowned");
    fs::create_dir(&extra)?;
    assert!(publish(root.path(), "PIONEER", "edited").is_err());
    assert!(extra.is_dir());
    fs::remove_dir(&extra)?;

    let legacy = library.join("legacy");
    fs::write(&legacy, "changed by another tool")?;
    assert!(publish(root.path(), "PIONEER", "edited").is_err());
    assert_eq!(fs::read_to_string(&legacy)?, "changed by another tool");
    assert_eq!(fs::read_to_string(library.join("modern"))?, "original");
    Ok(())
}

#[cfg(unix)]
#[test]
fn managed_never_follows_a_symlink_in_an_export_tree() -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    publish(root.path(), "PIONEER", "original")?;
    let library = root.path().join("PIONEER");
    let outside = root.path().join("outside");
    fs::write(&outside, "original")?;
    fs::remove_file(library.join("legacy"))?;
    std::os::unix::fs::symlink(&outside, library.join("legacy"))?;
    assert!(publish(root.path(), "PIONEER", "edited").is_err());
    assert_eq!(fs::read_to_string(&outside)?, "original");
    assert!(library.join("legacy").is_symlink());
    Ok(())
}

#[test]
fn managed_serializes_writers_and_preserves_live_files_on_build_failure()
-> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    publish(root.path(), "PIONEER", "original")?;
    let marker = "candidate build failed";
    let failed = publish_managed_export(root.path(), "PIONEER", |stage| {
        let second = publish(root.path(), "PIONEER", "concurrent").unwrap_err();
        assert!(second.to_string().contains("lock"), "{second}");
        build(stage, "PIONEER", "partial")?;
        Err(marker.into())
    });
    assert!(failed.unwrap_err().to_string().contains(marker));
    for file in ["PIONEER/legacy", "PIONEER/modern"] {
        assert_eq!(fs::read_to_string(root.path().join(file))?, "original");
    }
    assert_eq!(
        fs::read_to_string(root.path().join("Contents/track.wav"))?,
        "unchanged audio"
    );
    Ok(())
}

#[test]
fn managed_invalid_preparation_preserves_published_fixture() -> Result<(), Box<dyn Error>> {
    use crate::export::{Preparation, PreparedTrack, write_libraries};
    use crate::{FixtureRevision, export_managed_fixture};

    let root = tempfile::tempdir()?;
    export_managed_fixture(root.path(), false, FixtureRevision::Original)?;
    let paths = [
        "Contents/01 Intro.wav",
        "PIONEER/rekordbox/export.pdb",
        "PIONEER/rekordbox/exportLibrary.db",
    ];
    let before = paths.map(|path| fs::read(root.path().join(path)));
    let result = publish_managed_export(root.path(), "PIONEER", |stage| {
        fs::create_dir(stage.join("Contents"))?;
        let size = fs::copy(root.path().join(paths[0]), stage.join(paths[0]))?;
        let invalid = PreparedTrack {
            id: 101,
            title: "Intro",
            file_name: "01 Intro.wav",
            file_size: size.try_into()?,
            duration_secs: 8,
            sample_rate: 44_100,
            bit_depth: 16,
            bitrate: 1_411,
            tone_hz: 220,
            preparation: Preparation {
                bpm: 120,
                downbeat_ms: 500,
                hot_cue_ms: 8_001,
                memory_cue_ms: 1_500,
                saved_loop_ms: 2_000..4_000,
            },
        };
        write_libraries(stage, "PIONEER", "Invalid fixture", &[invalid])
    });
    assert!(result.unwrap_err().to_string().contains("Intro: hot cue"));
    for (path, expected) in paths.into_iter().zip(before) {
        assert_eq!(fs::read(root.path().join(path))?, expected?);
    }
    Ok(())
}
