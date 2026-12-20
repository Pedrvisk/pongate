use std::time::Duration;

/// Erros comuns a todos os crates do pongate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("falha ao conectar em {target}: {reason}")]
    Connect { target: String, reason: String },

    #[error("falha de autenticação em {target}")]
    Auth { target: String },

    #[error("tempo esgotado após {0:?}")]
    Timeout(Duration),

    #[error("o equipamento retornou erro: {0}")]
    Device(String),

    #[error("protocolo {0} não suportado por este transporte")]
    Unsupported(String),

    #[error("erro de E/S: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Other(String),
}

/// Atalho para `Result<T, pongate_core::Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;
