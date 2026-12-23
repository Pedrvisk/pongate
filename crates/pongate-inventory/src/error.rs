/// Erros do inventário e do cofre.
#[derive(Debug, thiserror::Error)]
pub enum InventoryError {
    #[error("{kind} `{name}` does not exist")]
    NotFound { kind: &'static str, name: String },

    #[error("{kind} `{name}` already exists")]
    AlreadyExists { kind: &'static str, name: String },

    #[error("{kind} `{name}` is in use by {by}")]
    InUse {
        kind: &'static str,
        name: String,
        by: String,
    },

    #[error("invalid name {0:?}: use letters, numbers, `-`, `_`, `.`, or `:`")]
    InvalidName(String),

    #[error(
        "invalid kind name {0:?}: use lowercase letters, numbers, `_`, `-`, or `:`, starting with a letter"
    )]
    InvalidKindName(String),

    #[error("{origin} kind `{name}` cannot be changed or removed")]
    ReadOnlyKind { name: String, origin: String },

    #[error("device `{0}` has no credential (neither its own nor inherited from a group)")]
    NoCredential(String),

    #[error("master key does not match this inventory")]
    WrongKey,

    #[error("invalid master key: {0}")]
    InvalidKey(String),

    #[error("corrupt data in {0}")]
    Corrupt(String),

    #[error(transparent)]
    Store(#[from] pongate_store::StoreError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid YAML: {0}")]
    Yaml(String),
}

/// Atalho para `Result<T, InventoryError>`.
pub type Result<T, E = InventoryError> = std::result::Result<T, E>;
