use std::{
    io::{BufWriter, Cursor, Seek, SeekFrom, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use cpal::{
    SampleFormat, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use crate::AudioError;

#[derive(Debug, Clone)]
pub struct InputDeviceInfo {
    pub id: String,
    pub name: String,
}

/// In-memory writer shared between the WAV writer and the capture handle.
///
/// hound's `WavWriter::finalize` consumes the writer without returning it, so
/// the recorded bytes are kept in a shared cursor that stays accessible after
/// finalization.
#[derive(Clone)]
struct SharedCursor {
    inner: Arc<Mutex<Cursor<Vec<u8>>>>,
}

impl SharedCursor {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Cursor::new(Vec::new()))),
        }
    }

    fn take_bytes(&self) -> Result<Vec<u8>, AudioError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| AudioError::Io("Failed to lock audio buffer".to_string()))?;
        let cursor = std::mem::replace(&mut *guard, Cursor::new(Vec::new()));
        Ok(cursor.into_inner())
    }
}

impl Write for SharedCursor {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner
            .lock()
            .map_err(|_| std::io::Error::other("audio buffer lock poisoned"))?
            .write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner
            .lock()
            .map_err(|_| std::io::Error::other("audio buffer lock poisoned"))?
            .flush()
    }
}

impl Seek for SharedCursor {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner
            .lock()
            .map_err(|_| std::io::Error::other("audio buffer lock poisoned"))?
            .seek(pos)
    }
}

type WavWriter = hound::WavWriter<BufWriter<SharedCursor>>;
type SharedWriter = Arc<Mutex<Option<WavWriter>>>;

/// An active audio capture session.
///
/// Dropping the handle stops the capture and discards the recording; call
/// [`CaptureHandle::stop`] to retrieve the recorded WAV bytes.
pub struct CaptureHandle {
    stream: Option<Stream>,
    writer: SharedWriter,
    buffer: SharedCursor,
    stopped: AtomicBool,
}

impl CaptureHandle {
    /// Stops the capture stream and returns the recording as WAV bytes.
    pub fn stop(&mut self) -> Result<Vec<u8>, AudioError> {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return Err(AudioError::Config(
                "capture has already been stopped".to_string(),
            ));
        }

        self.stream.take();

        let writer = {
            let mut guard = self
                .writer
                .lock()
                .map_err(|_| AudioError::Io("Failed to lock audio writer".to_string()))?;
            guard
                .take()
                .ok_or_else(|| AudioError::Wav("Audio writer missing".to_string()))?
        };

        writer
            .finalize()
            .map_err(|err| AudioError::Wav(err.to_string()))?;

        self.buffer.take_bytes()
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

pub(crate) fn list_input_devices(host: &cpal::Host) -> Result<Vec<InputDeviceInfo>, AudioError> {
    let devices = host
        .input_devices()
        .map_err(|err| AudioError::Device(err.to_string()))?;

    let mut infos = Vec::new();
    for device in devices {
        let description = match device.description() {
            Ok(description) => description,
            Err(err) => {
                tracing::warn!(%err, "Failed to read audio device description");
                continue;
            }
        };
        let name = description.name().to_string();
        let id = match device.id() {
            Ok(id) => id.to_string(),
            Err(err) => {
                tracing::warn!(%err, "Failed to read audio device id; falling back to name");
                name.clone()
            }
        };

        infos.push(InputDeviceInfo { id, name });
    }

    Ok(infos)
}

fn is_capture_sample_format(sample_format: SampleFormat) -> bool {
    matches!(
        sample_format,
        SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
    )
}

fn select_capture_config(
    configs: impl IntoIterator<Item = cpal::SupportedStreamConfigRange>,
) -> Option<cpal::SupportedStreamConfig> {
    configs
        .into_iter()
        .filter(|config| is_capture_sample_format(config.sample_format()))
        .max_by(|a, b| a.cmp_default_heuristics(b))
        .map(|config| {
            config
                .try_with_standard_sample_rate()
                .unwrap_or_else(|| config.with_max_sample_rate())
        })
}

pub(crate) fn start_capture(
    host: &cpal::Host,
    device_id: Option<String>,
) -> Result<CaptureHandle, AudioError> {
    let device = match device_id {
        Some(id) => find_input_device_by_id(host, &id)?,
        None => {
            let device = host.default_input_device().ok_or_else(|| {
                AudioError::Device("No default input device available".to_string())
            })?;
            let name = match device.description() {
                Ok(description) => description.name().to_string(),
                Err(err) => {
                    tracing::warn!(%err, "Failed to read default input device description");
                    "unknown".to_string()
                }
            };
            tracing::info!(%name, "Selected default input device");
            device
        }
    };

    let default_config = device
        .default_input_config()
        .map_err(|err| AudioError::Config(err.to_string()))?;
    let default_format = default_config.sample_format();
    let supported_config = if is_capture_sample_format(default_format) {
        default_config
    } else {
        let configs = device
            .supported_input_configs()
            .map_err(|err| AudioError::Config(err.to_string()))?;
        let config = select_capture_config(configs).ok_or_else(|| {
            AudioError::Config("No F32, I16, or U16 input configuration is available".to_string())
        })?;
        tracing::warn!(
            ?default_format,
            selected_format = ?config.sample_format(),
            "Default audio input format is unsupported; selected a compatible format"
        );
        config
    };
    let sample_format = supported_config.sample_format();
    let config: StreamConfig = supported_config.into();

    let wav_spec = hound::WavSpec {
        channels: config.channels,
        sample_rate: config.sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };

    let buffer = SharedCursor::new();
    let writer = WavWriter::new(BufWriter::new(buffer.clone()), wav_spec)
        .map_err(|err| AudioError::Wav(err.to_string()))?;
    let writer = Arc::new(Mutex::new(Some(writer)));

    let err_fn = |err| {
        tracing::error!(%err, "Audio stream error");
    };

    let stream = build_input_stream(&device, config, sample_format, writer.clone(), err_fn)?;
    stream
        .play()
        .map_err(|err| AudioError::Config(err.to_string()))?;

    Ok(CaptureHandle {
        stream: Some(stream),
        writer,
        buffer,
        stopped: AtomicBool::new(false),
    })
}

fn build_input_stream(
    device: &cpal::Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    writer: SharedWriter,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<Stream, AudioError> {
    let stream = match sample_format {
        SampleFormat::F32 => {
            let writer = writer.clone();
            device.build_input_stream(
                config,
                move |data: &[f32], _| write_input_data_f32(data, &writer),
                err_fn,
                None,
            )
        }
        SampleFormat::I16 => {
            let writer = writer.clone();
            device.build_input_stream(
                config,
                move |data: &[i16], _| write_input_data_i16(data, &writer),
                err_fn,
                None,
            )
        }
        SampleFormat::U16 => {
            let writer = writer.clone();
            device.build_input_stream(
                config,
                move |data: &[u16], _| write_input_data_u16(data, &writer),
                err_fn,
                None,
            )
        }
        _ => {
            return Err(AudioError::Config(format!(
                "Unsupported sample format: {:?}",
                sample_format
            )));
        }
    };

    stream.map_err(|err| AudioError::Config(err.to_string()))
}

fn write_input_data_f32(data: &[f32], writer: &SharedWriter) {
    if let Ok(mut guard) = writer.try_lock()
        && let Some(writer) = guard.as_mut()
    {
        for &sample in data {
            let sample = (sample * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            let _ = writer.write_sample(sample);
        }
    }
}

fn write_input_data_i16(data: &[i16], writer: &SharedWriter) {
    if let Ok(mut guard) = writer.try_lock()
        && let Some(writer) = guard.as_mut()
    {
        for &sample in data {
            let _ = writer.write_sample(sample);
        }
    }
}

fn write_input_data_u16(data: &[u16], writer: &SharedWriter) {
    if let Ok(mut guard) = writer.try_lock()
        && let Some(writer) = guard.as_mut()
    {
        for &sample in data {
            let sample = sample as i32 - 32_768;
            let _ = writer.write_sample(sample as i16);
        }
    }
}

fn find_input_device_by_id(host: &cpal::Host, device_id: &str) -> Result<cpal::Device, AudioError> {
    if let Ok(parsed_id) = device_id.parse::<cpal::DeviceId>()
        && let Some(device) = host.device_by_id(&parsed_id)
    {
        return Ok(device);
    }

    let devices = host
        .input_devices()
        .map_err(|err| AudioError::Device(err.to_string()))?;

    for device in devices {
        let description = match device.description() {
            Ok(description) => description,
            Err(err) => {
                tracing::warn!(%err, "Failed to read audio device description");
                continue;
            }
        };
        let name = description.name().to_string();
        let id = device
            .id()
            .map(|id| id.to_string())
            .unwrap_or_else(|_| name.clone());

        if id == device_id || name == device_id {
            return Ok(device);
        }
    }

    Err(AudioError::Device(format!(
        "No input device matches id {device_id}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_range(
        sample_format: SampleFormat,
        min_sample_rate: u32,
        max_sample_rate: u32,
    ) -> cpal::SupportedStreamConfigRange {
        cpal::SupportedStreamConfigRange::new(
            2,
            min_sample_rate,
            max_sample_rate,
            cpal::SupportedBufferSize::Unknown,
            sample_format,
        )
    }

    #[test]
    fn capture_format_support_is_intentional() {
        for format in [SampleFormat::F32, SampleFormat::I16, SampleFormat::U16] {
            assert!(is_capture_sample_format(format));
        }
        for format in [
            SampleFormat::F64,
            SampleFormat::I24,
            SampleFormat::I32,
            SampleFormat::U24,
            SampleFormat::DsdU8,
        ] {
            assert!(!is_capture_sample_format(format));
        }
    }

    #[test]
    fn fallback_prefers_a_supported_format() {
        let selected = select_capture_config(vec![
            config_range(SampleFormat::F64, 48_000, 48_000),
            config_range(SampleFormat::I32, 48_000, 48_000),
            config_range(SampleFormat::I16, 44_100, 44_100),
            config_range(SampleFormat::F32, 44_100, 44_100),
        ])
        .expect("a supported format should be selected");

        assert_eq!(selected.sample_format(), SampleFormat::F32);
        assert_eq!(selected.sample_rate(), 44_100);
    }

    #[test]
    fn fallback_uses_max_rate_without_a_standard_rate() {
        let selected = select_capture_config(vec![config_range(SampleFormat::U16, 22_050, 32_000)])
            .expect("a supported format should be selected");

        assert_eq!(selected.sample_format(), SampleFormat::U16);
        assert_eq!(selected.sample_rate(), 32_000);
    }

    #[test]
    fn fallback_rejects_unsupported_formats() {
        let selected = select_capture_config(vec![
            config_range(SampleFormat::F64, 48_000, 48_000),
            config_range(SampleFormat::I24, 48_000, 48_000),
            config_range(SampleFormat::I32, 48_000, 48_000),
        ]);

        assert!(selected.is_none());
    }
}
