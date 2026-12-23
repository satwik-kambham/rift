use std::{
    fs::File,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use tokio::sync::mpsc::Sender;
use which::which;

use crate::{
    concurrent::web_api,
    concurrent::{AsyncError, AsyncPayload, AsyncResult},
    state::EditorState,
};

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error(transparent)]
    Audio(#[from] rift_audio::AudioError),
    #[error("audio I/O error: {0}")]
    Io(String),
    #[error("network error: {0}")]
    Network(String),
}

pub type TranscriptionCallback = fn(Result<String, AudioError>, &mut EditorState);

pub struct TranscriptionHandle {
    capture: Option<rift_audio::CaptureHandle>,
    path: PathBuf,
    callback: TranscriptionCallback,
    sender: Sender<AsyncResult>,
    rt_handle: tokio::runtime::Handle,
    stopped: AtomicBool,
}

impl TranscriptionHandle {
    pub fn stop(&mut self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }

        let Some(mut capture) = self.capture.take() else {
            cleanup_temp_file(&self.path);
            send_transcription_result(
                Err(AudioError::Io("Audio capture missing".to_string())),
                self.rt_handle.clone(),
                self.sender.clone(),
            );
            return;
        };

        match capture.stop() {
            Ok(bytes) => {
                if let Err(err) = std::fs::write(&self.path, bytes) {
                    cleanup_temp_file(&self.path);
                    send_transcription_result(
                        Err(AudioError::Io(err.to_string())),
                        self.rt_handle.clone(),
                        self.sender.clone(),
                    );
                    return;
                }

                transcribe_wav_file_with_handle(
                    self.path.clone(),
                    self.rt_handle.clone(),
                    self.sender.clone(),
                );
            }
            Err(err) => {
                cleanup_temp_file(&self.path);
                send_transcription_result(
                    Err(AudioError::Audio(err)),
                    self.rt_handle.clone(),
                    self.sender.clone(),
                );
            }
        }
    }
}

impl Drop for TranscriptionHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn start_transcription(
    audio_system: &rift_audio::RiftAudio,
    device_id: Option<String>,
    callback: TranscriptionCallback,
    rt: &tokio::runtime::Handle,
    sender: Sender<AsyncResult>,
) -> Result<TranscriptionHandle, AudioError> {
    let path = build_temp_path("wav");
    File::create(&path).map_err(|err| AudioError::Io(err.to_string()))?;

    let capture = audio_system.start_capture(device_id)?;

    Ok(TranscriptionHandle {
        capture: Some(capture),
        path,
        callback,
        sender,
        rt_handle: rt.clone(),
        stopped: AtomicBool::new(false),
    })
}

pub fn build_temp_path(extension: &str) -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let filename = format!("rift_{}_{}.{}", std::process::id(), timestamp, extension);
    std::env::temp_dir().join(filename)
}

pub fn convert_webm_to_wav(webm_path: &Path) -> Result<PathBuf, AudioError> {
    if which("ffmpeg").is_err() {
        return Err(AudioError::Io("ffmpeg not found".to_string()));
    }

    let wav_path = webm_path.with_extension("wav");

    let output = Command::new("ffmpeg")
        .args(["-y", "-i"])
        .arg(webm_path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
        .arg(&wav_path)
        .output()
        .map_err(|err| AudioError::Io(err.to_string()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AudioError::Io(format!("ffmpeg failed: {stderr}")));
    }

    std::fs::remove_file(webm_path).map_err(|err| AudioError::Io(err.to_string()))?;

    Ok(wav_path)
}

fn cleanup_temp_file(path: &PathBuf) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%err, path = %path.display(), "Failed to remove transcription temp file");
    }
}

fn transcribe_wav_file_with_handle(
    path: PathBuf,
    rt_handle: tokio::runtime::Handle,
    sender: Sender<AsyncResult>,
) {
    const STT_URL: &str = "http://127.0.0.1:8000/stt";
    let sender_for_result = sender.clone();
    let handle_for_result = rt_handle.clone();
    rt_handle.spawn(async move {
        let result = async {
            let data =
                tokio::fs::read(&path).await.map_err(|err| AudioError::Io(err.to_string()))?;

            let part = reqwest::multipart::Part::bytes(data)
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .map_err(|err| AudioError::Io(err.to_string()))?;
            let form = reqwest::multipart::Form::new().part("file", part);

            let client = reqwest::Client::new();
            let response = client
                .post(STT_URL)
                .multipart(form)
                .send()
                .await
                .map_err(|err| AudioError::Network(err.to_string()))?;

            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|err| AudioError::Network(err.to_string()))?;

            if !status.is_success() {
                return Err(AudioError::Network(format!(
                    "POST {STT_URL} failed with status {}: {body}",
                    status.as_u16()
                )));
            }

            #[derive(serde::Deserialize)]
            struct TranscriptionResponse {
                text: String,
            }

            let response: TranscriptionResponse =
                serde_json::from_str(&body).map_err(|err| {
                    AudioError::Network(format!("Failed to parse response: {err}"))
                })?;

            Ok(response.text)
        }
        .await;

        if let Err(err) = tokio::fs::remove_file(&path).await {
            tracing::warn!(%err, path = %path.display(), "Failed to remove transcription temp file");
        }

        send_transcription_result(result, handle_for_result, sender_for_result);
    });
}

pub fn transcribe_wav_file(path: PathBuf) -> Result<String, AudioError> {
    const STT_URL: &str = "http://127.0.0.1:8000/stt";

    let data = std::fs::read(&path).map_err(|err| AudioError::Io(err.to_string()))?;

    let client = reqwest::blocking::Client::builder()
        .timeout(None)
        .build()
        .map_err(|err| AudioError::Io(err.to_string()))?;
    let part = reqwest::blocking::multipart::Part::bytes(data)
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|err| AudioError::Io(err.to_string()))?;
    let form = reqwest::blocking::multipart::Form::new().part("file", part);

    let response = client
        .post(STT_URL)
        .multipart(form)
        .send()
        .map_err(|err| AudioError::Network(err.to_string()))?;

    let status = response.status();
    let body = response
        .text()
        .map_err(|err| AudioError::Network(err.to_string()))?;

    if !status.is_success() {
        return Err(AudioError::Network(format!(
            "POST {STT_URL} failed with status {}: {body}",
            status.as_u16()
        )));
    }

    #[derive(serde::Deserialize)]
    struct TranscriptionResponse {
        text: String,
    }

    let response: TranscriptionResponse = serde_json::from_str(&body)
        .map_err(|err| AudioError::Network(format!("Failed to parse response: {err}")))?;

    Ok(response.text)
}

fn send_transcription_result(
    result: Result<String, AudioError>,
    rt_handle: tokio::runtime::Handle,
    sender: Sender<AsyncResult>,
) {
    let async_result = match result {
        Ok(text) => Ok(AsyncPayload::Text(text)),
        Err(AudioError::Network(message)) => Err(AsyncError::Network {
            url: "http://127.0.0.1:8000/stt".to_string(),
            method: "POST",
            status: None,
            message,
        }),
        Err(err) => Err(AsyncError::Audio {
            message: err.to_string(),
        }),
    };

    rt_handle.spawn(async move {
        if let Err(err) = sender
            .send(AsyncResult {
                result: async_result,
                callback: transcription_async_callback,
            })
            .await
        {
            tracing::warn!(%err, "Failed to forward transcription result");
        }
    });
}

fn transcription_async_callback(result: Result<AsyncPayload, AsyncError>, state: &mut EditorState) {
    let callback = match state.transcription_handle.as_ref() {
        Some(handle) => handle.callback,
        None => {
            tracing::warn!("Transcription handle missing; dropping result");
            return;
        }
    };
    let audio_result = match result {
        Ok(AsyncPayload::Text(text)) => Ok(text),
        Ok(AsyncPayload::Bytes(_)) => Err(AudioError::Io(
            "Unexpected binary response for transcription".to_string(),
        )),
        Err(err) => Err(map_async_error(err)),
    };
    callback(audio_result, state);
    state.transcription_handle = None;
    state.audio_recording = false;
}

fn map_async_error(err: AsyncError) -> AudioError {
    match err {
        AsyncError::Network {
            url,
            method,
            status,
            message,
        } => {
            let status = status
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            AudioError::Network(format!(
                "{method} {url} failed with status {status}: {message}"
            ))
        }
        AsyncError::Process {
            program,
            args,
            status,
            stderr,
            message,
        } => {
            let status = status
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let args = args.join(" ");
            AudioError::Io(format!(
                "{program} {args} failed with status {status}: {message} {stderr}"
            ))
        }
        AsyncError::Audio { message } => AudioError::Io(message),
    }
}

pub fn start_tts(text: String, state: &mut EditorState) {
    if text.trim().is_empty() {
        tracing::warn!("TTS requested with empty text");
        return;
    }

    let body = serde_json::json!({ "text": text });
    web_api::post_request_json_body_bytes(
        "http://127.0.0.1:8000/tts".to_string(),
        body,
        tts_async_callback,
        &state.rt_handle,
        state.async_handle.sender.clone(),
    );
}

fn tts_async_callback(result: Result<AsyncPayload, AsyncError>, state: &mut EditorState) {
    let bytes = match result {
        Ok(AsyncPayload::Bytes(bytes)) => bytes,
        Ok(AsyncPayload::Text(_)) => {
            tracing::warn!("Unexpected text response for TTS audio");
            return;
        }
        Err(err) => {
            let audio_err = map_async_error(err);
            tracing::error!(%audio_err, "TTS request failed");
            return;
        }
    };

    if let Err(err) = play_tts_audio(bytes, state) {
        tracing::error!(%err, "TTS playback failed");
    }
}

fn play_tts_audio(bytes: Vec<u8>, state: &EditorState) -> Result<(), AudioError> {
    let audio_system = state
        .audio_system
        .as_ref()
        .ok_or_else(|| AudioError::Io("Audio system is not available".to_string()))?;

    audio_system.play_audio(bytes).map_err(AudioError::Audio)
}
