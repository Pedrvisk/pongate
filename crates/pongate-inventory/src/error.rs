/// Erros do inventário e do cofre.
#[derive(Debug, thiserror::Error)]
pub enum InventoryError {
    #[error("{kind} `{name}` não existe")]
    NotFound { kind: &'static str, name: String },

    #[error("{kind} `{name}` já existe")]
    AlreadyExists { kind: &'static str, name: String },

    #[error("{kind} `{name}` está em uso por {by}")]
    InUse {
        kind: &'static str,
        name: String,
        by: String,
    },

    #[error("nome inválido {0:?}: use letras, números, `-`, `_`, `.` ou `:`")]
    InvalidName(String),

    #[error(
        "nome de tipo inválido {0:?}: use minúsculas, números, `_`, `-` ou `:`, começando com letra"
    )]
    InvalidKindName(String),

    #[error("o tipo `{name}` é {origin} e não pode ser alterado nem removido")]
    ReadOnlyKind { name: String, origin: String },

    #[error("o equipamento `{0}` não tem credencial (nem própria nem herdada de um grupo)")]
    NoCredential(String),

    #[error("a chave mestra não confere com a deste inventário")]
    WrongKey,

    #[error("chave mestra inválida: {0}")]
    InvalidKey(String),

    #[error("dado corrompido em {0}")]
    Corrupt(String),

    #[error(transparent)]
    Store(#[from] pongate_store::StoreError),

    #[error("erro de E/S: {0}")]
    Io(#[from] std::io::Error),

    #[error("YAML inválido: {0}")]
    Yaml(String),
}

/// Atalho para `Result<T, InventoryError>`.
pub type Result<T, E = InventoryError> = std::result::Result<T, E>;
