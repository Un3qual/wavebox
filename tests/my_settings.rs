use std::{error::Error, fs, path::Path};

use baken_export::settings::{OPTIONAL, REQUIRED};
use wavebox::{
    CatalogExportSelection, UsbMySettingsProfile, add_local_audio, create_native_playlist,
    export_catalog_tree_with_settings,
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

fn settings_file(name: &str) -> Vec<u8> {
    let mixer = name == "DJMMYSETTING.DAT";
    let payload_len = if mixer {
        52
    } else if name == OPTIONAL {
        32
    } else {
        40_u32
    };
    let mut bytes = vec![0; 104 + payload_len as usize];
    bytes[0] = 96;
    bytes[4..11].copy_from_slice(b"PIONEER");
    bytes[36..46].copy_from_slice(b"rekordbox\0");
    bytes[100..104].copy_from_slice(&payload_len.to_le_bytes());
    bytes[104..].fill(128);
    let checksum_region = if mixer { &bytes } else { &bytes[104..] };
    let mut checksum = 0_u16;
    for &value in checksum_region {
        checksum ^= u16::from(value) << 8;
        for _ in 0..8 {
            let polynomial = if checksum & 0x8000 == 0 { 0 } else { 0x1021 };
            checksum = (checksum << 1) ^ polynomial;
        }
    }
    bytes.extend_from_slice(&checksum.to_le_bytes());
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

fn profile_files(folder: &Path) -> Result<()> {
    fs::create_dir(folder)?;
    for name in REQUIRED {
        fs::write(folder.join(name), settings_file(name))?;
    }
    Ok(())
}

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
    for frame in 0..44_100 {
        let phase = frame as f64 * std::f64::consts::TAU * 220.0 / 44_100.0;
        writer.write_sample((phase.sin() * 4_000.0) as i16)?;
    }
    writer.finalize()?;
    Ok(())
}

#[test]
fn captures_validated_settings_verbatim_for_both_fresh_package_layouts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let usb = dir.path().join("usb");
    fs::create_dir(&usb)?;
    let settings_path = usb.join(".PIONEER");
    profile_files(&settings_path)?;
    fs::write(settings_path.join(OPTIONAL), settings_file(OPTIONAL))?;
    fs::write(settings_path.join("OTHERSETTING.DAT"), b"unrelated file")?;
    let settings = UsbMySettingsProfile::load(&usb)?;
    assert_eq!(settings.file_count(), 4);
    fs::write(settings_path.join(REQUIRED[0]), b"changed after capture")?;

    let catalog = dir.path().join("catalog.sqlite");
    let media = dir.path().join("Track.wav");
    audio(&media)?;
    let id = create_native_playlist(&catalog, "Settings demo")?;
    add_local_audio(&catalog, id, &[media])?;
    let selection = [CatalogExportSelection::Playlist(id)];
    let parent = dir.path().join("packages");
    fs::create_dir(&parent)?;
    profile_files(&parent.join("PIONEER"))?;
    fs::write(
        parent.join("PIONEER").join(REQUIRED[0]),
        b"unrelated existing settings",
    )?;

    for (hfs, folder) in [(false, "PIONEER"), (true, ".PIONEER")] {
        let package =
            export_catalog_tree_with_settings(&catalog, &selection, &parent, hfs, &settings)?;
        for name in REQUIRED.into_iter().chain([OPTIONAL]) {
            assert_eq!(
                fs::read(package.join(folder).join(name))?,
                settings_file(name)
            );
        }
        assert!(package.join(folder).join("rekordbox/export.pdb").is_file());
        assert!(
            package
                .join(folder)
                .join("rekordbox/exportLibrary.db")
                .is_file()
        );
        assert!(!package.join(folder).join("OTHERSETTING.DAT").exists());
    }
    assert_eq!(
        fs::read(settings_path.join(REQUIRED[0]))?,
        b"changed after capture"
    );
    assert_eq!(
        fs::read(parent.join("PIONEER").join(REQUIRED[0]))?,
        b"unrelated existing settings"
    );
    Ok(())
}

#[test]
fn rejects_corrupt_incomplete_and_ambiguous_profile_folders() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let visible = dir.path().join("PIONEER");
    profile_files(&visible)?;
    assert_eq!(UsbMySettingsProfile::load(dir.path())?.file_count(), 3);
    let optional = visible.join(OPTIONAL);
    let mut broken = settings_file(OPTIONAL);
    broken[110] ^= 1;
    fs::write(&optional, broken)?;
    let error = UsbMySettingsProfile::load(dir.path())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(OPTIONAL) && error.contains("checksum"),
        "{error}"
    );
    fs::remove_file(optional)?;
    fs::remove_file(visible.join(REQUIRED[0]))?;
    assert!(UsbMySettingsProfile::load(dir.path()).is_err());
    fs::write(visible.join(REQUIRED[0]), settings_file(REQUIRED[0]))?;
    profile_files(&dir.path().join(".PIONEER"))?;
    assert!(UsbMySettingsProfile::load(dir.path()).is_err());
    assert_eq!(UsbMySettingsProfile::load(&visible)?.file_count(), 3);
    Ok(())
}

#[test]
fn edited_player_settings_round_trip_without_changing_other_bytes_or_source_files() -> Result<()> {
    use baken_export::settings::validate;
    use wavebox::{UsbPlayerSetting, UsbTempoRange};

    let dir = tempfile::tempdir()?;
    let source = dir.path().join("source");
    profile_files(&source)?;
    fs::write(source.join(OPTIONAL), settings_file(OPTIONAL))?;

    let mut original = settings_file("MYSETTING.DAT");
    original[20] = 0xa7; // Extra data after the brand name.
    original[111] = 0x29; // An opaque payload byte adjacent to the known settings.
    original[146] = 0xa8; // The validator accepts this opaque trailer value.
    original[144..146].copy_from_slice(&[0xac, 0x42]);
    fs::write(source.join("MYSETTING.DAT"), &original)?;

    let mut profile = UsbMySettingsProfile::load(&source)?;
    assert!(profile.player_setting_is(UsbPlayerSetting::AutoCue(false)));
    assert!(profile.player_setting_is(UsbPlayerSetting::TempoRange(UsbTempoRange::SixPercent)));
    let edits = [
        UsbPlayerSetting::Quantize(true),
        UsbPlayerSetting::VinylMode(true),
        UsbPlayerSetting::AutoCue(true),
        UsbPlayerSetting::MasterTempo(true),
        UsbPlayerSetting::TempoRange(UsbTempoRange::Wide),
    ];
    for setting in edits {
        profile.set_player_setting(setting);
        assert!(profile.player_setting_is(setting));
    }

    let catalog = dir.path().join("catalog.sqlite");
    let track = dir.path().join("Track.wav");
    audio(&track)?;
    let id = create_native_playlist(&catalog, "Custom player settings")?;
    add_local_audio(&catalog, id, &[track])?;
    let package = export_catalog_tree_with_settings(
        &catalog,
        &[CatalogExportSelection::Playlist(id)],
        dir.path(),
        false,
        &profile,
    )?;
    let edited = package.join("PIONEER/MYSETTING.DAT");
    validate(&edited)?;

    let mut expected = original.clone();
    for offset in [114, 137, 138, 139] {
        expected[offset] = 0x81;
    }
    expected[140] = 0x83;
    expected[144..146].copy_from_slice(&[0xff, 0x87]);
    assert_eq!(fs::read(edited)?, expected);
    assert_eq!(fs::read(source.join("MYSETTING.DAT"))?, original);
    for name in ["MYSETTING2.DAT", "DJMMYSETTING.DAT", OPTIONAL] {
        assert_eq!(
            fs::read(package.join("PIONEER").join(name))?,
            fs::read(source.join(name))?,
        );
    }
    let reloaded = UsbMySettingsProfile::load(&package)?;
    assert!(
        edits
            .into_iter()
            .all(|setting| reloaded.player_setting_is(setting))
    );
    Ok(())
}

#[test]
fn managed_sync_installs_captured_profile_and_keeps_settings_on_resync() -> Result<()> {
    use wavebox::{
        UsbPlayerSetting, preview_catalog_tree_sync, preview_catalog_tree_sync_with_settings,
        sync_catalog_playlist,
    };

    let dir = tempfile::tempdir()?;
    let source = dir.path().join("source");
    profile_files(&source)?;
    fs::write(source.join(OPTIONAL), settings_file(OPTIONAL))?;
    let original = UsbMySettingsProfile::load(&source)?;
    fs::remove_file(source.join(OPTIONAL))?;
    let mut replacement = UsbMySettingsProfile::load(&source)?;
    replacement.set_player_setting(UsbPlayerSetting::AutoCue(true));
    let catalog = dir.path().join("catalog.sqlite");
    let track = dir.path().join("Track.wav");
    audio(&track)?;
    let id = create_native_playlist(&catalog, "Settings demo")?;
    add_local_audio(&catalog, id, &[track])?;
    let selection = [CatalogExportSelection::Playlist(id)];

    for (hfs, name) in [(false, "visible"), (true, "hidden")] {
        let destination = dir.path().join(name);
        fs::create_dir(&destination)?;
        let plan = preview_catalog_tree_sync_with_settings(
            &catalog,
            &selection,
            &destination,
            hfs,
            &original,
        )?;
        assert_eq!(plan.settings_file_count(), 4);
        assert_eq!(fs::read_dir(&destination)?.count(), 0);
        sync_catalog_playlist(plan)?;

        let library = destination.join(if hfs { ".PIONEER" } else { "PIONEER" });
        let stale_plan = preview_catalog_tree_sync(&catalog, &selection, &destination, hfs)?;
        let mut device_settings = settings_file(OPTIONAL);
        device_settings[20] = 0xa7; // Change an opaque header byte outside the checksum.
        fs::write(library.join(OPTIONAL), &device_settings)?;
        assert!(sync_catalog_playlist(stale_plan).is_err());

        let plan = preview_catalog_tree_sync_with_settings(
            &catalog,
            &selection,
            &destination,
            hfs,
            &replacement,
        )?;
        assert_eq!(plan.settings_file_count(), 3);
        sync_catalog_playlist(plan)?;
        let plan = preview_catalog_tree_sync(&catalog, &selection, &destination, hfs)?;
        assert_eq!(plan.settings_file_count(), 0);
        sync_catalog_playlist(plan)?;

        let installed = UsbMySettingsProfile::load(&library)?;
        assert!(installed.player_setting_is(UsbPlayerSetting::AutoCue(true)));
        assert_eq!(fs::read(library.join(OPTIONAL))?, device_settings);
        assert!(library.join("rekordbox/export.pdb").is_file());
        assert!(library.join("rekordbox/exportLibrary.db").is_file());
    }
    Ok(())
}
