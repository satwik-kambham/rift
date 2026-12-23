use std::io::{BufReader, Cursor};

use crate::AudioError;

pub(crate) fn open_output_stream() -> Result<rodio::OutputStream, AudioError> {
    let mut stream = rodio::OutputStreamBuilder::open_default_stream()
        .map_err(|err| AudioError::Device(err.to_string()))?;
    stream.log_on_drop(false);
    Ok(stream)
}

pub(crate) fn play_audio(stream: &rodio::OutputStream, bytes: Vec<u8>) -> Result<(), AudioError> {
    let reader = BufReader::new(Cursor::new(bytes));
    let sink =
        rodio::play(stream.mixer(), reader).map_err(|err| AudioError::Io(err.to_string()))?;
    sink.detach();
    Ok(())
}
