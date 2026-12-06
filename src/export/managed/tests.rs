use std::error::Error;
use std::path::Path;
use std::{fs, io};

use super::{
    APPLEDOUBLE_HEADER, BACKUP, Boundary as Stop, CANDIDATE, CLEANUP, CONTENTS, CURRENT, INTENT,
    Intent, Inventory, Layout, NEXT, Publication, STATE, SyncTarget, TRANSACTION, Tree,
    digest_bytes, move_tree, read_json, recover_managed_export, write_json,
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

fn publish_with_checkpoint(
    root: &Path,
    layout: &str,
    build: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
    checkpoint: impl FnMut(Stop) -> io::Result<()>,
) -> Result<(), Box<dyn Error>> {
    recover_managed_export(root)?;
    let target = SyncTarget::inspect_fixture(root, layout == ".PIONEER")?;
    let path = Path::new("track.wav");
    let audio = Tree::from([(path.into(), Some(digest_bytes(b"unchanged audio")))]);
    target.publish_with_checkpoint(
        Publication::Fixture(audio),
        |stage, delta| {
            build(stage)?;
            if matches!(delta.digests(path), (Some(before), Some(after)) if before == after) {
                fs::remove_file(stage.join(CONTENTS).join(path))?;
            }
            Ok(())
        },
        checkpoint,
    )
}

fn publish_fixture(
    root: &Path,
    layout: &str,
    build: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    publish_with_checkpoint(root, layout, build, |_| Ok(()))
}

fn publish(root: &Path, layout: &str, revision: &str) -> Result<(), Box<dyn Error>> {
    publish_fixture(root, layout, |stage| Ok(build(stage, layout, revision)?))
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
fn fresh_fixture_records_native_audio_companions() -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    publish_fixture(root.path(), "PIONEER", |stage| {
        build(stage, "PIONEER", "original")?;
        fs::write(stage.join("Contents/._track.wav"), APPLEDOUBLE_HEADER)?;
        Ok(())
    })?;
    let companion = root.path().join("Contents/._track.wav");
    assert_eq!(fs::read(&companion)?, APPLEDOUBLE_HEADER);
    fs::remove_file(companion)?;
    assert!(SyncTarget::inspect_fixture(root.path(), false).is_err());
    Ok(())
}

#[test]
fn fixture_update_preserves_owned_companions_and_rejects_new_ones() -> Result<(), Box<dyn Error>> {
    use crate::{FixtureRevision, export_managed_fixture};

    let root = tempfile::tempdir()?;
    let root = root.path();
    export_managed_fixture(root, false, FixtureRevision::Original)?;
    // Older fixtures recorded all of the native FAT AppleDouble companions.
    let owned = Path::new("._01 Intro.wav");
    let companion = root.join(CONTENTS).join(owned);
    fs::write(&companion, APPLEDOUBLE_HEADER)?;
    let identity = same_file::Handle::from_path(&companion)?;
    let record = root.join(STATE).join(CURRENT);
    let mut inventory = read_json::<Inventory>(&record)?.ok_or("missing fixture inventory")?;
    inventory
        .audio
        .insert(owned.into(), Some(digest_bytes(&APPLEDOUBLE_HEADER)));
    write_json(&record, &inventory)?;

    export_managed_fixture(root, false, FixtureRevision::Edited)?;
    assert_eq!(fs::read(&companion)?, APPLEDOUBLE_HEADER);
    assert_eq!(same_file::Handle::from_path(&companion)?, identity);

    let extra = root.join("Contents/._03 Finale.wav");
    fs::write(&extra, APPLEDOUBLE_HEADER)?;
    let library = root.join("PIONEER/rekordbox/export.pdb");
    let edited = fs::read(&library)?;
    assert!(export_managed_fixture(root, false, FixtureRevision::Original).is_err());
    assert_eq!(fs::read(library)?, edited);
    assert_eq!(fs::read(extra)?, APPLEDOUBLE_HEADER);
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn fixture_records_the_filesystem_audio_spelling() -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let target = SyncTarget::inspect_fixture(root, true)?;
    let composed = Path::new("Élan.wav");
    let decomposed = Path::new("E\u{301}lan.wav");
    let planned = Tree::from([(composed.into(), Some(digest_bytes(b"audio")))]);
    target.publish(planned, |stage, _| {
        let contents = stage.join(CONTENTS);
        fs::create_dir(&contents)?;
        fs::write(contents.join(decomposed), b"audio")?;
        assert!(same_file::is_same_file(
            contents.join(composed),
            contents.join(decomposed)
        )?);
        fs::create_dir(stage.join(".PIONEER"))?;
        Ok(())
    })?;
    let target = SyncTarget::inspect_fixture(root, true)?;
    let visible = fs::read_dir(root.join(CONTENTS))?
        .next()
        .ok_or("missing audio")??;
    assert!(
        target
            .previous_audio()
            .ok_or("missing inventory")?
            .contains_key(Path::new(&visible.file_name()))
    );
    Ok(())
}

#[test]
fn managed_refuses_unowned_libraries_audio_and_control_paths() -> Result<(), Box<dyn Error>> {
    for path in [
        "PIONEER", "pioneer", ".PIONEER", ".pioneer", "Contents", ".WAVEBOX", ".wavebox",
    ] {
        let root = tempfile::tempdir()?;
        let owned_by_other = root.path().join(path);
        fs::create_dir(&owned_by_other)?;
        fs::write(owned_by_other.join("keep"), "foreign bytes")?;
        let layout = if path.eq_ignore_ascii_case(".PIONEER") {
            ".PIONEER"
        } else {
            "PIONEER"
        };
        assert!(publish(root.path(), layout, "original").is_err(), "{path}");
        assert_eq!(
            fs::read_to_string(owned_by_other.join("keep"))?,
            "foreign bytes"
        );
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
    }
    Ok(())
}

#[test]
fn managed_refuses_orphan_root_sidecars_before_moving_anything() -> Result<(), Box<dyn Error>> {
    for name in ["._PIONEER", "._.PIONEER", "._Contents", "._.wavebox"] {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join(name), "unrelated file")?;
        assert!(
            publish(root.path(), "PIONEER", "original").is_err(),
            "{name}"
        );
        assert_eq!(
            fs::read_to_string(root.path().join(name))?,
            "unrelated file"
        );
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
    }
    Ok(())
}

#[test]
fn committed_recovery_preserves_a_changed_backup() -> Result<(), Box<dyn Error>> {
    for (boundary, state) in [(Stop::Committed, TRANSACTION), (Stop::Retired, CLEANUP)] {
        let root = tempfile::tempdir()?;
        publish(root.path(), "PIONEER", "original")?;
        interrupt(root.path(), Layout::Visible, boundary)?;
        let backup = root.path().join(STATE).join(state).join(BACKUP);
        fs::write(backup.join("legacy"), "external update")?;
        assert!(recover_managed_export(root.path()).is_err());
        assert_eq!(
            fs::read_to_string(backup.join("legacy"))?,
            "external update"
        );
        assert_eq!(
            fs::read_to_string(root.path().join("PIONEER/legacy"))?,
            "edited"
        );
    }
    Ok(())
}

#[test]
fn recovery_preserves_unrecognized_cleanup_directories() -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    publish(root.path(), "PIONEER", "original")?;
    let foreign = root.path().join(".wavebox/cleanup/previous-library");
    fs::create_dir_all(&foreign)?;
    fs::write(foreign.join("keep"), "unexpected replacement")?;
    assert!(recover_managed_export(root.path()).is_err());
    assert_eq!(
        fs::read_to_string(foreign.join("keep"))?,
        "unexpected replacement"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn recovery_refuses_symlinks_at_recognized_state_paths() -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    publish(root.path(), "PIONEER", "original")?;
    let outside = root.path().join("outside");
    let bad = root.path().join(".wavebox/current.pending");
    fs::write(&outside, "external")?;
    std::os::unix::fs::symlink(&outside, &bad)?;
    assert!(recover_managed_export(root.path()).is_err());
    assert!(bad.is_symlink());
    assert_eq!(fs::read_to_string(&outside)?, "external");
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
    let failed = publish_fixture(root.path(), "PIONEER", |stage| {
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

fn interrupt(root: &Path, layout: Layout, point: Stop) -> Result<(), Box<dyn Error>> {
    let result = publish_with_checkpoint(
        root,
        layout.name(),
        |stage| Ok(build(stage, layout.name(), "edited")?),
        |boundary| {
            if boundary == point {
                Err(io::Error::other("simulated interruption"))
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(result.unwrap_err().to_string(), "simulated interruption");
    Ok(())
}

#[test]
fn recovery_reopens_complete_generations_at_each_publication_boundary() -> Result<(), Box<dyn Error>>
{
    for first_export in [false, true] {
        for point in [
            Stop::Staging,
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
            let committed = matches!(point, Stop::Committed | Stop::Recorded | Stop::Retired);
            if point == Stop::Retired && !first_export {
                let archived_backup = root.join(STATE).join(CLEANUP).join(BACKUP);
                fs::remove_file(archived_backup.join("legacy"))?;
            }
            recover_managed_export(root)?;
            recover_managed_export(root)?;
            assert!(!root.join(STATE).join(TRANSACTION).exists(), "{point:?}");
            assert!(!root.join(STATE).join(CLEANUP).exists(), "{point:?}");
            if first_export && !committed {
                assert!(!root.join(CONTENTS).exists(), "{point:?}");
                assert!(!root.join(layout.name()).exists(), "{point:?}");
                publish(root, layout.name(), "original")?;
            } else {
                let expected = if !committed { "original" } else { "edited" };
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

#[cfg(unix)]
#[test]
fn recovery_installs_the_preallocated_ownership_record() -> Result<(), Box<dyn Error>> {
    use std::os::unix::fs::MetadataExt;

    let temp = tempfile::tempdir()?;
    let root = temp.path();
    publish(root, "PIONEER", "original")?;
    interrupt(root, Layout::Visible, Stop::Committed)?;
    let state = root.join(STATE);
    let staged = state.join(TRANSACTION).join(NEXT);
    let staged_inode = fs::metadata(&staged)?.ino();
    let staged_bytes = fs::read(staged)?;
    recover_managed_export(root)?;
    assert_eq!(fs::metadata(state.join(CURRENT))?.ino(), staged_inode);
    assert_eq!(fs::read(state.join(CURRENT))?, staged_bytes);
    Ok(())
}

#[test]
fn installed_audio_is_verified_before_exposing_the_first_library() -> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let result = publish_with_checkpoint(
        root,
        "PIONEER",
        |stage| Ok(build(stage, "PIONEER", "original")?),
        |boundary| {
            if boundary == Stop::FirstMove {
                fs::write(root.join(CONTENTS).join("track.wav"), "unexpected bytes")?;
            }
            Ok(())
        },
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("audio files differ")
    );
    assert!(!root.join("PIONEER").exists());
    assert!(!root.join(".wavebox/transaction/committed").exists());
    Ok(())
}

#[test]
fn first_export_rollback_can_resume_between_library_and_audio_moves() -> Result<(), Box<dyn Error>>
{
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    interrupt(root, Layout::HfsPlus, Stop::Installed)?;
    let live = root.join(".PIONEER");
    let staged = root
        .join(STATE)
        .join(TRANSACTION)
        .join(CANDIDATE)
        .join(".PIONEER");
    move_tree(&live, &staged)?;
    recover_managed_export(root)?;
    assert!(!live.exists());
    assert!(!root.join(CONTENTS).exists());
    publish(root, ".PIONEER", "original")?;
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
        // Older fixture publishers staged the full audio tree on every update.
        let journal = tx.join(INTENT);
        let mut intent = read_json::<Intent>(&journal)?.ok_or("missing fixture journal")?;
        intent.incremental_audio = false;
        write_json(&journal, &intent)?;
        fs::copy(
            root.join("Contents/track.wav"),
            tx.join("candidate/Contents/track.wav"),
        )?;
        let live = root.join(layout.name());
        move_tree(&live, &tx.join(CANDIDATE).join(layout.name()))?;
        if backup_already_restored {
            move_tree(&tx.join(BACKUP), &live)?;
        }
        let failed = publish_fixture(root, layout.name(), |_| {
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

fn incremental_intended_audio() -> super::Tree {
    let mut audio = super::Tree::new();
    audio.insert("album".into(), None);
    audio.insert(
        "album/new.wav".into(),
        Some(super::digest_bytes(b"new audio")),
    );
    audio.insert(
        "track.wav".into(),
        Some(super::digest_bytes(b"changed audio")),
    );
    audio
}

#[test]
fn incremental_audio_recovers_at_each_move_boundary() -> Result<(), Box<dyn Error>> {
    for (stop, occurrence) in [
        (Stop::Staging, 1),
        (Stop::Journaled, 1),
        (Stop::FirstMove, 1),
        (Stop::AudioMove, 1),
        (Stop::AudioMove, 2),
        (Stop::AudioMove, 3),
        (Stop::Installed, 1),
        (Stop::Committed, 1),
        (Stop::Recorded, 1),
        (Stop::Retired, 1),
    ] {
        let volume = tempfile::tempdir()?;
        let root = volume.path();
        publish(root, "PIONEER", "original")?;
        fs::write(root.join("unrelated.txt"), "keep")?;
        let next = incremental_intended_audio();
        let target = super::SyncTarget::inspect(root, false)?;
        let mut checkpoints = 0;
        let error = target
            .publish_with_checkpoint(
                super::Publication::CatalogSync(next),
                |candidate, _| {
                    fs::create_dir_all(candidate.join("Contents/album"))?;
                    fs::write(candidate.join("Contents/album/new.wav"), "new audio")?;
                    fs::write(candidate.join("Contents/track.wav"), "changed audio")?;
                    fs::create_dir(candidate.join("PIONEER"))?;
                    fs::write(candidate.join("PIONEER/legacy"), "edited")?;
                    fs::write(candidate.join("PIONEER/modern"), "edited")?;
                    Ok(())
                },
                |boundary| {
                    if boundary == stop {
                        checkpoints += 1;
                        if checkpoints == occurrence {
                            return Err(io::Error::other("interrupted"));
                        }
                    }
                    Ok(())
                },
            )
            .unwrap_err();
        assert!(error.to_string().contains("interrupted"), "{error}");
        recover_managed_export(root)?;
        recover_managed_export(root)?;
        let committed = matches!(stop, Stop::Committed | Stop::Recorded | Stop::Retired);
        assert_eq!(
            fs::read_to_string(root.join("PIONEER/legacy"))?,
            if committed { "edited" } else { "original" }
        );
        assert_eq!(
            fs::read_to_string(root.join("PIONEER/modern"))?,
            if committed { "edited" } else { "original" }
        );
        assert_eq!(
            fs::read_to_string(root.join("Contents/track.wav"))?,
            if committed {
                "changed audio"
            } else {
                "unchanged audio"
            }
        );
        assert_eq!(root.join("Contents/album/new.wav").exists(), committed);
        assert_eq!(fs::read_to_string(root.join("unrelated.txt"))?, "keep");
    }
    Ok(())
}

#[test]
fn catalog_audio_inventory_ignores_only_valid_companion_sidecars() -> io::Result<()> {
    let volume = tempfile::tempdir()?;
    let root = volume.path();
    fs::write(root.join("track.wav"), "music")?;
    fs::write(root.join("._track.wav"), [0, 5, 0x16, 7, 0, 2, 0, 0])?;
    fs::write(root.join("._orphan.wav"), [0, 5, 0x16, 7, 0, 2, 0, 0])?;
    fs::write(root.join("second.wav"), "music")?;
    fs::write(root.join("._second.wav"), "ordinary file")?;
    let tree = super::read_audio_tree(root, false, true)?.unwrap();
    assert!(!tree.contains_key(Path::new("._track.wav")));
    assert!(tree.contains_key(Path::new("._orphan.wav")));
    assert!(tree.contains_key(Path::new("._second.wav")));
    Ok(())
}

#[test]
fn interrupted_resync_recovers_the_exact_reviewed_player_generation() -> Result<(), Box<dyn Error>>
{
    let root = tempfile::tempdir()?;
    let root = root.path();
    publish(root, "PIONEER", "original")?;
    let generation = super::history_generation(root, "PIONEER")?;
    assert!(generation.is_some());
    let sidecar = root.join("PIONEER/.DS_Store");
    fs::write(&sidecar, "player-era metadata")?;
    let target = super::SyncTarget::inspect(root, false)?;
    let planned_audio = target.previous_audio().cloned().ok_or("missing audio")?;
    let result = target.publish_with_checkpoint(
        super::Publication::CatalogSync(planned_audio),
        |stage, _| {
            fs::create_dir(stage.join("Contents"))?;
            fs::create_dir(stage.join("PIONEER"))?;
            fs::write(stage.join("PIONEER/legacy"), "edited")?;
            fs::write(stage.join("PIONEER/modern"), "edited")?;
            Ok(())
        },
        |boundary| {
            if boundary == Stop::Installed {
                return Err(io::Error::other("simulated interruption"));
            }
            Ok(())
        },
    );
    assert_eq!(result.unwrap_err().to_string(), "simulated interruption");
    recover_managed_export(root)?;
    assert_eq!(fs::read_to_string(root.join("PIONEER/legacy"))?, "original");
    assert_eq!(fs::read_to_string(sidecar)?, "player-era metadata");
    assert_eq!(super::history_generation(root, "PIONEER")?, generation);
    assert!(!root.join(STATE).join(TRANSACTION).exists());
    assert!(!root.join(STATE).join(CLEANUP).exists());
    Ok(())
}

#[test]
fn recovery_restores_or_commits_the_settings_with_their_library() -> Result<(), Box<dyn Error>> {
    let player = "MYSETTING.DAT";
    let optional = baken_export::settings::OPTIONAL;
    for (stop, expected) in [(Stop::Installed, "original"), (Stop::Committed, "edited")] {
        let volume = tempfile::tempdir()?;
        let root = volume.path();
        publish_fixture(root, "PIONEER", |stage| {
            build(stage, "PIONEER", "original")?;
            fs::write(stage.join("PIONEER").join(player), "original")?;
            fs::write(stage.join("PIONEER").join(optional), "keep")?;
            Ok(())
        })?;
        let target = super::SyncTarget::inspect(root, false)?;
        let audio = target.previous_audio().cloned().ok_or("missing audio")?;
        let error = target
            .publish_with_checkpoint(
                super::Publication::CatalogSync(audio),
                |stage, _| {
                    fs::create_dir(stage.join("Contents"))?;
                    fs::create_dir(stage.join("PIONEER"))?;
                    fs::write(stage.join("PIONEER/legacy"), "edited")?;
                    fs::write(stage.join("PIONEER/modern"), "edited")?;
                    fs::write(stage.join("PIONEER").join(player), "edited")?;
                    Ok(())
                },
                |boundary| {
                    if boundary == stop {
                        Err(io::Error::other("interrupted"))
                    } else {
                        Ok(())
                    }
                },
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "interrupted");
        recover_managed_export(root)?;
        recover_managed_export(root)?;
        let library = root.join("PIONEER");
        assert_eq!(fs::read_to_string(library.join("legacy"))?, expected);
        assert_eq!(fs::read_to_string(library.join(player))?, expected);
        assert_eq!(fs::read_to_string(library.join(optional))?, "keep");
    }
    Ok(())
}
