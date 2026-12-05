use std::{fs, io, path::Path};

use rodio::cpal::{
    self, BufferSize, Device,
    traits::{DeviceTrait, HostTrait},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::desktop) struct OutputDevice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::desktop) enum OutputBuffer {
    Auto,
    Frames128,
    #[default]
    Frames256,
    Frames512,
    Frames1024,
}

impl OutputBuffer {
    pub const OPTIONS: [Self; 5] = [
        Self::Auto,
        Self::Frames128,
        Self::Frames256,
        Self::Frames512,
        Self::Frames1024,
    ];

    pub fn setting(self) -> BufferSize {
        match self {
            Self::Auto => BufferSize::Default,
            Self::Frames128 => BufferSize::Fixed(128),
            Self::Frames256 => BufferSize::Fixed(256),
            Self::Frames512 => BufferSize::Fixed(512),
            Self::Frames1024 => BufferSize::Fixed(1024),
        }
    }

    pub fn label(self) -> String {
        buffer_label(self.setting())
    }
}

pub(in crate::desktop) fn buffer_label(setting: BufferSize) -> String {
    match setting {
        BufferSize::Default => "Device default".into(),
        BufferSize::Fixed(frames) => format!("{frames} frames"),
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(in crate::desktop) struct OutputPreferences {
    pub device: Option<OutputDevice>,
    pub buffer: OutputBuffer,
    pub headphone_pair: bool,
}

impl OutputPreferences {
    pub fn load(catalog: &Path) -> io::Result<Self> {
        match fs::read(catalog.with_added_extension("audio.json")) {
            Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, catalog: &Path) -> io::Result<()> {
        let path = catalog.with_added_extension("audio.json");
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(file.as_file_mut(), self).map_err(io::Error::other)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }

    fn resolve<T>(
        &self,
        find: impl FnOnce(&str) -> Option<T>,
        default: impl FnOnce() -> Option<T>,
    ) -> Option<(T, bool)> {
        if let Some(saved) = &self.device {
            if let Some(device) = find(&saved.id) {
                return Some((device, false));
            }
            return default().map(|device| (device, true));
        }
        default().map(|device| (device, false))
    }

    pub(super) fn resolve_device(&self) -> Option<(Device, bool)> {
        let host = cpal::default_host();
        self.resolve(
            |id| {
                let device = host.device_by_id(&id.parse().ok()?)?;
                device.supports_output().then_some(device)
            },
            || host.default_output_device(),
        )
    }
}

pub(super) fn device_name(device: &Device) -> String {
    device.description().map_or_else(
        |_| "Unnamed output".into(),
        |description| description.name().to_owned(),
    )
}

#[derive(Default)]
pub(in crate::desktop) struct OutputDevices {
    pub default: Option<String>,
    pub available: Vec<OutputDevice>,
}

impl OutputDevices {
    pub fn scan() -> Result<Self, cpal::DevicesError> {
        let host = cpal::default_host();
        let default = host.default_output_device().as_ref().map(device_name);
        let mut available = host
            .output_devices()?
            .filter_map(|device| {
                Some(OutputDevice {
                    id: device.id().ok()?.to_string(),
                    name: device_name(&device),
                })
            })
            .collect::<Vec<_>>();
        available.sort_unstable_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        available.dedup_by(|a, b| a.id == b.id);
        Ok(Self { default, available })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_selection_uses_system_default_without_changing_the_preference() {
        let requested = OutputPreferences {
            device: Some(OutputDevice {
                id: "coreaudio:external-uid".into(),
                name: "USB audio".into(),
            }),
            buffer: OutputBuffer::Frames512,
            headphone_pair: true,
        };
        let choose = |explicit| requested.resolve(|_| explicit, || Some("internal"));
        assert_eq!(choose(None), Some(("internal", true)));
        assert_eq!(choose(Some("external")), Some(("external", false)));
        assert_eq!(requested.device.unwrap().name, "USB audio");
        assert_eq!(
            OutputPreferences::default().resolve::<()>(|_| None, || None),
            None
        );
    }

    #[test]
    fn device_and_buffer_preferences_reopen_and_can_return_to_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("catalog.sqlite");
        assert_eq!(
            OutputPreferences::load(&path).unwrap(),
            OutputPreferences::default()
        );
        let requested = OutputPreferences {
            device: Some(OutputDevice {
                id: "coreaudio:external-uid".into(),
                name: "USB audio".into(),
            }),
            buffer: OutputBuffer::Frames512,
            headphone_pair: true,
        };
        requested.save(&path).unwrap();
        assert_eq!(OutputPreferences::load(&path).unwrap(), requested);
        let restored = OutputPreferences {
            device: None,
            buffer: OutputBuffer::Auto,
            headphone_pair: false,
        };
        restored.save(&path).unwrap();
        assert_eq!(OutputPreferences::load(&path).unwrap(), restored);
        assert_eq!(restored.buffer.setting(), rodio::cpal::BufferSize::Default);
    }
}
