//! Audio capture and playback for Rift frontends.
//!
//! Wraps the platform audio libraries (cpal for capture, rodio for playback)
//! behind a single [`RiftAudio`] handle so frontends can record and play audio
//! without depending on those libraries directly. This crate intentionally has
//! no dependency on `rift_core`; the core drives frontends through messages
//! and never touches audio devices itself.

mod capture;
mod error;
mod playback;

pub use capture::{CaptureHandle, InputDeviceInfo};
pub use error::AudioError;

/// Audio system owned by a frontend.
///
/// Owns the capture host and, once [`RiftAudio::open_output_stream`] has been
/// called, the default output stream used for playback.
pub struct RiftAudio {
    host: cpal::Host,
    output_stream: Option<rodio::MixerDeviceSink>,
}

impl RiftAudio {
    /// Creates an audio system without opening any audio device.
    pub fn new() -> Self {
        Self {
            host: cpal::default_host(),
            output_stream: None,
        }
    }

    /// Opens the default output device for playback.
    pub fn open_output_stream(&mut self) -> Result<(), AudioError> {
        self.output_stream = Some(playback::open_output_stream()?);
        Ok(())
    }

    /// Lists the available audio input devices.
    pub fn list_input_devices(&self) -> Result<Vec<InputDeviceInfo>, AudioError> {
        capture::list_input_devices(&self.host)
    }

    /// Starts capturing audio from the input device matching `device_id`, or
    /// from the default input device when `None`.
    ///
    /// The returned handle records into memory; call [`CaptureHandle::stop`]
    /// to finish the recording and get the WAV bytes.
    pub fn start_capture(&self, device_id: Option<String>) -> Result<CaptureHandle, AudioError> {
        capture::start_capture(&self.host, device_id)
    }

    /// Plays encoded audio bytes on the output stream.
    pub fn play_audio(&self, bytes: Vec<u8>) -> Result<(), AudioError> {
        let stream = self.output_stream.as_ref().ok_or_else(|| {
            AudioError::Device("audio output stream is not available".to_string())
        })?;
        playback::play_audio(stream, bytes)
    }
}

impl Default for RiftAudio {
    fn default() -> Self {
        Self::new()
    }
}
