#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("audio device error: {0}")]
    Device(String),
    #[error("audio configuration error: {0}")]
    Config(String),
    #[error("audio I/O error: {0}")]
    Io(String),
    #[error("wav error: {0}")]
    Wav(String),
}
