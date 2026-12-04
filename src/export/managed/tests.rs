use std::error::Error;
use std::path::Path;
use std::{fs, io};

use super::{
    BACKUP, CANDIDATE, CLEANUP, COMMITTED, CONTENTS, CURRENT, Destination, INTENT, Intent,
    Inventory, Layout, STATE, TRANSACTION, move_tree, publish_managed_export, read_tree,
    recover_managed_export, write_json, write_record,
};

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
fn managed_accepts_appledouble_for_known_state_paths_only() -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    publish(root.path(), "PIONEER", "original")?;
    let state = root.path().join(STATE);
    let header = [0, 5, 0x16, 7, 0, 2, 0, 0];
    fs::write(state.join("._lock-v1"), header)?;
    publish(root.path(), "PIONEER", "edited")?;
    fs::write(state.join("._unowned"), header)?;
    assert!(publish(root.path(), "PIONEER", "changed").is_err());
    fs::remove_file(state.join("._unowned"))?;
    fs::write(state.join("._lock-v1"), "unrecognized file")?;
    assert!(publish(root.path(), "PIONEER", "changed").is_err());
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stop {
    Building,
    Journaled,
    FirstMove,
    Installed,
    Committed,
    Recorded,
    Retired,
}

fn interrupt(root: &Path, layout: Layout, point: Stop) -> Result<(), Box<dyn Error>> {
    let destination = Destination::open(root.canonicalize()?, true)?.unwrap();
    let tx = root.join(STATE).join(TRANSACTION);
    let candidate = tx.join(CANDIDATE);
    fs::create_dir_all(&candidate)?;
    build(&candidate, layout.name(), "edited")?;
    if point == Stop::Building {
        return Ok(());
    }
    let intent = Intent {
        previous: destination.current()?,
        next: Inventory {
            layout,
            audio: read_tree(&candidate.join(CONTENTS), true)?.unwrap(),
            library: read_tree(&candidate.join(layout.name()), true)?.unwrap(),
        },
    };
    write_json(&tx.join(INTENT), &intent)?;
    if point >= Stop::FirstMove {
        if intent.previous.is_some() {
            move_tree(&root.join(layout.name()), &tx.join(BACKUP))?;
        } else {
            move_tree(&candidate.join(CONTENTS), &root.join(CONTENTS))?;
        }
    }
    if point >= Stop::Installed {
        move_tree(&candidate.join(layout.name()), &root.join(layout.name()))?;
    }
    if point >= Stop::Committed {
        write_record(&tx.join(COMMITTED), b"committed\n")?;
    }
    if point >= Stop::Recorded {
        write_json(&root.join(STATE).join(CURRENT), &intent.next)?;
    }
    if point >= Stop::Retired {
        move_tree(&tx, &root.join(STATE).join(CLEANUP))?;
        fs::remove_file(root.join(STATE).join(CLEANUP).join(INTENT))?;
    }
    Ok(())
}

#[test]
fn recovery_reopens_complete_generations_at_each_publication_boundary() -> Result<(), Box<dyn Error>>
{
    for first_export in [false, true] {
        for point in [
            Stop::Building,
            Stop::Journaled,
            Stop::FirstMove,
            Stop::Installed,
            Stop::Committed,
            Stop::Recorded,
            Stop::Retired,
        ] {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            let layout = Layout::HfsPlus;
            if !first_export {
                publish(root, layout.name(), "original")?;
            }
            interrupt(root, layout, point)?;
            recover_managed_export(root)?;
            recover_managed_export(root)?;
            assert!(!root.join(STATE).join(TRANSACTION).exists(), "{point:?}");
            assert!(!root.join(STATE).join(CLEANUP).exists(), "{point:?}");
            if first_export && point < Stop::Committed {
                assert!(!root.join(CONTENTS).exists(), "{point:?}");
                assert!(!root.join(layout.name()).exists(), "{point:?}");
                publish(root, layout.name(), "original")?;
            } else {
                let expected = if point < Stop::Committed {
                    "original"
                } else {
                    "edited"
                };
                for file in ["legacy", "modern"] {
                    assert_eq!(
                        fs::read_to_string(root.join(layout.name()).join(file))?,
                        expected,
                        "{point:?}"
                    );
                }
                assert_eq!(
                    fs::read_to_string(root.join(CONTENTS).join("track.wav"))?,
                    "unchanged audio"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn recovery_can_restart_mid_rollback_and_before_next_publish() -> Result<(), Box<dyn Error>> {
    for backup_already_restored in [false, true] {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let layout = Layout::Visible;
        publish(root, layout.name(), "original")?;
        interrupt(root, layout, Stop::Installed)?;
        let tx = root.join(STATE).join(TRANSACTION);
        let live = root.join(layout.name());
        move_tree(&live, &tx.join(CANDIDATE).join(layout.name()))?;
        if backup_already_restored {
            move_tree(&tx.join(BACKUP), &live)?;
        }
        let failed = publish_managed_export(root, layout.name(), |_| {
            assert_eq!(fs::read_to_string(live.join("legacy"))?, "original");
            assert_eq!(fs::read_to_string(live.join("modern"))?, "original");
            Err("stop after observing recovery".into())
        });
        assert_eq!(
            failed.unwrap_err().to_string(),
            "stop after observing recovery"
        );
    }
    Ok(())
}

#[test]
fn recovery_preserves_ambiguous_live_and_backup_files() -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    publish(root, "PIONEER", "original")?;
    interrupt(root, Layout::Visible, Stop::Installed)?;
    let live = root.join("PIONEER");
    fs::write(live.join("unexpected"), "foreign")?;
    assert!(recover_managed_export(root).is_err());
    assert!(publish(root, "PIONEER", "third").is_err());
    assert_eq!(fs::read_to_string(live.join("unexpected"))?, "foreign");
    assert_eq!(fs::read_to_string(live.join("legacy"))?, "edited");
    assert_eq!(
        fs::read_to_string(
            root.join(STATE)
                .join(TRANSACTION)
                .join(BACKUP)
                .join("legacy")
        )?,
        "original"
    );
    Ok(())
}
