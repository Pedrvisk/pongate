//! Erros da API: cada erro vira um status HTTP e `{"error": "..."}`.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use pongate_inventory::InventoryError;
use pongate_schedule::ScheduleError;
use serde_json::json;

/// Erro de uma chamada.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    /// Erro interno: o detalhe vai para o log, a resposta fica genérica
    /// (pode ter URL de banco ou caminho de arquivo).
    pub fn internal(detail: impl std::fmt::Display) -> Self {
        tracing::error!(%detail, "erro interno na API");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "erro interno; veja o log do pongated",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

impl From<InventoryError> for ApiError {
    fn from(err: InventoryError) -> Self {
        use InventoryError as E;
        match &err {
            E::NotFound { .. } => Self::not_found(err.to_string()),
            E::AlreadyExists { .. } | E::InUse { .. } => {
                Self::new(StatusCode::CONFLICT, err.to_string())
            }
            E::ReadOnlyKind { .. } => Self::new(StatusCode::FORBIDDEN, err.to_string()),
            E::InvalidName(_) | E::InvalidKindName(_) | E::NoCredential(_) | E::Yaml(_) => {
                Self::bad_request(err.to_string())
            }
            // Corrupt também é usado para validação de cadastro (host vazio,
            // grupo repetido...): a mensagem não tem segredo.
            E::Corrupt(_) => Self::bad_request(err.to_string()),
            E::WrongKey | E::InvalidKey(_) | E::Store(_) | E::Io(_) => Self::internal(err),
        }
    }
}

impl From<ScheduleError> for ApiError {
    fn from(err: ScheduleError) -> Self {
        match &err {
            ScheduleError::NotFound(_) => Self::not_found(err.to_string()),
            ScheduleError::AlreadyExists(_) => Self::new(StatusCode::CONFLICT, err.to_string()),
            ScheduleError::Invalid { .. } => Self::bad_request(err.to_string()),
            ScheduleError::Corrupt(_) | ScheduleError::Store(_) => Self::internal(err),
        }
    }
}

impl From<pongate_history::HistoryError> for ApiError {
    fn from(err: pongate_history::HistoryError) -> Self {
        use pongate_history::HistoryError as E;
        match &err {
            E::NotFound(_) => Self::not_found(err.to_string()),
            E::Ambiguous { .. } => Self::bad_request(err.to_string()),
            E::Store(_) | E::Corrupt { .. } => Self::internal(err),
        }
    }
}

impl From<pongate_runner::RunnerError> for ApiError {
    fn from(err: pongate_runner::RunnerError) -> Self {
        use pongate_runner::RunnerError as E;
        match err {
            E::Script(message) => Self::bad_request(message),
            E::Inventory(e) => e.into(),
            E::Schedule(e) => e.into(),
            other => Self::internal(other),
        }
    }
}

impl From<pongate_auth::AuthError> for ApiError {
    fn from(err: pongate_auth::AuthError) -> Self {
        Self::internal(err)
    }
}
