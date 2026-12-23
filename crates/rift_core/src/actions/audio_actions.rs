use tracing::{error, warn};

use crate::{audio, state::EditorState};

use super::{Action, perform_action};

fn insert_transcription_callback(
    result: Result<String, audio::AudioError>,
    state: &mut EditorState,
) {
    match result {
        Ok(text) => {
            perform_action(Action::InsertTextAtCursor(text), state);
        }
        Err(err) => {
            warn!(%err, "Transcription failed");
        }
    }
}

pub fn tts(state: &mut EditorState, text: String) {
    audio::start_tts(text, state);
}

pub fn tts_buffer(state: &mut EditorState) -> Option<String> {
    let (buffer, _instance) = state.get_buffer_by_id_mut(state.buffer_idx?);
    let content = buffer.get_content("\n".to_string());
    perform_action(Action::Tts(content), state);
    None
}

pub fn start_transcription(
    state: &mut EditorState,
    callback: audio::TranscriptionCallback,
) -> Option<String> {
    if state.transcription_callback.is_some() {
        stop_transcription(state);
        warn!("Transcription already in progress");
        return None;
    }

    state.transcription_callback = Some(callback);
    state.audio_recording = true;

    if let Err(err) = audio::start_capture(state) {
        state.transcription_callback = None;
        state.audio_recording = false;
        error!(%err, "Failed to start transcription");
    }
    None
}

pub fn stop_transcription(state: &mut EditorState) {
    if !state.audio_recording {
        return;
    }
    state.audio_recording = false;

    if let Err(err) = audio::stop_capture(state) {
        error!(%err, "Failed to stop transcription");
        if let Some(callback) = state.transcription_callback.take() {
            callback(Err(err), state);
        }
    }
}

pub fn insert_transcription(state: &mut EditorState) -> Option<String> {
    perform_action(
        Action::StartTranscription(insert_transcription_callback),
        state,
    );
    None
}
