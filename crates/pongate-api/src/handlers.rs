//! Rotas da API.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use pongate_auth::Scope;
use pongate_core::{Credential, CredentialKind};
use pongate_history::{Origin, Run, ScriptInfo, Trigger, time};
use pongate_inventory::{DeviceEntry, DeviceKind, Group, Selector};
use pongate_runner::{Job, RunnerError, host_key_policy, new_batch_id, parse_script, run_job};
use pongate_schedule::Schedule;
use pongate_store::RunFilter;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ApiError, ApiResult, AppState, Auth, Body, Params, RunObserver, RunState};

type JsonResult = ApiResult<Json<Value>>;

fn to_json(value: &impl Serialize) -> ApiResult<Value> {
    serde_json::to_value(value).map_err(ApiError::internal)
}

/// `201 Created` quando criou, `200 OK` quando alterou.
fn saved(created: bool, body: Value) -> Response {
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    (status, Json(body)).into_response()
}

/// Corpo de um PUT: o nome vem da URL; se vier no corpo, tem que ser igual.
fn named<T: serde::de::DeserializeOwned>(url: &str, mut body: Value) -> ApiResult<T> {
    let Some(object) = body.as_object_mut() else {
        return Err(ApiError::bad_request("o corpo tem que ser um objeto JSON"));
    };
    match object.get("name") {
        None | Some(Value::Null) => {
            object.insert("name".to_owned(), Value::String(url.to_owned()));
        }
        Some(Value::String(name)) if name == url => {}
        Some(other) => {
            return Err(ApiError::bad_request(format!(
                "o nome no corpo ({other}) é diferente do da URL (`{url}`)"
            )));
        }
    }
    serde_json::from_value(body).map_err(|e| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("corpo inválido: {e}"),
        )
    })
}

pub async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

pub async fn openapi() -> Response {
    ([(header::CONTENT_TYPE, "application/json")], crate::OPENAPI).into_response()
}

pub async fn not_found() -> ApiError {
    ApiError::not_found("rota não existe (veja /api/v1/openapi.json)")
}

pub async fn me(auth: Auth) -> JsonResult {
    let caller = auth.require(Scope::Read)?;
    Ok(Json(
        json!({ "name": caller.name, "scope": caller.scope.as_str() }),
    ))
}

// ---- equipamentos ----------------------------------------------------------

#[derive(Deserialize)]
pub struct DeviceQuery {
    kind: Option<String>,
    group: Option<String>,
    tag: Option<String>,
    platform: Option<String>,
}

pub async fn list_devices(
    State(state): State<AppState>,
    auth: Auth,
    Params(q): Params<DeviceQuery>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let inventory = &state.services().inventory;
    let selector = Selector {
        kinds: q.kind.into_iter().collect(),
        platforms: q.platform.into_iter().collect(),
        groups: q.group.into_iter().collect(),
        tags: q.tag.into_iter().collect(),
        devices: Vec::new(),
    };
    let effective: BTreeMap<String, Option<String>> = inventory
        .effective_devices()
        .await?
        .into_iter()
        .filter(|(d, _)| selector.matches(d))
        .map(|(d, _)| (d.name, d.kind))
        .collect();
    let mut out = Vec::new();
    for entry in inventory.devices().await? {
        if let Some(kind) = effective.get(&entry.device.name) {
            let mut value = to_json(&entry)?;
            value["effective_kind"] = json!(kind);
            out.push(value);
        }
    }
    Ok(Json(Value::Array(out)))
}

pub async fn get_device(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let inventory = &state.services().inventory;
    let entry = inventory.device(&name).await?;
    let (device, credential) = inventory.effective(&name).await?;
    let (credential, source) = credential.unzip();
    let protocols: BTreeMap<String, Value> = inventory
        .effective_protocol_credentials(&name)
        .await?
        .into_iter()
        .map(|(p, (c, s))| (p, json!({ "credential": c, "source": s })))
        .collect();
    Ok(Json(json!({
        "entry": entry,
        "device": device,
        "credential": credential,
        "credential_source": source,
        "protocol_credentials": protocols,
    })))
}

pub async fn create_device(
    State(state): State<AppState>,
    auth: Auth,
    Body(entry): Body<DeviceEntry>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    state.services().inventory.add_device(&entry).await?;
    Ok(saved(true, to_json(&entry)?))
}

pub async fn put_device(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
    Body(body): Body<Value>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    let entry: DeviceEntry = named(&name, body)?;
    let created = state.services().inventory.save_device(&entry).await?;
    Ok(saved(created, to_json(&entry)?))
}

pub async fn delete_device(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    auth.require(Scope::Admin)?;
    state.services().inventory.remove_device(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- grupos ----------------------------------------------------------------

pub async fn list_groups(State(state): State<AppState>, auth: Auth) -> JsonResult {
    auth.require(Scope::Read)?;
    let inventory = &state.services().inventory;
    let devices = inventory.devices().await?;
    let mut out = Vec::new();
    for group in inventory.groups().await? {
        let members = devices
            .iter()
            .filter(|e| e.device.groups.contains(&group.name))
            .count();
        let mut value = to_json(&group)?;
        value["devices"] = json!(members);
        out.push(value);
    }
    Ok(Json(Value::Array(out)))
}

pub async fn get_group(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let inventory = &state.services().inventory;
    let group = inventory.group(&name).await?;
    let members: Vec<String> = inventory
        .devices()
        .await?
        .into_iter()
        .filter(|e| e.device.groups.contains(&name))
        .map(|e| e.device.name)
        .collect();
    let mut value = to_json(&group)?;
    value["members"] = json!(members);
    Ok(Json(value))
}

pub async fn create_group(
    State(state): State<AppState>,
    auth: Auth,
    Body(group): Body<Group>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    state.services().inventory.add_group(&group).await?;
    Ok(saved(true, to_json(&group)?))
}

pub async fn put_group(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
    Body(body): Body<Value>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    let group: Group = named(&name, body)?;
    let created = state.services().inventory.save_group(&group).await?;
    Ok(saved(created, to_json(&group)?))
}

pub async fn delete_group(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    auth.require(Scope::Admin)?;
    state.services().inventory.remove_group(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- tipos de dispositivo --------------------------------------------------

fn kind_json(kind: &DeviceKind) -> ApiResult<Value> {
    let mut value = to_json(kind)?;
    // A origem sempre aparece na API (no YAML ela some para os personalizados).
    value["source"] = to_json(&kind.source)?;
    Ok(value)
}

/// Adapters carregados quando o `pongated` subiu.
pub async fn list_adapters(State(state): State<AppState>, auth: Auth) -> JsonResult {
    auth.require(Scope::Read)?;
    Ok(Json(to_json(&state.services().adapters.summary())?))
}

pub async fn list_kinds(State(state): State<AppState>, auth: Auth) -> JsonResult {
    auth.require(Scope::Read)?;
    let inventory = &state.services().inventory;
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for (device, _) in inventory.effective_devices().await? {
        if let Some(kind) = device.kind {
            *count.entry(kind).or_default() += 1;
        }
    }
    let mut out = Vec::new();
    for kind in inventory.kinds().await? {
        let mut value = kind_json(&kind)?;
        value["devices"] = json!(count.get(&kind.name).copied().unwrap_or(0));
        out.push(value);
    }
    Ok(Json(Value::Array(out)))
}

pub async fn get_kind(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let inventory = &state.services().inventory;
    let kind = inventory.kind(&name).await?;
    let mut value = kind_json(&kind)?;
    value["used_by"] = json!(inventory.kind_users(&name).await?);
    Ok(Json(value))
}

pub async fn create_kind(
    State(state): State<AppState>,
    auth: Auth,
    Body(kind): Body<DeviceKind>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    state.services().inventory.add_kind(&kind).await?;
    Ok(saved(true, kind_json(&kind)?))
}

pub async fn put_kind(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
    Body(body): Body<Value>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    let kind: DeviceKind = named(&name, body)?;
    let created = state.services().inventory.save_kind(&kind).await?;
    Ok(saved(created, kind_json(&kind)?))
}

pub async fn delete_kind(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    auth.require(Scope::Admin)?;
    state.services().inventory.remove_kind(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- credenciais -----------------------------------------------------------

/// Corpo de criação/troca: nome e o tipo com os campos dele, igual ao
/// cofre (`{"name": "noc", "type": "password", "username": "admin",
/// "password": "..."}`). Os segredos entram e nunca saem.
#[derive(Deserialize)]
pub struct CredentialBody {
    #[serde(default)]
    name: String,
    #[serde(flatten)]
    kind: CredentialKind,
}

async fn credential_info(state: &AppState, name: &str) -> ApiResult<Value> {
    let info = state
        .services()
        .inventory
        .credentials()
        .await?
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| ApiError::not_found(format!("credencial `{name}` não existe")))?;
    to_json(&info)
}

pub async fn list_credentials(State(state): State<AppState>, auth: Auth) -> JsonResult {
    auth.require(Scope::Read)?;
    Ok(Json(to_json(
        &state.services().inventory.credentials().await?,
    )?))
}

pub async fn get_credential(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    Ok(Json(credential_info(&state, &name).await?))
}

pub async fn create_credential(
    State(state): State<AppState>,
    auth: Auth,
    Body(body): Body<CredentialBody>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    let credential = Credential {
        name: body.name,
        kind: body.kind,
    };
    let services = state.services();
    services
        .inventory
        .add_credential(&services.vault, &credential)
        .await?;
    Ok(saved(
        true,
        credential_info(&state, &credential.name).await?,
    ))
}

pub async fn put_credential(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
    Body(body): Body<Value>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    let body: CredentialBody = named(&name, body)?;
    let credential = Credential {
        name: body.name,
        kind: body.kind,
    };
    let services = state.services();
    let created = services
        .inventory
        .save_credential(&services.vault, &credential)
        .await?;
    Ok(saved(created, credential_info(&state, &name).await?))
}

pub async fn delete_credential(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    auth.require(Scope::Admin)?;
    state.services().inventory.remove_credential(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- scripts ---------------------------------------------------------------

/// Nome de script na pasta: letras, números, `-`, `_` e `.`, sem pasta;
/// `.pg` é acrescentado quando falta.
fn script_file(state: &AppState, name: &str) -> ApiResult<(String, PathBuf)> {
    let valid = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid {
        return Err(ApiError::bad_request(format!(
            "nome de script inválido {name:?}: use letras, números, `-`, `_` ou `.`"
        )));
    }
    let file = if name.ends_with(".pg") {
        name.to_owned()
    } else {
        format!("{name}.pg")
    };
    let path = state.scripts_dir().join(&file);
    Ok((file, path))
}

#[derive(Serialize)]
struct ParseProblem {
    line: usize,
    column: usize,
    message: String,
}

fn check_source(source: &str) -> Result<usize, ParseProblem> {
    pongate_script::parse(source)
        .map(|s| s.nodes.len())
        .map_err(|e| ParseProblem {
            line: e.line,
            column: e.column,
            message: e.message,
        })
}

pub async fn list_scripts(State(state): State<AppState>, auth: Auth) -> JsonResult {
    auth.require(Scope::Read)?;
    let dir = state.scripts_dir().clone();
    // Leitura de pasta é bloqueante: fora das threads do runtime.
    let out = tokio::task::spawn_blocking(move || list_script_files(&dir))
        .await
        .map_err(ApiError::internal)??;
    Ok(Json(Value::Array(out)))
}

fn list_script_files(dir: &Path) -> ApiResult<Vec<Value>> {
    let mut out = Vec::new();
    if dir.is_dir() {
        let entries = std::fs::read_dir(dir).map_err(ApiError::internal)?;
        let mut files: Vec<(String, u64, Option<String>)> = entries
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "pg"))
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| time::rfc3339(d.as_millis() as i64));
                Some((
                    e.file_name().to_string_lossy().into_owned(),
                    meta.len(),
                    modified,
                ))
            })
            .collect();
        files.sort();
        for (name, size, modified) in files {
            out.push(json!({ "name": name, "size": size, "modified": modified }));
        }
    }
    Ok(out)
}

pub async fn get_script(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let (file, path) = script_file(&state, &name)?;
    let source = read_script(&file, &path).await?;
    Ok(Json(json!({ "name": file, "source": source })))
}

#[derive(Deserialize)]
pub struct SourceBody {
    source: String,
}

pub async fn put_script(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
    Body(body): Body<SourceBody>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    let (file, path) = script_file(&state, &name)?;
    if let Err(problem) = check_source(&body.source) {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("{file}:{}:{}: {}", problem.line, problem.column, problem.message),
                "problem": problem,
            })),
        )
            .into_response());
    }
    let created = !tokio::fs::try_exists(&path).await.unwrap_or(false);
    tokio::fs::create_dir_all(state.scripts_dir())
        .await
        .map_err(ApiError::internal)?;
    write_atomic(&path, body.source.as_bytes())
        .await
        .map_err(ApiError::internal)?;
    Ok(saved(created, json!({ "name": file })))
}

pub async fn delete_script(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    auth.require(Scope::Admin)?;
    let (file, path) = script_file(&state, &name)?;
    let used: Vec<String> = state
        .services()
        .schedules
        .list()
        .await?
        .into_iter()
        .filter(|s| Path::new(&s.script) == path)
        .map(|s| s.name)
        .collect();
    if !used.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "o script `{file}` é usado pelos agendamentos: {}",
                used.join(", ")
            ),
        ));
    }
    tokio::fs::remove_file(&path)
        .await
        .map_err(|_| ApiError::not_found(format!("script `{file}` não existe")))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Lê um script da pasta (404 se não existir).
async fn read_script(file: &str, path: &Path) -> ApiResult<String> {
    tokio::fs::read_to_string(path)
        .await
        .map_err(|_| ApiError::not_found(format!("script `{file}` não existe")))
}

/// Grava num temporário da mesma pasta e renomeia: quem lê o script (o
/// agendador, outra chamada) vê o antigo inteiro ou o novo inteiro, nunca
/// um pedaço.
async fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", new_batch_id()));
    if let Err(err) = tokio::fs::write(&tmp, data).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }
    if let Err(err) = tokio::fs::rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }
    Ok(())
}

pub async fn validate_script(auth: Auth, Body(body): Body<SourceBody>) -> JsonResult {
    auth.require(Scope::Read)?;
    Ok(Json(match check_source(&body.source) {
        Ok(blocks) => json!({ "valid": true, "blocks": blocks }),
        Err(problem) => json!({ "valid": false, "error": problem }),
    }))
}

// ---- execuções -------------------------------------------------------------

/// Pedido de execução: o script (da pasta, por nome, ou o texto em
/// `source`) e os equipamentos (por nome e/ou por seletor).
#[derive(Deserialize)]
pub struct RunRequest {
    #[serde(default)]
    script: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    devices: Vec<String>,
    #[serde(default)]
    targets: Option<Selector>,
    #[serde(default)]
    vars: BTreeMap<String, Value>,
    #[serde(default)]
    max_parallel: Option<u32>,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    connect_timeout: Option<u64>,
    #[serde(default)]
    host_key: Option<String>,
    /// Variáveis secretas: vão para o script como as de `vars`, mas
    /// aparecem como `***` no histórico.
    #[serde(default)]
    secret_vars: BTreeMap<String, Value>,
    /// Tempo máximo de cada equipamento (conexão e todos os blocos), em
    /// segundos.
    #[serde(default)]
    device_timeout: Option<u64>,
    /// Guarda a configuração em uso de cada equipamento no histórico antes
    /// do primeiro bloco.
    #[serde(default)]
    backup: bool,
    /// `true` espera terminar e devolve o relatório; `false` (padrão)
    /// devolve 202 na hora e o andamento fica em `GET /runs/{batch}`.
    #[serde(default)]
    wait: bool,
}

fn api_origin(caller: &pongate_auth::Caller) -> Origin {
    Origin {
        trigger: Trigger::Api,
        trigger_name: Some(caller.name.clone()),
        batch: None,
        user: Some(caller.name.clone()),
        machine: Origin::manual().machine,
    }
}

/// Dispara (ou espera) uma rodada já montada.
/// `schedule` grava o resumo em `last_run` do agendamento ao terminar.
async fn launch(
    state: &AppState,
    mut job: Job,
    by: &str,
    wait: bool,
    schedule: bool,
) -> ApiResult<Response> {
    job.batch = new_batch_id();
    let batch = job.batch.clone();
    let runs = state.runs();
    {
        let mut runs = runs.lock().unwrap_or_else(|e| e.into_inner());
        runs.insert(RunState {
            batch: batch.clone(),
            name: job.name.clone(),
            status: "running",
            by: by.to_owned(),
            devices: job.devices.clone(),
            results: Vec::new(),
            report: None,
            error: None,
        });
    }
    let observer = std::sync::Arc::new(RunObserver {
        runs: runs.clone(),
        batch: batch.clone(),
    });
    let current = runs.lock().unwrap_or_else(|e| e.into_inner()).get(&batch);
    let services = state.services_arc();
    let locks = state.locks();
    // A rodada sempre roda numa tarefa própria: se o cliente desiste de
    // esperar (fecha a conexão), ela vai até o fim e fica no histórico, em
    // vez de ser cortada no meio de um bloco.
    let handle = state.tasks().spawn(async move {
        let result = run_job(services.clone(), job, Some(locks), observer.clone()).await;
        match &result {
            Ok(report) if schedule => {
                pongate_runner::record_last_run(&services, report, &*observer).await;
            }
            Ok(_) => {}
            Err(err) => {
                let message = err.to_string();
                let mut runs = observer.runs.lock().unwrap_or_else(|e| e.into_inner());
                runs.update(&observer.batch, |s| {
                    s.status = "finished";
                    s.error = Some(message);
                });
            }
        }
        result
    });
    if wait {
        let report = handle.await.map_err(ApiError::internal)??;
        return Ok((StatusCode::OK, Json(to_json(&report)?)).into_response());
    }
    Ok((StatusCode::ACCEPTED, Json(to_json(&current)?)).into_response())
}

pub async fn create_run(
    State(state): State<AppState>,
    auth: Auth,
    Body(req): Body<RunRequest>,
) -> ApiResult<Response> {
    let caller = auth.require(Scope::Run)?.clone();
    // Texto livre e "aceitar qualquer chave do host" pedem admin: com só
    // `run`, a chave roda os scripts da pasta, que o admin revisou.
    if req.source.is_some() {
        auth.require(Scope::Admin).map_err(|_| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                format!(
                    "a chave `{}` tem escopo {}; `source` (script em texto) pede admin. \
                     Use `script` com um arquivo da pasta de scripts",
                    caller.name, caller.scope
                ),
            )
        })?;
    }
    if req.host_key.as_deref() == Some("accept-any") {
        auth.require(Scope::Admin).map_err(|_| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                format!(
                    "a chave `{}` tem escopo {}; host_key accept-any pede admin",
                    caller.name, caller.scope
                ),
            )
        })?;
    }
    if let Some(name) = req.secret_vars.keys().find(|k| req.vars.contains_key(*k)) {
        return Err(ApiError::bad_request(format!(
            "`{name}` está em `vars` e em `secret_vars`; use um dos dois"
        )));
    }
    let (name, source, path) = match (&req.script, &req.source) {
        (Some(_), Some(_)) => {
            return Err(ApiError::bad_request(
                "use `script` ou `source`, não os dois",
            ));
        }
        (Some(script), None) => {
            let (file, path) = script_file(&state, script)?;
            let source = read_script(&file, &path).await?;
            (file, source, Some(path.display().to_string()))
        }
        (None, Some(source)) => ("api".to_owned(), source.clone(), None),
        (None, None) => {
            return Err(ApiError::bad_request(
                "informe `script` (nome na pasta de scripts) ou `source` (o texto do script)",
            ));
        }
    };
    let script = parse_script(&name, &source)?;
    let inventory = &state.services().inventory;
    let mut devices: BTreeSet<String> = BTreeSet::new();
    // Nome com `*` é curinga (`["*"]` = todos); nome exato tem que existir.
    let (patterns, names): (Vec<String>, Vec<String>) =
        req.devices.iter().cloned().partition(|d| d.contains('*'));
    for device in names {
        inventory.device(&device).await?;
        devices.insert(device);
    }
    if !patterns.is_empty() {
        let selector = Selector {
            devices: patterns,
            ..Selector::default()
        };
        devices.extend(inventory.select(&selector).await?);
    }
    if let Some(targets) = &req.targets {
        if targets.is_empty() {
            return Err(ApiError::bad_request(
                "`targets` vazio; para todos use {\"devices\": [\"*\"]}",
            ));
        }
        devices.extend(inventory.select(targets).await?);
    }
    if devices.is_empty() {
        return Err(ApiError::bad_request(
            "nenhum equipamento: informe `devices` e/ou `targets` que casem com o inventário",
        ));
    }
    if let Some(mode) = &req.host_key
        && !pongate_schedule::HOST_KEY_MODES.contains(&mode.as_str())
    {
        return Err(ApiError::bad_request(format!(
            "host_key {mode:?}: use {}",
            pongate_schedule::HOST_KEY_MODES.join(", ")
        )));
    }
    let max_parallel = req
        .max_parallel
        .unwrap_or(pongate_schedule::DEFAULT_PARALLEL);
    if !(1..=pongate_schedule::MAX_PARALLEL).contains(&max_parallel) {
        return Err(ApiError::bad_request(format!(
            "max_parallel tem que ficar entre 1 e {}",
            pongate_schedule::MAX_PARALLEL
        )));
    }
    let info = ScriptInfo {
        name: name.clone(),
        path,
        source,
    };
    let mut job = Job::new(&name, script, info);
    job.devices = devices.into_iter().collect();
    job.secret_vars = req.secret_vars.keys().cloned().collect();
    job.vars = req.vars.into_iter().chain(req.secret_vars).collect();
    job.max_parallel = max_parallel;
    job.origin = api_origin(&caller);
    job.timeout = req.timeout.unwrap_or(30);
    job.connect_timeout = req.connect_timeout.unwrap_or(15);
    job.host_key = host_key_policy(
        req.host_key.as_deref(),
        state.services().known_hosts.as_deref(),
    );
    job.device_timeout = req.device_timeout;
    job.backup = req.backup;
    launch(&state, job, &caller.name, req.wait, false).await
}

pub async fn list_runs(State(state): State<AppState>, auth: Auth) -> JsonResult {
    auth.require(Scope::Read)?;
    let list = state
        .runs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .list();
    Ok(Json(to_json(&list)?))
}

pub async fn get_run(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(batch): UrlPath<String>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let run = state
        .runs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&batch);
    match run {
        Some(run) => Ok(Json(to_json(&run)?)),
        None => Err(ApiError::not_found(format!(
            "rodada `{batch}` não está na memória (veja /history)"
        ))),
    }
}

// ---- agendamentos ----------------------------------------------------------

/// Confere e normaliza o agendamento que veio pela API: o script tem que
/// ser um da pasta de scripts (gravado com o caminho completo) e os tipos,
/// grupos e equipamentos citados precisam existir.
async fn prepare_schedule(state: &AppState, schedule: &mut Schedule) -> ApiResult<()> {
    let given = Path::new(&schedule.script);
    let name = given
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Caminho completo só se for dentro da pasta de scripts.
    if given.components().count() > 1 && given.parent() != Some(state.scripts_dir().as_path()) {
        return Err(ApiError::bad_request(
            "pela API o script tem que ser um da pasta de scripts (use o nome, ex.: backup.pg)",
        ));
    }
    let (file, path) = script_file(state, &name)?;
    let source = read_script(&file, &path).await?;
    parse_script(&file, &source)?;
    schedule.script = path.display().to_string();
    let inventory = &state.services().inventory;
    for kind in schedule.targets.kinds.iter().filter(|k| !k.contains('*')) {
        inventory.kind(kind).await?;
    }
    for group in schedule.targets.groups.iter().filter(|g| !g.contains('*')) {
        inventory.group(group).await?;
    }
    for device in schedule.targets.devices.iter().filter(|d| !d.contains('*')) {
        inventory.device(device).await?;
    }
    Ok(())
}

fn schedule_json(schedule: &Schedule) -> ApiResult<Value> {
    let mut value = to_json(schedule)?;
    if schedule.enabled
        && let Ok(next) = schedule.next_after(Utc::now())
    {
        value["next_run"] = json!(next.to_rfc3339());
    }
    Ok(value)
}

pub async fn list_schedules(State(state): State<AppState>, auth: Auth) -> JsonResult {
    auth.require(Scope::Read)?;
    let list = state.services().schedules.list().await?;
    let out: ApiResult<Vec<Value>> = list.iter().map(schedule_json).collect();
    Ok(Json(Value::Array(out?)))
}

pub async fn get_schedule(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let services = state.services();
    let schedule = services.schedules.get(&name).await?;
    let mut value = schedule_json(&schedule)?;
    value["devices"] = json!(services.inventory.select(&schedule.targets).await?);
    let upcoming: Vec<String> = if schedule.enabled {
        schedule
            .upcoming(Utc::now(), 5)
            .unwrap_or_default()
            .iter()
            .map(|t| t.to_rfc3339())
            .collect()
    } else {
        Vec::new()
    };
    value["upcoming"] = json!(upcoming);
    Ok(Json(value))
}

pub async fn create_schedule(
    State(state): State<AppState>,
    auth: Auth,
    Body(mut schedule): Body<Schedule>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    schedule.last_run = None;
    prepare_schedule(&state, &mut schedule).await?;
    state.services().schedules.add(&schedule).await?;
    Ok(saved(true, schedule_json(&schedule)?))
}

pub async fn put_schedule(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
    Body(body): Body<Value>,
) -> ApiResult<Response> {
    auth.require(Scope::Admin)?;
    let mut schedule: Schedule = named(&name, body)?;
    prepare_schedule(&state, &mut schedule).await?;
    let schedules = &state.services().schedules;
    let created = match schedules.get(&name).await {
        Ok(old) => {
            // O resumo da última rodada não vem do cliente.
            schedule.last_run = old.last_run;
            schedules.save(&schedule).await?;
            false
        }
        Err(pongate_schedule::ScheduleError::NotFound(_)) => {
            schedule.last_run = None;
            schedules.add(&schedule).await?;
            true
        }
        Err(err) => return Err(err.into()),
    };
    Ok(saved(created, schedule_json(&schedule)?))
}

pub async fn delete_schedule(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    auth.require(Scope::Admin)?;
    state.services().schedules.remove(&name).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct WaitQuery {
    #[serde(default)]
    wait: bool,
}

pub async fn run_schedule_now(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(name): UrlPath<String>,
    Params(q): Params<WaitQuery>,
) -> ApiResult<Response> {
    let caller = auth.require(Scope::Run)?.clone();
    let services = state.services();
    let schedule = services.schedules.get(&name).await?;
    // Origem: o agendamento, disparado pela chave.
    let mut origin = pongate_runner::schedule_origin(&schedule);
    origin.user = Some(caller.name.clone());
    let job = pongate_runner::schedule_job(services, &schedule, origin)
        .await
        .map_err(|e| match e {
            RunnerError::Script(m) => ApiError::bad_request(m),
            other => other.into(),
        })?;
    launch(&state, job, &caller.name, q.wait, true).await
}

// ---- histórico -------------------------------------------------------------

#[derive(Deserialize)]
pub struct HistoryQuery {
    device: Option<String>,
    script: Option<String>,
    status: Option<String>,
    trigger: Option<String>,
    since: Option<String>,
    until: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

fn summary(run: &Run) -> Value {
    json!({
        "id": run.id,
        "status": run.status.as_str(),
        "trigger": run.trigger.as_str(),
        "trigger_name": run.trigger_name,
        "batch": run.batch,
        "user": run.user,
        "device": run.device.name,
        "kind": run.device.kind,
        "script": run.script.name,
        "started_at": run.started_at,
        "duration_ms": run.duration_ms,
        "blocks": run.blocks,
        "error": run.error,
    })
}

pub async fn list_history(
    State(state): State<AppState>,
    auth: Auth,
    Params(q): Params<HistoryQuery>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let Some(history) = &state.services().history else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "histórico indisponível",
        ));
    };
    let now = time::now_ms();
    let instant = |text: &Option<String>, field: &str| -> ApiResult<Option<i64>> {
        match text {
            None => Ok(None),
            Some(t) => time::parse_instant(t, now).map(Some).ok_or_else(|| {
                ApiError::bad_request(format!(
                    "{field} {t:?}: use 30m, 24h, 7d ou uma data (2026-12-01)"
                ))
            }),
        }
    };
    if let Some(trigger) = &q.trigger
        && trigger.parse::<Trigger>().is_err()
    {
        return Err(ApiError::bad_request(
            "trigger: use manual, schedule ou api",
        ));
    }
    let filter = RunFilter {
        device: q.device,
        script: q.script,
        status: q.status,
        trigger: q.trigger,
        since: instant(&q.since, "since")?,
        until: instant(&q.until, "until")?,
        id_prefix: None,
        limit: q.limit.unwrap_or(50).clamp(1, 500),
        offset: q.offset.unwrap_or(0),
    };
    let total = history.count(&filter).await?;
    let items: Vec<Value> = history.list(&filter).await?.iter().map(summary).collect();
    Ok(Json(json!({ "total": total, "items": items })))
}

pub async fn get_history(
    State(state): State<AppState>,
    auth: Auth,
    UrlPath(id): UrlPath<String>,
) -> JsonResult {
    auth.require(Scope::Read)?;
    let Some(history) = &state.services().history else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "histórico indisponível",
        ));
    };
    Ok(Json(to_json(&history.get(&id).await?)?))
}
