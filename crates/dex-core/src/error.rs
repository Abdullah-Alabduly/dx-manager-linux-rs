use thiserror::Error;

/// Unified error type across the `dex-*` workspace.
#[derive(Debug, Error)]
pub enum DexError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("protocol error: {0}")]
    Protocol(String),

    #[error("invalid state transition from {from} on event {event}")]
    InvalidTransition { from: String, event: String },

    #[error("transport error: {0}")]
    Transport(String),

    #[error("device not found: {0}")]
    DeviceNotFound(String),

    #[error("media decoder error: {0}")]
    Media(String),

    #[error("audio error: {0}")]
    Audio(String),

    #[error("renderer error: {0}")]
    Render(String),

    #[error("input error: {0}")]
    Input(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("operation timed out: {0}")]
    Timeout(String),
}

pub type Result<T> = std::result::Result<T, DexError>;
