//! API REST do pongate.
//!
//! Tudo fica em `/api/v1`. Menos `/health` e `/openapi.json`, toda rota
//! pede uma chave da API (`Authorization: Bearer pgk_...` ou
//! `X-API-Key: pgk_...`) com o escopo certo: `read` para consultar, `run`
//! para disparar execuções e `admin` para cadastrar e alterar. Segredos de
//! credenciais entram pela API, mas nunca saem.
//!
//! [`router`] monta as rotas sobre um [`AppState`]; o `pongated` serve o
//! router e roda o agendador junto.

mod error;
mod handlers;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{get, post};
use pongate_auth::{ApiKeys, Caller, Scope};
use pongate_runner::{BatchReport, DeviceLocks, DeviceResult, Observer, Services};
use serde::Serialize;
use tokio_util::task::TaskTracker;

pub use error::{ApiError, ApiResult};

/// Especificação OpenAPI 3.1 das rotas (servida em
/// `/api/v1/openapi.json`).
pub const OPENAPI: &str = include_str!("openapi.json");

/// Quantas rodadas disparadas pela API ficam na memória para consulta.
const KEEP_RUNS: usize = 200;

/// Estado compartilhado pelas rotas.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    services: Arc<Services>,
    keys: ApiKeys,
    scripts_dir: PathBuf,
    locks: DeviceLocks,
    runs: Arc<Mutex<Runs>>,
    /// Rodadas disparadas pela API, para o desligamento esperar por elas.
    tasks: TaskTracker,
}

impl AppState {
    /// `scripts_dir` é a pasta dos scripts que a API lista, grava e usa nos
    /// agendamentos. `locks` deve ser o mesmo do agendador, para a API e o
    /// cron nunca mexerem no mesmo equipamento ao mesmo tempo.
    pub fn new(
        services: Arc<Services>,
        keys: ApiKeys,
        scripts_dir: PathBuf,
        locks: DeviceLocks,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                services,
                keys,
                scripts_dir,
                locks,
                runs: Arc::default(),
                tasks: TaskTracker::new(),
            }),
        }
    }

    /// Espera as rodadas disparadas pela API terminarem (para o
    /// desligamento do `pongated`).
    pub async fn wait_runs(&self) {
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
    }

    pub(crate) fn tasks(&self) -> &TaskTracker {
        &self.inner.tasks
    }

    pub(crate) fn services(&self) -> &Services {
        &self.inner.services
    }

    pub(crate) fn services_arc(&self) -> Arc<Services> {
        self.inner.services.clone()
    }

    pub(crate) fn scripts_dir(&self) -> &PathBuf {
        &self.inner.scripts_dir
    }

    pub(crate) fn locks(&self) -> DeviceLocks {
        self.inner.locks.clone()
    }

    pub(crate) fn runs(&self) -> Arc<Mutex<Runs>> {
        self.inner.runs.clone()
    }
}

// ---- rodadas disparadas pela API -------------------------------------------

/// Situação de uma rodada disparada pela API.
#[derive(Debug, Clone, Serialize)]
pub struct RunState {
    pub batch: String,
    pub name: String,
    /// `running` ou `finished`.
    pub status: &'static str,
    /// Quem disparou (nome da chave).
    pub by: String,
    pub devices: Vec<String>,
    /// Equipamentos que já terminaram.
    pub results: Vec<DeviceResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<BatchReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Runs {
    /// Por id da rodada; a ordem dos ids (que começam pelo tempo) é a de
    /// início.
    by_batch: BTreeMap<String, RunState>,
}

impl Runs {
    pub(crate) fn insert(&mut self, state: RunState) {
        self.by_batch.insert(state.batch.clone(), state);
        while self.by_batch.len() > KEEP_RUNS {
            // A terminada mais antiga; se todas estão rodando, a mais
            // antiga de todas (o limite vale sempre).
            let oldest = self
                .by_batch
                .iter()
                .find(|(_, s)| s.status == "finished")
                .or_else(|| self.by_batch.iter().next())
                .map(|(k, _)| k.clone());
            let Some(oldest) = oldest else {
                break;
            };
            self.by_batch.remove(&oldest);
        }
    }

    pub(crate) fn get(&self, batch: &str) -> Option<RunState> {
        self.by_batch.get(batch).cloned()
    }

    /// Mais recentes primeiro.
    pub(crate) fn list(&self) -> Vec<RunState> {
        self.by_batch.values().rev().cloned().collect()
    }

    fn update(&mut self, batch: &str, f: impl FnOnce(&mut RunState)) {
        if let Some(state) = self.by_batch.get_mut(batch) {
            f(state);
        }
    }
}

/// Guarda o andamento da rodada para `GET /runs/{batch}`.
pub(crate) struct RunObserver {
    pub(crate) runs: Arc<Mutex<Runs>>,
    pub(crate) batch: String,
}

impl RunObserver {
    fn with(&self, f: impl FnOnce(&mut RunState)) {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        runs.update(&self.batch, f);
    }
}

impl Observer for RunObserver {
    fn device_finished(&self, result: &DeviceResult) {
        self.with(|s| s.results.push(result.clone()));
    }

    fn batch_finished(&self, report: &BatchReport) {
        self.with(|s| {
            s.status = "finished";
            s.report = Some(report.clone());
        });
    }

    fn warn(&self, message: &str) {
        tracing::warn!(batch = %self.batch, "{message}");
    }
}

// ---- autenticação ----------------------------------------------------------

/// Confere a chave e guarda quem chamou nas extensões do pedido.
async fn authenticate(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let headers = request.headers();
    let presented = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .map(str::to_owned);
    let Some(presented) = presented else {
        return Err(ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "falta a chave da API (Authorization: Bearer pgk_... ou X-API-Key)",
        ));
    };
    let Some(caller) = state.inner.keys.verify(&presented).await? else {
        return Err(ApiError::new(
            axum::http::StatusCode::UNAUTHORIZED,
            "chave da API inválida, revogada ou vencida",
        ));
    };
    request.extensions_mut().insert(caller);
    Ok(next.run(request).await)
}

/// Quem chamou, já autenticado.
pub struct Auth(pub Caller);

impl Auth {
    /// Recusa com 403 se o escopo da chave não cobre `needed`.
    pub fn require(&self, needed: Scope) -> ApiResult<&Caller> {
        if self.0.scope.allows(needed) {
            Ok(&self.0)
        } else {
            Err(ApiError::new(
                axum::http::StatusCode::FORBIDDEN,
                format!(
                    "a chave `{}` tem escopo {}; esta operação pede {}",
                    self.0.name, self.0.scope, needed
                ),
            ))
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Auth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Caller>()
            .cloned()
            .map(Auth)
            .ok_or_else(|| ApiError::new(axum::http::StatusCode::UNAUTHORIZED, "sem chave"))
    }
}

// ---- corpo e query com erro em JSON ---------------------------------------

/// Corpo JSON; erro de leitura vira `{"error": ...}` como o resto da API.
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> axum::extract::FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match axum::Json::<T>::from_request(request, state).await {
            Ok(axum::Json(value)) => Ok(Body(value)),
            Err(rejection) => Err(ApiError::new(rejection.status(), rejection.body_text())),
        }
    }
}

/// Parâmetros da query; erro vira `{"error": ...}`.
pub struct Params<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> FromRequestParts<S> for Params<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match axum::extract::Query::<T>::from_request_parts(parts, state).await {
            Ok(axum::extract::Query(value)) => Ok(Params(value)),
            Err(rejection) => Err(ApiError::new(rejection.status(), rejection.body_text())),
        }
    }
}

// ---- rotas -----------------------------------------------------------------

/// Todas as rotas em `/api/v1`.
pub fn router(state: AppState) -> Router {
    use handlers as h;
    let protected = Router::new()
        .route("/me", get(h::me))
        .route("/devices", get(h::list_devices).post(h::create_device))
        .route(
            "/devices/{name}",
            get(h::get_device)
                .put(h::put_device)
                .delete(h::delete_device),
        )
        .route("/groups", get(h::list_groups).post(h::create_group))
        .route(
            "/groups/{name}",
            get(h::get_group).put(h::put_group).delete(h::delete_group),
        )
        .route("/kinds", get(h::list_kinds).post(h::create_kind))
        .route(
            "/kinds/{name}",
            get(h::get_kind).put(h::put_kind).delete(h::delete_kind),
        )
        .route(
            "/credentials",
            get(h::list_credentials).post(h::create_credential),
        )
        .route(
            "/credentials/{name}",
            get(h::get_credential)
                .put(h::put_credential)
                .delete(h::delete_credential),
        )
        .route("/scripts", get(h::list_scripts))
        .route("/scripts/validate", post(h::validate_script))
        .route(
            "/scripts/{name}",
            get(h::get_script)
                .put(h::put_script)
                .delete(h::delete_script),
        )
        .route("/runs", get(h::list_runs).post(h::create_run))
        .route("/runs/{batch}", get(h::get_run))
        .route(
            "/schedules",
            get(h::list_schedules).post(h::create_schedule),
        )
        .route(
            "/schedules/{name}",
            get(h::get_schedule)
                .put(h::put_schedule)
                .delete(h::delete_schedule),
        )
        .route("/schedules/{name}/run", post(h::run_schedule_now))
        .route("/adapters", get(h::list_adapters))
        .route("/history", get(h::list_history))
        .route("/history/{id}", get(h::get_history))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            authenticate,
        ));
    let api = Router::new()
        .route("/health", get(h::health))
        .route("/openapi.json", get(h::openapi))
        .merge(protected)
        .fallback(h::not_found);
    Router::new()
        .nest("/api/v1", api)
        .fallback(h::not_found)
        .with_state(state)
}
