//! Execução do pongate, compartilhada pela CLI e pelo `pongated`:
//!
//! - [`build_engine`]: o engine com os transportes configurados;
//! - [`run_job`]: uma rodada (um script em vários equipamentos, no máximo
//!   N por vez), gravando cada equipamento no histórico;
//! - [`run_schedule`]: a rodada de um agendamento (lê o script, escolhe os
//!   equipamentos no inventário e guarda o resumo);
//! - [`scheduler`]: o laço que dispara os agendamentos no horário.
//!
//! O andamento sai por um [`Observer`]: a CLI imprime, a API guarda.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
pub use pongate_adapter_host;
use pongate_adapter_host::{AdapterError, Adapters, Limits, Registry};
use pongate_core::{CredentialKind, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Engine, EngineConfig, Event, RunInput};
use pongate_history::{History, Masker, Origin, Run, ScriptInfo, Trigger, time};
use pongate_inventory::{Inventory, Vault};
use pongate_netconf::NetconfConfig;
use pongate_schedule::{LastRun, Schedule, Schedules, due};
use pongate_script::Script;
use pongate_snmp::SnmpConfig;
use pongate_ssh::{HostKeyPolicy, SshConfig};
use pongate_telnet::TelnetConfig;
use serde::Serialize;

/// Erros que impedem a rodada de começar. Erro de um equipamento não é
/// erro da rodada: vira um [`DeviceResult`] com `failed`.
#[derive(Debug, thiserror::Error)]
pub enum RunnerError {
    #[error("{0}")]
    Script(String),

    #[error("failed to read {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },

    #[error(transparent)]
    Drivers(#[from] pongate_drivers::DriverError),

    #[error(transparent)]
    Inventory(#[from] pongate_inventory::InventoryError),

    #[error(transparent)]
    Schedule(#[from] pongate_schedule::ScheduleError),

    #[error(transparent)]
    Adapter(#[from] AdapterError),
}

pub type Result<T, E = RunnerError> = std::result::Result<T, E>;

/// Drivers embutidos, os trazidos pelos adapters e os de uma pasta (estes
/// vencem os outros com o mesmo nome).
pub fn load_drivers(dir: Option<&Path>, adapters: &Adapters) -> Result<Drivers> {
    let mut drivers = Drivers::builtin()?;
    for file in adapters.driver_files() {
        drivers.load_file(file)?;
    }
    if let Some(dir) = dir {
        drivers.load_dir(dir)?;
    }
    Ok(drivers)
}

/// Compila os adapters ligados da pasta (nenhum se ela não existir).
pub fn load_adapters(dir: &Path) -> Result<Adapters> {
    load_adapters_with_workers(dir, Limits::default().native_workers)
}

/// Compila os adapters ligados com o máximo de workers nativos por adapter.
pub fn load_adapters_with_workers(dir: &Path, native_workers: usize) -> Result<Adapters> {
    Ok(Adapters::load(
        &Registry::new(dir),
        env!("CARGO_PKG_VERSION"),
        Limits {
            native_workers,
            ..Limits::default()
        },
    )?)
}

/// Busca no cofre os segredos que os adapters podem pedir: cada um é a
/// credencial de mesmo nome (o primeiro segredo dela, ex.: a senha).
/// Devolve os nomes que não existem no cofre.
pub async fn resolve_adapter_secrets(
    adapters: &Adapters,
    inventory: &Inventory,
    vault: &Vault,
) -> Vec<String> {
    let mut missing = Vec::new();
    for (adapter, name) in adapters.wanted_secrets() {
        match inventory.credential(vault, &name).await {
            Ok(credential) => match credential.kind.secret_values().first() {
                Some(value) => {
                    let username = match &credential.kind {
                        CredentialKind::Password { username, .. }
                        | CredentialKind::Key { username, .. }
                        | CredentialKind::SnmpV3 { username, .. } => Some(username.clone()),
                        CredentialKind::SnmpCommunity { .. } => None,
                    };
                    adapters.set_credential(&adapter, &name, username, (*value).to_owned());
                }
                None => missing.push(name),
            },
            Err(_) => missing.push(name),
        }
    }
    missing
}

/// Engine com os transportes configurados pelos tempos (em segundos), a
/// política de chave do host e as tags dos adapters.
pub fn build_engine(
    drivers: Drivers,
    timeout: u64,
    connect_timeout: u64,
    host_key: HostKeyPolicy,
    adapters: &Adapters,
) -> Engine {
    let ssh = SshConfig {
        connect_timeout: Duration::from_secs(connect_timeout),
        command_timeout: Duration::from_secs(timeout),
        host_key,
    };
    let mut engine = Engine::new(
        Arc::new(drivers),
        EngineConfig {
            netconf: NetconfConfig {
                ssh: ssh.clone(),
                rpc_timeout: Duration::from_secs(timeout),
            },
            ssh,
            snmp: SnmpConfig::default(),
            telnet: TelnetConfig {
                connect_timeout: Duration::from_secs(connect_timeout),
                command_timeout: Duration::from_secs(timeout),
                ..TelnetConfig::default()
            },
        },
    );
    for transport in adapters.transports() {
        engine.register_transport(transport.tag.clone(), transport.factory());
    }
    engine
}

/// `accept-new` (padrão), `strict` ou `accept-any`. `known_hosts` é o
/// arquivo usado nos dois primeiros (padrão: `~/.ssh/known_hosts` do
/// usuário que roda o processo).
pub fn host_key_policy(mode: Option<&str>, known_hosts: Option<&Path>) -> HostKeyPolicy {
    let known_hosts = known_hosts.map(Path::to_path_buf);
    match mode {
        Some("strict") => HostKeyPolicy::Strict { known_hosts },
        Some("accept-any") => HostKeyPolicy::AcceptAny,
        _ => HostKeyPolicy::AcceptNew { known_hosts },
    }
}

/// Lê e valida um script.
pub fn load_script(path: &str) -> Result<(Script, ScriptInfo)> {
    let source = std::fs::read_to_string(path).map_err(|source| RunnerError::Io {
        path: path.to_owned(),
        source,
    })?;
    let script = parse_script(path, &source)?;
    let info = ScriptInfo {
        name: Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_owned()),
        path: Some(path.to_owned()),
        source,
    };
    Ok((script, info))
}

/// Analisa o script; o erro traz `nome:linha:coluna`.
pub fn parse_script(name: &str, source: &str) -> Result<Script> {
    pongate_script::parse(source)
        .map_err(|e| RunnerError::Script(format!("{name}:{}:{}: {}", e.line, e.column, e.message)))
}

/// O que a rodada usa do banco.
pub struct Services {
    pub inventory: Inventory,
    pub vault: Vault,
    /// Sem histórico, as execuções não são gravadas (o resto funciona).
    pub history: Option<History>,
    pub schedules: Schedules,
    /// Pasta com drivers próprios.
    pub drivers_dir: Option<PathBuf>,
    /// known_hosts das rodadas (agendador e API). Padrão: o
    /// `~/.ssh/known_hosts` do usuário do processo.
    pub known_hosts: Option<PathBuf>,
    /// Adapters ligados (tags e drivers a mais).
    pub adapters: Arc<Adapters>,
}

/// Andamento de uma rodada. Tudo tem implementação vazia.
pub trait Observer: Send + Sync {
    fn batch_started(&self, _batch: &str, _name: &str, _devices: usize, _max_parallel: u32) {}
    fn device_started(&self, _device: &str) {}
    /// `masker` esconde os segredos da execução no que for mostrado.
    fn event(&self, _device: &str, _event: &Event, _masker: &Masker) {}
    fn device_finished(&self, _result: &DeviceResult) {}
    fn batch_finished(&self, _report: &BatchReport) {}
    /// Problema que não para nada (ex.: histórico indisponível).
    fn warn(&self, _message: &str) {}
    /// Aviso informativo (ex.: este agendador ficou ativo).
    fn info(&self, _message: &str) {}
}

/// Não mostra nada.
pub struct Quiet;

impl Observer for Quiet {}

/// Resultado de um equipamento na rodada.
#[derive(Debug, Clone, Serialize)]
pub struct DeviceResult {
    pub device: String,
    /// `ok` ou `failed`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_id: Option<String>,
    pub duration_ms: u64,
}

/// Relatório da rodada.
#[derive(Debug, Clone, Serialize)]
pub struct BatchReport {
    /// Nome do agendamento (ou do disparo pela API).
    pub name: String,
    pub batch: String,
    pub started_at: String,
    pub duration_ms: u64,
    pub max_parallel: u32,
    pub total: u32,
    pub ok: u32,
    pub failed: u32,
    pub devices: Vec<DeviceResult>,
}

/// Uma trava por equipamento, compartilhada entre rodadas: duas rodadas
/// nunca mexem no mesmo equipamento ao mesmo tempo. A entrada de um
/// equipamento só existe enquanto alguém usa ou espera a trava, então o
/// mapa não cresce com o inventário.
#[derive(Clone, Default)]
pub struct DeviceLocks(Arc<Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>>);

/// Trava de um equipamento; ao cair, libera e limpa a entrada se ninguém
/// mais estiver esperando.
struct DeviceGuard {
    locks: DeviceLocks,
    device: String,
    lock: Arc<tokio::sync::Mutex<()>>,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for DeviceGuard {
    fn drop(&mut self) {
        self.guard.take();
        let mut map = self.locks.0.lock().unwrap_or_else(|e| e.into_inner());
        // Uma referência no mapa e esta: ninguém mais pegou a trava (pegar
        // passa pelo mapa, que está travado aqui).
        if Arc::strong_count(&self.lock) == 2 {
            map.remove(&self.device);
        }
    }
}

impl DeviceLocks {
    async fn acquire(&self, device: &str) -> DeviceGuard {
        let lock = {
            let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(device.to_owned()).or_default().clone()
        };
        let guard = lock.clone().lock_owned().await;
        DeviceGuard {
            locks: self.clone(),
            device: device.to_owned(),
            lock,
            guard: Some(guard),
        }
    }

    /// Quantos equipamentos têm trava em uso ou com alguém esperando.
    pub fn len(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Uma rodada: um script em vários equipamentos.
pub struct Job {
    /// Nome mostrado e gravado no relatório (agendamento, cliente da API).
    pub name: String,
    pub script: Script,
    pub script_info: ScriptInfo,
    /// Equipamentos, pelo nome.
    pub devices: Vec<String>,
    pub vars: Vars,
    pub max_parallel: u32,
    /// Origem gravada no histórico; o `batch` é preenchido aqui.
    pub origin: Origin,
    /// Tempo máximo por comando, em segundos.
    pub timeout: u64,
    /// Tempo máximo para conectar, em segundos.
    pub connect_timeout: u64,
    pub host_key: HostKeyPolicy,
    /// Tempo máximo de cada equipamento (conexão e todos os blocos), em
    /// segundos. `None` ou 0: sem limite total.
    pub device_timeout: Option<u64>,
    /// Variáveis secretas: o valor vai para o script, mas aparece como
    /// `***` no histórico.
    pub secret_vars: BTreeSet<String>,
    /// Guarda a configuração em uso de cada equipamento no histórico antes
    /// do primeiro bloco.
    pub backup: bool,
    /// Id da rodada; vazio gera um.
    pub batch: String,
}

impl Job {
    /// Rodada com os padrões (30 s por comando, 15 s para conectar,
    /// chave do host `accept-new`).
    pub fn new(name: impl Into<String>, script: Script, script_info: ScriptInfo) -> Self {
        Self {
            name: name.into(),
            script,
            script_info,
            devices: Vec::new(),
            vars: Vars::new(),
            max_parallel: pongate_schedule::DEFAULT_PARALLEL,
            origin: Origin::manual(),
            timeout: 30,
            connect_timeout: 15,
            host_key: host_key_policy(None, None),
            device_timeout: None,
            secret_vars: BTreeSet::new(),
            backup: false,
            batch: String::new(),
        }
    }
}

/// Id novo de rodada.
pub fn new_batch_id() -> String {
    pongate_history::new_id(time::now_ms())
}

/// Roda o job em todos os equipamentos, no máximo `max_parallel` por vez.
/// Cada equipamento roda numa tarefa própria (em paralelo de verdade, nos
/// vários núcleos) e vira uma execução no histórico (com o `batch`).
pub async fn run_job(
    services: Arc<Services>,
    mut job: Job,
    locks: Option<DeviceLocks>,
    observer: Arc<dyn Observer>,
) -> Result<BatchReport> {
    let started_ms = time::now_ms();
    if job.batch.is_empty() {
        job.batch = pongate_history::new_id(started_ms);
    }
    let drivers = load_drivers(services.drivers_dir.as_deref(), &services.adapters)?;
    let platforms: BTreeSet<String> = drivers.names().map(str::to_owned).collect();
    for name in
        resolve_adapter_secrets(&services.adapters, &services.inventory, &services.vault).await
    {
        observer.warn(&format!(
            "secret `{name}` granted to an adapter is missing from the vault"
        ));
    }
    let engine = build_engine(
        drivers,
        job.timeout,
        job.connect_timeout,
        job.host_key.clone(),
        &services.adapters,
    );
    job.origin.batch = Some(job.batch.clone());
    observer.batch_started(&job.batch, &job.name, job.devices.len(), job.max_parallel);
    let devices = std::mem::take(&mut job.devices);
    let ctx = Arc::new(DeviceCtx {
        services,
        job,
        engine,
        platforms,
        locks,
        observer: observer.clone(),
    });
    let slots = Arc::new(tokio::sync::Semaphore::new(
        (ctx.job.max_parallel as usize).max(1),
    ));
    let mut tasks = tokio::task::JoinSet::new();
    for name in devices {
        let ctx = ctx.clone();
        let slots = slots.clone();
        tasks.spawn(async move {
            // O semáforo nunca é fechado.
            let _slot = slots.acquire_owned().await.ok();
            ctx.run(name).await
        });
    }
    let mut results = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok(result) => results.push(result),
            Err(err) => observer.warn(&format!("device task failed: {err}")),
        }
    }
    results.sort_by(|a, b| a.device.cmp(&b.device));
    let duration_ms = u64::try_from(time::now_ms() - started_ms).unwrap_or(0);
    let total = results.len() as u32;
    let ok = results.iter().filter(|r| r.status == "ok").count() as u32;
    let report = BatchReport {
        name: ctx.job.name.clone(),
        batch: ctx.job.batch.clone(),
        started_at: time::rfc3339(started_ms),
        duration_ms,
        max_parallel: ctx.job.max_parallel,
        total,
        ok,
        failed: total - ok,
        devices: results,
    };
    observer.batch_finished(&report);
    Ok(report)
}

struct DeviceCtx {
    services: Arc<Services>,
    job: Job,
    engine: Engine,
    platforms: BTreeSet<String>,
    locks: Option<DeviceLocks>,
    observer: Arc<dyn Observer>,
}

impl DeviceCtx {
    /// Um equipamento. Qualquer erro vira resultado `failed`.
    async fn run(&self, name: String) -> DeviceResult {
        // A trava vem antes do relógio: a duração é a do trabalho, não a
        // da espera por outra rodada no mesmo equipamento.
        let _guard = match &self.locks {
            Some(locks) => Some(locks.acquire(&name).await),
            None => None,
        };
        let started = Instant::now();
        let finish = |status: &'static str, error: Option<String>, history_id: Option<String>| {
            let result = DeviceResult {
                device: name.clone(),
                status,
                error,
                history_id,
                duration_ms: started.elapsed().as_millis() as u64,
            };
            self.observer.device_finished(&result);
            result
        };
        let services = &*self.services;
        let resolved = match services.inventory.resolve(&services.vault, &name).await {
            Ok(r) => r,
            Err(err) => return finish("failed", Some(err.to_string()), None),
        };
        if !self.platforms.contains(&resolved.device.platform) {
            return finish(
                "failed",
                Some(format!("unknown platform `{}`", resolved.device.platform)),
                None,
            );
        }
        let input = RunInput {
            backup: self.job.backup,
            device: resolved.device,
            credential: resolved.credential,
            credentials: resolved.protocol_credentials,
            vars: self.job.vars.clone(),
        };
        let mut run = Run::start(
            self.job.script_info.clone(),
            &input,
            self.job.origin.clone(),
        );
        run.hide_vars(self.job.secret_vars.iter().map(String::as_str));
        run.add_secrets(pongate_engine::script_secrets(&self.job.script));
        run.add_secrets(services.adapters.secret_values());
        if let Some(history) = &services.history
            && let Err(err) = history.begin(&run).await
        {
            self.observer
                .warn(&format!("[{name}] failed to save to history: {err}"));
        }
        self.observer.device_started(&name);
        let work = self.engine.run(&self.job.script, &input, |event| {
            run.add_secrets(self.engine.secrets());
            self.observer.event(&name, &event, &run.masker());
            run.record(&event);
        });
        let limit = self.job.device_timeout.filter(|s| *s > 0);
        let result = match limit {
            Some(secs) => tokio::time::timeout(Duration::from_secs(secs), work)
                .await
                .ok(),
            None => Some(work.await),
        };
        run.add_secrets(self.engine.secrets());
        run.add_secrets(services.adapters.secret_values());
        let result = match result {
            Some(result) => {
                run.finish(&result);
                Ok(result)
            }
            None => {
                let reason = format!(
                    "exceeded the device time limit ({} s)",
                    limit.unwrap_or_default()
                );
                run.interrupt(&reason);
                Err(reason)
            }
        };
        let history_id = match &services.history {
            Some(history) => match history.save(&run).await {
                Ok(()) => Some(run.id.clone()),
                Err(err) => {
                    self.observer
                        .warn(&format!("[{name}] failed to save to history: {err}"));
                    None
                }
            },
            None => None,
        };
        match result {
            Ok(Ok(report)) if report.all_ok() => finish("ok", None, history_id),
            Ok(Ok(_)) => finish(
                "failed",
                Some("one or more blocks failed".to_owned()),
                history_id,
            ),
            Ok(Err(err)) => {
                let status = if err.rolled_back() == Some(true) {
                    "rolled_back"
                } else {
                    "failed"
                };
                finish(status, Some(run.mask_text(&err.to_string())), history_id)
            }
            Err(reason) => finish("failed", Some(reason), history_id),
        }
    }
}

/// Monta o job de um agendamento: lê o script e escolhe os equipamentos.
pub async fn schedule_job(services: &Services, schedule: &Schedule, origin: Origin) -> Result<Job> {
    let (script, script_info) = load_script(&schedule.script)
        .map_err(|e| RunnerError::Script(format!("{}: {e}", schedule.name)))?;
    let mut job = Job::new(&schedule.name, script, script_info);
    job.devices = services.inventory.select(&schedule.targets).await?;
    job.vars = schedule.vars.clone().into_iter().collect();
    job.max_parallel = schedule.max_parallel;
    job.origin = origin;
    job.timeout = schedule.timeout.unwrap_or(30);
    job.connect_timeout = schedule.connect_timeout.unwrap_or(15);
    job.host_key = host_key_policy(
        schedule.host_key.as_deref(),
        services.known_hosts.as_deref(),
    );
    job.device_timeout = schedule.device_timeout;
    job.backup = schedule.backup;
    Ok(job)
}

/// Origem das rodadas de agendamento: `schedule` com o nome dele.
pub fn schedule_origin(schedule: &Schedule) -> Origin {
    Origin {
        trigger: Trigger::Schedule,
        trigger_name: Some(schedule.name.clone()),
        ..Origin::manual()
    }
}

/// Roda o agendamento agora e guarda o resumo nele.
pub async fn run_schedule(
    services: Arc<Services>,
    schedule: &Schedule,
    origin: Origin,
    locks: Option<DeviceLocks>,
    observer: Arc<dyn Observer>,
) -> Result<BatchReport> {
    let job = schedule_job(&services, schedule, origin).await?;
    let report = run_job(services.clone(), job, locks, observer.clone()).await?;
    record_last_run(&services, &report, &*observer).await;
    Ok(report)
}

/// Guarda o resumo da rodada no agendamento de mesmo nome.
pub async fn record_last_run(services: &Services, report: &BatchReport, observer: &dyn Observer) {
    let started_at_ms = chrono::DateTime::parse_from_rfc3339(&report.started_at)
        .map(|t| t.timestamp_millis())
        .unwrap_or(0);
    let last = LastRun {
        batch: report.batch.clone(),
        started_at: report.started_at.clone(),
        started_at_ms,
        duration_ms: report.duration_ms,
        total: report.total,
        ok: report.ok,
        failed: report.failed,
    };
    if let Err(err) = services.schedules.record_last_run(&report.name, last).await {
        observer.warn(&format!(
            "failed to save the summary for schedule {}: {err}",
            report.name
        ));
    }
}

/// Identidade deste agendador na trava do banco.
fn scheduler_owner() -> String {
    let machine = Origin::manual().machine.unwrap_or_else(|| "?".to_owned());
    format!(
        "{machine}:{}:{}",
        std::process::id(),
        pongate_history::new_id(time::now_ms())
    )
}

/// Dispara os agendamentos no horário até `shutdown` terminar (ou até
/// `max_rounds` rodadas, para testes). Relê a lista a cada volta (no
/// máximo a cada 30 s), então mudanças valem sem reiniciar. Um agendamento
/// que ainda está rodando tem o disparo pulado; dois agendamentos nunca
/// mexem no mesmo equipamento ao mesmo tempo. Ao parar, espera as rodadas
/// em andamento.
///
/// Só um agendador por banco dispara (trava em `meta`, veja
/// [`Schedules::lead`]); os outros ficam de reserva. Se o banco cair, os
/// disparos do período não se perdem: na volta, cada agendamento atrasado
/// dispara uma vez.
pub async fn scheduler(
    services: Arc<Services>,
    observer: Arc<dyn Observer>,
    locks: DeviceLocks,
    max_rounds: Option<u32>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let running: Arc<Mutex<BTreeSet<String>>> = Arc::default();
    let mut tasks = tokio::task::JoinSet::new();
    let mut rounds = 0u32;
    let mut last_check = Utc::now();
    let owner = scheduler_owner();
    let mut leading: Option<bool> = None;
    tokio::pin!(shutdown);
    loop {
        let checked = async {
            let list = services.schedules.list().await?;
            let lead = services.schedules.lead(&owner, time::now_ms()).await?;
            Ok::<_, pongate_schedule::ScheduleError>((list, lead))
        }
        .await;
        let (list, lead) = match checked {
            Ok(checked) => checked,
            Err(err) => {
                // Banco fora do ar: `last_check` fica onde estava, para os
                // disparos deste intervalo saírem quando ele voltar.
                observer.warn(&format!("failed to read schedules: {err}"));
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    () = &mut shutdown => {
                        while tasks.join_next().await.is_some() {}
                        return Ok(());
                    }
                }
                continue;
            }
        };
        if leading != Some(lead) {
            if lead {
                observer.info("this scheduler is active for this database");
            } else {
                let holder = services
                    .schedules
                    .leader(time::now_ms())
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                observer.warn(&format!(
                    "another scheduler is active for this database ({holder}); this instance is on standby"
                ));
            }
            leading = Some(lead);
        }
        let now = Utc::now();
        let fire = if lead {
            due(&list, last_check, now)
        } else {
            Vec::new()
        };
        for (name, at) in fire {
            let Some(schedule) = list.iter().find(|s| s.name == name).cloned() else {
                continue;
            };
            {
                let mut set = running.lock().unwrap_or_else(|e| e.into_inner());
                if !set.insert(name.clone()) {
                    observer.warn(&format!(
                        "{name}: the previous batch is still running; skipping the run scheduled for {}",
                        at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S")
                    ));
                    continue;
                }
            }
            let services = services.clone();
            let observer = observer.clone();
            let locks = locks.clone();
            let running = running.clone();
            tasks.spawn(async move {
                let origin = schedule_origin(&schedule);
                if let Err(err) =
                    run_schedule(services, &schedule, origin, Some(locks), observer.clone()).await
                {
                    observer.warn(&err.to_string());
                }
                running
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&name);
            });
            rounds += 1;
        }
        last_check = now;
        if max_rounds.is_some_and(|max| rounds >= max) {
            while tasks.join_next().await.is_some() {}
            release(&services, &owner, &*observer).await;
            return Ok(());
        }
        let next = list
            .iter()
            .filter(|s| s.enabled)
            .filter_map(|s| s.next_after(now).ok())
            .min();
        let wait = next
            .and_then(|t| (t - Utc::now()).to_std().ok())
            .unwrap_or(Duration::from_secs(30))
            .min(Duration::from_secs(30))
            + Duration::from_millis(5);
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            () = &mut shutdown => {
                while tasks.join_next().await.is_some() {}
                release(&services, &owner, &*observer).await;
                return Ok(());
            }
        }
    }
}

/// Solta a trava do agendador para outro assumir na hora.
async fn release(services: &Services, owner: &str, observer: &dyn Observer) {
    if let Err(err) = services.schedules.release(owner).await {
        observer.warn(&format!("failed to release the scheduler lock: {err}"));
    }
}

/// Onde ficam o banco, a chave mestra e os scripts quando nada é
/// informado; igual para a CLI e o `pongated`.
pub mod config {
    use std::path::PathBuf;

    use pongate_inventory::MasterKey;

    /// `pongate.db` na pasta de dados do usuário.
    pub fn default_db_url() -> Option<String> {
        dirs::data_local_dir().map(|d| {
            d.join("pongate")
                .join("pongate.db")
                .to_string_lossy()
                .into_owned()
        })
    }

    /// `master.key` na pasta de configuração do usuário.
    pub fn default_key_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("pongate").join("master.key"))
    }

    /// Pasta de scripts do `pongated`: `scripts` na pasta de dados.
    pub fn default_scripts_dir() -> Option<PathBuf> {
        dirs::data_local_dir().map(|d| d.join("pongate").join("scripts"))
    }

    /// Pasta dos adapters instalados: `adapters` na pasta de dados.
    pub fn default_adapters_dir() -> Option<PathBuf> {
        dirs::data_local_dir().map(|d| d.join("pongate").join("adapters"))
    }

    /// Chave da variável `PONGATE_MASTER_KEY` (base64), se existir.
    pub fn env_key() -> Result<Option<MasterKey>, pongate_inventory::InventoryError> {
        match std::env::var("PONGATE_MASTER_KEY") {
            Ok(text) if !text.trim().is_empty() => MasterKey::from_base64(&text).map(Some),
            _ => Ok(None),
        }
    }
}
