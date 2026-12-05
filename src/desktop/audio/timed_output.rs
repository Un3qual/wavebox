use std::{
    num::{NonZeroU16, NonZeroU32},
    sync::{Arc, mpsc::SyncSender},
};

use rodio::{
    cpal::{
        self, BufferSize, Device, FromSample, SampleFormat, SizedSample, Stream,
        SupportedStreamConfig,
        traits::{DeviceTrait, StreamTrait},
    },
    mixer::{Mixer, MixerSource, mixer},
    stream::supported_output_configs,
};

use super::{AudioResult, link_clock::LinkClock};

pub(super) struct OutputSink {
    _stream: Stream,
    pub mixer: Mixer,
    pub channels: NonZeroU16,
    pub rate: NonZeroU32,
    pub buffer: BufferSize,
}

impl OutputSink {
    pub fn open(
        device: &Device,
        minimum_channels: u16,
        buffer: BufferSize,
        clock: &Arc<LinkClock>,
        errors: &SyncSender<String>,
    ) -> AudioResult<Self> {
        let default = device.default_output_config();
        let mut default_error = None;
        if let Ok(config) = &default
            && config.channels() >= minimum_channels
        {
            match Self::build(device, config, buffer, clock.clone(), errors.clone()) {
                Ok(sink) => return Ok(sink),
                Err(error) => default_error = Some(error),
            }
        }
        for config in
            supported_output_configs(device)?.filter(|config| config.channels() >= minimum_channels)
        {
            for size in [
                Some(buffer),
                (buffer != BufferSize::Default).then_some(BufferSize::Default),
            ]
            .into_iter()
            .flatten()
            {
                match Self::build(device, &config, size, clock.clone(), errors.clone()) {
                    Ok(sink) => return Ok(sink),
                    Err(error) if default_error.is_none() => default_error = Some(error),
                    Err(_) => {}
                }
            }
        }
        Err(default_error.unwrap_or_else(|| {
            format!("This device has no usable configuration with {minimum_channels} or more output channels").into()
        }))
    }

    fn build(
        device: &Device,
        supported: &SupportedStreamConfig,
        buffer: BufferSize,
        clock: Arc<LinkClock>,
        errors: SyncSender<String>,
    ) -> AudioResult<Self> {
        let mut config = supported.config();
        config.buffer_size = buffer;
        let channels = NonZeroU16::new(config.channels).ok_or("Audio output has no channels")?;
        let rate = NonZeroU32::new(config.sample_rate).ok_or("Audio output has an invalid rate")?;
        let (mixer, samples) = mixer(channels, rate);
        macro_rules! open_format {
            ($($kind:ident => $sample:ty),+ $(,)?) => {
                match supported.sample_format() {
                    $(SampleFormat::$kind => build_stream::<$sample>(device, &config, samples, clock, errors)?,)+
                    _ => return Err("Unsupported audio output sample format".into()),
                }
            }
        }
        let stream = open_format!(
            F32 => f32, F64 => f64, I8 => i8, I16 => i16, I24 => cpal::I24, I32 => i32,
            I64 => i64, U8 => u8, U16 => u16, U24 => cpal::U24, U32 => u32, U64 => u64,
        );
        stream.play()?;
        Ok(Self {
            _stream: stream,
            mixer,
            channels,
            rate,
            buffer,
        })
    }
}

fn build_stream<S: SizedSample + FromSample<f32>>(
    device: &Device,
    config: &cpal::StreamConfig,
    mut samples: MixerSource,
    clock: Arc<LinkClock>,
    errors: SyncSender<String>,
) -> AudioResult<Stream> {
    let channels = usize::from(config.channels);
    let rate = config.sample_rate;
    Ok(device.build_output_stream::<S, _, _>(
        config,
        move |output, info| {
            let mut sample = || samples.next().map_or(S::EQUILIBRIUM, S::from_sample);
            if let Some(block) = clock.block(info.timestamp().playback, rate) {
                block.render(output.chunks_mut(channels), |frame| {
                    for value in frame {
                        *value = sample();
                    }
                });
            } else {
                for value in output {
                    *value = sample();
                }
            }
        },
        move |error| {
            let _ = errors.try_send(error.to_string());
        },
        None,
    )?)
}
