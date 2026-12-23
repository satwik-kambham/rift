use std::{
    path::{Path, PathBuf},
    process::Command,
};

use tokio::sync::{mpsc::Sender, oneshot};
use which::which;

use crate::{
    concurrent::web_api,
    concurrent::{AsyncError, AsyncPayload, AsyncResult},
    state::EditorState,
};

/// A request from the core to the frontend's audio system.
///
/// Frontends own all audio device access; the core sends these requests over
/// the audio request channel and awaits the outcome on `response_tx`.
pub struct AudioRequest {
    pub kind: AudioRequestKind,
    pub response_tx: oneshot::Sender<AudioResponse>,
}

#[derive(Debug)]
pub enum AudioRequestKind {
    /// Start recording from the given input device, or the default one.
    StartCapture { device_id: Option<String> },
    /// Stop recording and return the captured WAV bytes.
    StopCapture,
    /// Play encoded audio bytes on the output device.
    PlayAudio { bytes: Vec<u8> },
}

#[derive(Debug)]
pub enum AudioResponse {
    CaptureStarted,
    Captured(Vec<u8>),
    Played,
    Error(String),
}

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("audio I/O error: {0}")]
    Io(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("audio frontend error: {0}")]
    Frontend(String),
}

pub type TranscriptionCallback = fn(Result<String, AudioError>, &mut EditorState);

fn send_audio_request(
    state: &EditorState,
    kind: AudioRequestKind,
) -> Result<oneshot::Receiver<AudioResponse>, AudioError> {
    let (response_tx, response_rx) = oneshot::channel();
    let request = AudioRequest { kind, response_tx };
    state
        .audio_request_sender
        .try_send(request)
        .map_err(|err| {
            AudioError::Io(format!("Failed to send audio request to frontend: {err}"))
        })?;
    Ok(response_rx)
}

/// Sends a StartCapture request to the frontend and reports startup failures
/// back through the async channel.
pub fn start_capture(state: &EditorState) -> Result<(), AudioError> {
    let response_rx =
        send_audio_request(state, AudioRequestKind::StartCapture { device_id: None })?;

    let rt = state.rt_handle.clone();
    let sender = state.async_handle.sender.clone();
    rt.spawn(async move {
        let error = match response_rx.await {
            Ok(AudioResponse::CaptureStarted) => None,
            Ok(AudioResponse::Error(message)) => Some(AsyncError::Audio { message }),
            Ok(_) => Some(AsyncError::Audio {
                message: "Unexpected response to start capture request".to_string(),
            }),
            Err(_) => Some(AsyncError::Audio {
                message: "Audio frontend dropped the start capture response".to_string(),
            }),
        };
        if let Some(err) = error
            && let Err(send_err) = sender
                .send(AsyncResult {
                    result: Err(err),
                    callback: capture_start_failed_callback,
                })
                .await
        {
            tracing::warn!(%send_err, "Failed to forward capture start failure");
        }
    });
    Ok(())
}

fn capture_start_failed_callback(
    result: Result<AsyncPayload, AsyncError>,
    state: &mut EditorState,
) {
    if let Err(err) = result {
        let audio_err = map_async_error(err);
        tracing::error!(%audio_err, "Failed to start audio capture");
    }
    state.transcription_callback = None;
    state.audio_recording = false;
}

/// Sends a StopCapture request to the frontend and transcribes the returned
/// audio, delivering the result through the async channel.
pub fn stop_capture(state: &EditorState) -> Result<(), AudioError> {
    let response_rx = send_audio_request(state, AudioRequestKind::StopCapture)?;

    let rt = state.rt_handle.clone();
    let sender = state.async_handle.sender.clone();
    let rt_handle = rt.clone();
    rt.spawn(async move {
        let result = match response_rx.await {
            Ok(AudioResponse::Captured(bytes)) => transcribe_bytes(bytes).await,
            Ok(AudioResponse::Error(message)) => Err(AudioError::Frontend(message)),
            Ok(_) => Err(AudioError::Io(
                "Unexpected response to stop capture request".to_string(),
            )),
            Err(_) => Err(AudioError::Io(
                "Audio frontend dropped the stop capture response".to_string(),
            )),
        };
        send_transcription_result(result, rt_handle, sender);
    });
    Ok(())
}

async fn transcribe_bytes(data: Vec<u8>) -> Result<String, AudioError> {
    const STT_URL: &str = "http://127.0.0.1:8000/stt";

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

    let response: TranscriptionResponse = serde_json::from_str(&body)
        .map_err(|err| AudioError::Network(format!("Failed to parse response: {err}")))?;

    Ok(response.text)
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
    let callback = match state.transcription_callback {
        Some(callback) => callback,
        None => {
            tracing::warn!("Transcription callback missing; dropping result");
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
    state.transcription_callback = None;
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
    let (response_tx, response_rx) = oneshot::channel();
    let request = AudioRequest {
        kind: AudioRequestKind::PlayAudio { bytes },
        response_tx,
    };
    state
        .audio_request_sender
        .try_send(request)
        .map_err(|err| AudioError::Io(format!("Failed to send play audio request: {err}")))?;

    let rt = state.rt_handle.clone();
    rt.spawn(async move {
        match response_rx.await {
            Ok(AudioResponse::Played) => {}
            Ok(AudioResponse::Error(message)) => {
                tracing::error!(%message, "TTS playback failed");
            }
            Ok(_) => tracing::warn!("Unexpected response to play audio request"),
            Err(_) => tracing::warn!("Audio frontend dropped the play audio response"),
        }
    });
    Ok(())
}
