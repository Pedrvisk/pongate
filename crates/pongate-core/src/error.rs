use std::time::Duration;

/// Erros comuns a todos os crates do pongate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to connect to {target}: {reason}")]
    Connect { target: String, reason: String },

    #[error("authentication failed for {target}")]
    Auth { target: String },

    #[error("timed out after {0:?}")]
    Timeout(Duration),

    #[error("device returned an error: {0}")]
    Device(String),

    #[error("protocol {0} is not supported by this transport")]
    Unsupported(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Other(String),
}

/// Atalho para `Result<T, pongate_core::Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;
