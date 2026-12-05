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
