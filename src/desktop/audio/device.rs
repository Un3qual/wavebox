use std::{fs, io, path::Path};

#[cfg(not(target_os = "macos"))]
use std::sync::mpsc::SyncSender;

use rodio::cpal::{
    self, BufferSize, Device,
    traits::{DeviceTrait, HostTrait},
};
#[cfg(not(target_os = "macos"))]
use rodio::stream::{DeviceSinkBuilder, MixerDeviceSink, supported_output_configs};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::desktop) struct AudioDevice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::desktop) struct RecordingInput {
    pub device: AudioDevice,
    pub pair: u16,
}

pub(in crate::desktop) fn pair_label(pair: u16) -> String {
    let left = u32::from(pair) * 2 + 1;
    format!("{left}/{}", left + 1)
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

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::desktop) enum OutputRoute {
    #[default]
    Stereo,
    Headphones,
    ExternalTwo,
    ExternalFour,
}

impl OutputRoute {
    pub const OPTIONS: [Self; 4] = [
        Self::Stereo,
        Self::Headphones,
        Self::ExternalTwo,
        Self::ExternalFour,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Stereo => "Stereo",
            Self::Headphones => "Master + headphones",
            Self::ExternalTwo => "External mixer · 2 decks",
            Self::ExternalFour => "External mixer · 4 decks",
        }
    }

    pub fn pairs(self) -> &'static str {
        match self {
            Self::Stereo => "",
            Self::Headphones => "Master 1/2 · Headphones 3/4",
            Self::ExternalTwo => "Deck A 1/2 · Deck B 3/4",
            Self::ExternalFour => "Deck A 1/2 · Deck B 3/4 · Deck C 5/6 · Deck D 7/8",
        }
    }

    pub fn external_decks(self) -> Option<usize> {
        match self {
            Self::ExternalTwo => Some(2),
            Self::ExternalFour => Some(4),
            Self::Stereo | Self::Headphones => None,
        }
    }

    pub fn is_external(self) -> bool {
        self.external_decks().is_some()
    }

    pub fn minimum_channels(self) -> Option<u16> {
        match self {
            Self::Stereo => None,
            Self::Headphones | Self::ExternalTwo => Some(4),
            Self::ExternalFour => Some(8),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(from = "SavedOutputPreferences")]
pub(in crate::desktop) struct OutputPreferences {
    pub device: Option<AudioDevice>,
    pub buffer: OutputBuffer,
    pub route: OutputRoute,
    pub recording_input: Option<RecordingInput>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SavedOutputPreferences {
    device: Option<AudioDevice>,
    buffer: OutputBuffer,
    route: Option<OutputRoute>,
    headphone_pair: bool,
    recording_input: Option<RecordingInput>,
}

impl From<SavedOutputPreferences> for OutputPreferences {
    fn from(saved: SavedOutputPreferences) -> Self {
        let legacy = if saved.headphone_pair {
            OutputRoute::Headphones
        } else {
            OutputRoute::Stereo
        };
        Self {
            device: saved.device,
            buffer: saved.buffer,
            route: saved.route.unwrap_or(legacy),
            recording_input: saved.recording_input,
        }
    }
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
            return if self.route.is_external() {
                None
            } else {
                default().map(|device| (device, true))
            };
        }
        if self.route.is_external() {
            None
        } else {
            default().map(|device| (device, false))
        }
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

#[cfg(not(target_os = "macos"))]
pub(super) fn open_multichannel_stream(
    device: Device,
    requested_buffer: BufferSize,
    errors: SyncSender<String>,
    channels: u16,
) -> super::AudioResult<MixerDeviceSink> {
    let preferred = device.default_output_config().ok();
    let alternatives = supported_output_configs(&device).ok().into_iter().flatten();
    for config in preferred
        .into_iter()
        .chain(alternatives)
        .filter(|config| config.channels() >= channels)
    {
        for buffer in [
            Some(requested_buffer),
            (requested_buffer != BufferSize::Default).then_some(BufferSize::Default),
        ]
        .into_iter()
        .flatten()
        {
            let errors = errors.clone();
            let result = DeviceSinkBuilder::default()
                .with_device(device.clone())
                .with_supported_config(&config)
                .with_buffer_size(buffer)
                .with_error_callback(move |error| {
                    let _ = errors.try_send(error.to_string());
                })
                .open_stream();
            if let Ok(stream) = result {
                return Ok(stream);
            }
        }
    }
    Err(
        format!("This device has no usable output configuration with at least {channels} channels")
            .into(),
    )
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
    pub available: Vec<AudioDevice>,
}

impl OutputDevices {
    pub fn scan() -> Result<Self, cpal::DevicesError> {
        let host = cpal::default_host();
        let default = host.default_output_device().as_ref().map(device_name);
        let mut available = host
            .output_devices()?
            .filter_map(|device| {
                Some(AudioDevice {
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
            device: Some(AudioDevice {
                id: "coreaudio:external-uid".into(),
                name: "USB audio".into(),
            }),
            buffer: OutputBuffer::Frames512,
            route: OutputRoute::Headphones,
            recording_input: None,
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
    fn external_routing_never_uses_an_unselected_or_fallback_device() {
        let mut requested = OutputPreferences {
            route: OutputRoute::ExternalTwo,
            ..OutputPreferences::default()
        };
        let default = || panic!("external routes cannot use the default output");
        assert_eq!(requested.resolve::<&str>(|_| None, default), None);
        requested.device = Some(AudioDevice {
            id: "coreaudio:external-uid".into(),
            name: "USB audio".into(),
        });
        assert_eq!(requested.resolve::<&str>(|_| None, default), None);
        assert_eq!(
            requested.resolve(|_| Some("external"), default),
            Some(("external", false))
        );
    }

    #[test]
    fn legacy_headphone_selection_still_loads() {
        for (value, route) in [
            (true, OutputRoute::Headphones),
            (false, OutputRoute::Stereo),
        ] {
            let old = format!(r#"{{"headphone_pair":{value},"buffer":"Frames512"}}"#);
            let loaded: OutputPreferences = serde_json::from_str(&old).unwrap();
            assert_eq!(loaded.route, route);
            assert_eq!(loaded.buffer, OutputBuffer::Frames512);
        }
    }

    #[test]
    fn external_routing_survives_preferences_roundtrip() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("catalog.sqlite");
        let preferences_path = path.with_added_extension("audio.json");
        fs::write(&preferences_path, r#"{"route":"ExternalFour"}"#).unwrap();
        let preferences = OutputPreferences::load(&path).unwrap();

        preferences.save(&path).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(preferences_path).unwrap()).unwrap();
        assert_eq!(written["route"], "ExternalFour");
    }

    #[test]
    fn external_return_selection_survives_preferences_roundtrip() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("catalog.sqlite");
        let preferences_path = path.with_added_extension("audio.json");
        fs::write(
            &preferences_path,
            r#"{"route":"ExternalTwo","recording_input":{"device":{"id":"coreaudio:interface-input","name":"Mixer return"},"pair":1}}"#,
        ).unwrap();
        let preferences = OutputPreferences::load(&path).unwrap();

        preferences.save(&path).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(preferences_path).unwrap()).unwrap();
        assert_eq!(
            written["recording_input"]["device"]["id"],
            "coreaudio:interface-input"
        );
        assert_eq!(written["recording_input"]["pair"], 1);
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
            device: Some(AudioDevice {
                id: "coreaudio:external-uid".into(),
                name: "USB audio".into(),
            }),
            buffer: OutputBuffer::Frames512,
            route: OutputRoute::Headphones,
            recording_input: None,
        };
        requested.save(&path).unwrap();
        assert_eq!(OutputPreferences::load(&path).unwrap(), requested);
        let restored = OutputPreferences {
            device: None,
            buffer: OutputBuffer::Auto,
            route: OutputRoute::Stereo,
            recording_input: None,
        };
        restored.save(&path).unwrap();
        assert_eq!(OutputPreferences::load(&path).unwrap(), restored);
        assert_eq!(restored.buffer.setting(), rodio::cpal::BufferSize::Default);
    }
}
