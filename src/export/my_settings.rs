use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use baken_export::settings::{OPTIONAL, REQUIRED, validate};

const PLAYER_FILE: &str = "MYSETTING.DAT";

/// Player tempo ranges supported by a My Settings profile.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsbTempoRange {
    SixPercent = 0x80,
    TenPercent,
    SixteenPercent,
    Wide,
}

/// A setting and its desired value in the player portion of a My Settings profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsbPlayerSetting {
    Quantize(bool),
    VinylMode(bool),
    AutoCue(bool),
    MasterTempo(bool),
    TempoRange(UsbTempoRange),
}

impl UsbPlayerSetting {
    fn encoded(self) -> (usize, u8) {
        // MYSETTING.DAT field positions and values match rbox-setting v0.3.2
        // and its one-setting-per-file Rekordbox fixtures.
        let toggle = |enabled| 0x80 | u8::from(enabled);
        match self {
            Self::Quantize(enabled) => (114, toggle(enabled)),
            Self::VinylMode(enabled) => (137, toggle(enabled)),
            Self::AutoCue(enabled) => (138, toggle(enabled)),
            Self::MasterTempo(enabled) => (139, toggle(enabled)),
            Self::TempoRange(range) => (140, range as u8),
        }
    }
}

/// A working copy of supported Rekordbox My Settings files, validated at capture.
#[derive(Clone, Debug)]
pub struct UsbMySettingsProfile {
    files: Vec<(&'static str, Vec<u8>)>,
}

impl UsbMySettingsProfile {
    /// Read a settings folder, or a USB root containing a complete `PIONEER` or `.PIONEER` settings folder.
    pub fn load(source: &Path) -> io::Result<Self> {
        let directory = settings_directory(source)?;
        let names = REQUIRED
            .into_iter()
            .chain(directory.join(OPTIONAL).try_exists()?.then_some(OPTIONAL));
        let snapshot = tempfile::tempdir()?;
        let mut files = Vec::new();
        for name in names {
            let original = directory.join(name);
            if !original.symlink_metadata()?.file_type().is_file() {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("{name} must be a regular file"),
                ));
            }
            // Supported files are tiny. Validate the captured bytes so later source changes cannot alter the package.
            let mut bytes = Vec::new();
            File::open(&original)?.take(1024).read_to_end(&mut bytes)?;
            let captured = snapshot.path().join(name);
            fs::write(&captured, &bytes)?;
            validate(&captured).map_err(|error| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    format!("{}: {error}", original.display()),
                )
            })?;
            files.push((name, bytes));
        }
        Ok(Self { files })
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Report whether the captured player setting has the given value.
    pub fn player_setting_is(&self, setting: UsbPlayerSetting) -> bool {
        let (offset, value) = setting.encoded();
        self.files
            .iter()
            .any(|(name, bytes)| *name == PLAYER_FILE && bytes[offset] == value)
    }

    /// Edit one player setting in the captured profile used for fresh packages.
    pub fn set_player_setting(&mut self, setting: UsbPlayerSetting) {
        let Some((_, bytes)) = self.files.iter_mut().find(|(name, _)| *name == PLAYER_FILE) else {
            return;
        };
        let (offset, value) = setting.encoded();
        if bytes[offset] == value {
            return;
        }
        bytes[offset] = value;
        let mut crc = 0_u16;
        for &byte in &bytes[104..144] {
            crc ^= u16::from(byte) << 8;
            for _ in 0..8 {
                let polynomial = if crc & 0x8000 == 0 { 0 } else { 0x1021 };
                crc = (crc << 1) ^ polynomial;
            }
        }
        bytes[144..146].copy_from_slice(&crc.to_le_bytes());
    }

    pub(super) fn stage(&self, library_directory: &Path) -> io::Result<()> {
        for (name, bytes) in &self.files {
            let mut file = File::create_new(library_directory.join(name))?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        Ok(())
    }
}

fn settings_directory(source: &Path) -> io::Result<PathBuf> {
    let mut matches = [
        source.to_owned(),
        source.join("PIONEER"),
        source.join(".PIONEER"),
    ]
    .into_iter()
    .filter(|directory| REQUIRED.iter().all(|name| directory.join(name).is_file()));
    let directory = matches.next().ok_or_else(|| {
        io::Error::new(
            ErrorKind::NotFound,
            format!(
                "No complete My Settings profile in {}. Choose a folder containing {}.",
                source.display(),
                REQUIRED.join(", "),
            ),
        )
    })?;
    if matches.next().is_some() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Choose the exact My Settings folder. This location has more than one complete profile.",
        ));
    }
    Ok(directory)
}
