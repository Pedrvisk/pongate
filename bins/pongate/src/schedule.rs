//! `pongate schedule`: agendamentos (script + equipamentos + cron) e o
//! laço que dispara cada um no horário.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use chrono::Utc;
use clap::{Args, Subcommand};
use pongate_engine::{Engine, RunInput};
use pongate_history::{History, Origin, Run, ScriptInfo, Trigger, time};
use pongate_inventory::{Inventory, Selector, Vault};
use pongate_schedule::{DEFAULT_PARALLEL, LastRun, Schedule, Schedules, due, run_bounded};
use pongate_script::Script;
use pongate_ssh::HostKeyPolicy;
use serde::Serialize;
use serde_json::Value;

use crate::context::StoreArgs;
use crate::run::{build_engine, load_drivers, parse_vars, write_event};

#[derive(Subcommand)]
pub enum ScheduleCommand {
    /// Cria um agendamento: script + equipamentos + cron
    Add(ScheduleAdd),
    /// Altera um agendamento (alvos informados substituem os anteriores)
    Edit(ScheduleEdit),
    /// Lista os agendamentos com o próximo disparo e a última rodada
    List {
        #[arg(long)]
        json: bool,
    },
    /// Mostra um agendamento, os próximos disparos e os equipamentos que
    /// entrariam agora
    Show {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Liga um agendamento
    Enable { name: String },
    /// Desliga um agendamento (continua cadastrado)
    Disable { name: String },
    /// Remove um agendamento
    Remove { name: String },
    /// Roda agora, com os mesmos alvos e paralelismo (o histórico grava
    /// como agendada)
    RunNow {
        name: String,
        /// Só mostra os equipamentos que entrariam
        #[arg(long)]
        dry_run: bool,
        /// Mostra o andamento de cada bloco, com o nome do equipamento
        #[arg(long)]
        progress: bool,
        /// Relatório da rodada em JSON no stdout
        #[arg(long)]
        json: bool,
    },
    /// Fica rodando e dispara cada agendamento no horário (Ctrl+C para)
    Daemon {
        /// Mostra o andamento de cada bloco
        #[arg(long)]
        progress: bool,
        /// Sai depois de N rodadas (para testes)
        #[arg(long, hide = true)]
        max_rounds: Option<u32>,
    },
}

/// Quais equipamentos entram. Critérios diferentes se somam; o mesmo
/// critério repetido vale qualquer um dos valores. Aceita `*` (huawei*).
#[derive(Args, Default)]
pub struct TargetArgs {
    /// Tipo de dispositivo (o próprio ou o do grupo), ex.: --kind olt
    #[arg(long = "kind", value_name = "TIPO")]
    kinds: Vec<String>,
    /// Plataforma (driver), ex.: --platform 'huawei*'
    #[arg(long = "platform", value_name = "PLATAFORMA")]
    platforms: Vec<String>,
    /// Grupo
    #[arg(long = "group", value_name = "GRUPO")]
    groups: Vec<String>,
    /// Tag
    #[arg(long = "tag", value_name = "TAG")]
    tags: Vec<String>,
    /// Equipamento pelo nome
    #[arg(long = "device", value_name = "NOME")]
    devices: Vec<String>,
    /// Todos os equipamentos do inventário
    #[arg(long, conflicts_with_all = ["kinds", "platforms", "groups", "tags", "devices"])]
    all: bool,
}

impl TargetArgs {
    fn given(&self) -> bool {
        self.all || !self.selector().is_empty()
    }

    fn selector(&self) -> Selector {
        if self.all {
            return Selector {
                devices: vec!["*".to_owned()],
                ..Selector::default()
            };
        }
        Selector {
            kinds: self.kinds.clone(),
            platforms: self.platforms.clone(),
            groups: self.groups.clone(),
            tags: self.tags.clone(),
            devices: self.devices.clone(),
        }
    }
}

#[derive(Args)]
pub struct ScheduleAdd {
    /// Nome do agendamento
    name: String,
    /// Script .pg (o caminho é gravado absoluto e o arquivo é lido de novo
    /// a cada rodada)
    #[arg(long)]
    script: PathBuf,
    /// Quando rodar, em cron: "0 3 * * *" (todo dia às 3h), "*/15 * * * *",
    /// "@daily". Com 6 campos, o primeiro é o segundo
    #[arg(long)]
    cron: String,
    /// Fuso do cron, ex.: America/Sao_Paulo. Padrão: o da máquina
    #[arg(long)]
    timezone: Option<String>,
    #[command(flatten)]
    targets: TargetArgs,
    /// Quantos equipamentos ao mesmo tempo
    #[arg(long, default_value_t = DEFAULT_PARALLEL)]
    max_parallel: u32,
    /// Variável do script, ex.: --var vlan=120 (pode repetir)
    #[arg(long = "var", value_name = "NOME=VALOR")]
    vars: Vec<String>,
    #[arg(long)]
    description: Option<String>,
    /// Cria desligado
    #[arg(long)]
    disabled: bool,
    /// Tempo máximo por comando, em segundos (padrão 30)
    #[arg(long)]
    timeout: Option<u64>,
    /// Tempo máximo para conectar, em segundos (padrão 15)
    #[arg(long)]
    connect_timeout: Option<u64>,
    /// Chave SSH do host: accept-new (padrão; grava no known_hosts e
    /// recusa chave trocada), strict ou accept-any (só laboratório)
    #[arg(long, value_parser = pongate_schedule::HOST_KEY_MODES)]
    host_key: Option<String>,
}

#[derive(Args)]
pub struct ScheduleEdit {
    name: String,
    #[arg(long)]
    script: Option<PathBuf>,
    #[arg(long)]
    cron: Option<String>,
    #[arg(long, conflicts_with = "local_time")]
    timezone: Option<String>,
    /// Volta a usar o fuso da máquina
    #[arg(long)]
    local_time: bool,
    #[command(flatten)]
    targets: TargetArgs,
    #[arg(long)]
    max_parallel: Option<u32>,
    /// Define uma variável
    #[arg(long = "var", value_name = "NOME=VALOR")]
    vars: Vec<String>,
    /// Remove uma variável
    #[arg(long = "unset-var", value_name = "NOME")]
    unset_vars: Vec<String>,
    #[arg(long)]
    description: Option<String>,
    #[arg(long)]
    timeout: Option<u64>,
    #[arg(long)]
    connect_timeout: Option<u64>,
    #[arg(long, value_parser = pongate_schedule::HOST_KEY_MODES)]
    host_key: Option<String>,
}

/// Caminho absoluto de um script que existe e é válido.
fn script_path(path: &Path) -> anyhow::Result<String> {
    let absolute = std::fs::canonicalize(path)
        .with_context(|| format!("não achei o script {}", path.display()))?;
    let source = std::fs::read_to_string(&absolute)
        .with_context(|| format!("não consegui ler {}", absolute.display()))?;
    pongate_script::parse(&source).map_err(|e| {
        anyhow::anyhow!("{}:{}:{}: {}", path.display(), e.line, e.column, e.message)
    })?;
    // No Windows o canonicalize devolve \\?\C:\..., que é feio de mostrar.
    let text = absolute.display().to_string();
    Ok(text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned())
}

/// Tipo e grupo escritos errado viram erro na hora de cadastrar, não uma
/// rodada vazia às 3 da manhã.
async fn check_targets(inventory: &Inventory, selector: &Selector) -> anyhow::Result<()> {
    for kind in selector.kinds.iter().filter(|k| !k.contains('*')) {
        inventory.kind(kind).await?;
    }
    for group in selector.groups.iter().filter(|g| !g.contains('*')) {
        inventory.group(group).await?;
    }
    for device in selector.devices.iter().filter(|d| !d.contains('*')) {
        inventory.device(device).await?;
    }
    Ok(())
}

async fn open_schedules(store: &StoreArgs) -> anyhow::Result<Schedules> {
    let url = store.db_url()?;
    Schedules::connect(&url).await.with_context(|| {
        format!(
            "não consegui abrir o banco {}",
            pongate_store::redact_url(&url)
        )
    })
}

fn when(ms: i64) -> String {
    chrono::DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn local(t: chrono::DateTime<Utc>) -> String {
    t.with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

pub async fn schedule(command: ScheduleCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let schedules = open_schedules(store).await?;
    match command {
        ScheduleCommand::Add(args) => {
            let inventory = store.open().await?;
            if !args.targets.given() {
                bail!(
                    "diga em quais equipamentos rodar: --kind, --platform, --group, --tag, --device ou --all"
                );
            }
            let selector = args.targets.selector();
            check_targets(&inventory, &selector).await?;
            let mut schedule = Schedule::new(
                &args.name,
                script_path(&args.script)?,
                args.cron.trim(),
                selector,
            );
            schedule.timezone = args.timezone;
            schedule.max_parallel = args.max_parallel;
            schedule.vars = parse_vars(&args.vars)?.into_iter().collect();
            schedule.description = args.description.filter(|d| !d.is_empty());
            schedule.enabled = !args.disabled;
            schedule.timeout = args.timeout;
            schedule.connect_timeout = args.connect_timeout;
            schedule.host_key = args.host_key;
            schedules.add(&schedule).await?;
            let matched = inventory.select(&schedule.targets).await?;
            println!(
                "agendamento {} criado: {} equipamento(s) hoje, próximo disparo {}",
                schedule.name,
                matched.len(),
                schedule
                    .next_after(Utc::now())
                    .map(local)
                    .unwrap_or_else(|_| "-".to_owned())
            );
        }
        ScheduleCommand::Edit(args) => {
            let mut schedule = schedules.get(&args.name).await?;
            if let Some(script) = &args.script {
                schedule.script = script_path(script)?;
            }
            if let Some(cron) = args.cron {
                schedule.cron = cron.trim().to_owned();
            }
            if args.local_time {
                schedule.timezone = None;
            } else if args.timezone.is_some() {
                schedule.timezone = args.timezone;
            }
            if args.targets.given() {
                let selector = args.targets.selector();
                check_targets(&store.open().await?, &selector).await?;
                schedule.targets = selector;
            }
            if let Some(n) = args.max_parallel {
                schedule.max_parallel = n;
            }
            schedule.vars.extend(parse_vars(&args.vars)?);
            for name in &args.unset_vars {
                schedule.vars.remove(name);
            }
            if let Some(d) = args.description {
                schedule.description = Some(d).filter(|d| !d.is_empty());
            }
            if args.timeout.is_some() {
                schedule.timeout = args.timeout;
            }
            if args.connect_timeout.is_some() {
                schedule.connect_timeout = args.connect_timeout;
            }
            if args.host_key.is_some() {
                schedule.host_key = args.host_key;
            }
            schedules.save(&schedule).await?;
            println!("agendamento {} alterado", schedule.name);
        }
        ScheduleCommand::Enable { name } => {
            let mut schedule = schedules.get(&name).await?;
            schedule.enabled = true;
            schedules.save(&schedule).await?;
            println!(
                "agendamento {name} ligado; próximo disparo {}",
                schedule
                    .next_after(Utc::now())
                    .map(local)
                    .unwrap_or_else(|_| "-".to_owned())
            );
        }
        ScheduleCommand::Disable { name } => {
            let mut schedule = schedules.get(&name).await?;
            schedule.enabled = false;
            schedules.save(&schedule).await?;
            println!("agendamento {name} desligado");
        }
        ScheduleCommand::Remove { name } => {
            schedules.remove(&name).await?;
            println!("agendamento {name} removido");
        }
        ScheduleCommand::List { json } => {
            let list = schedules.list().await?;
            let now = Utc::now();
            if json {
                let value: Vec<Value> = list
                    .iter()
                    .map(|s| {
                        let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
                        if let Ok(next) = s.next_after(now) {
                            v["next_run"] = Value::String(next.to_rfc3339());
                        }
                        v
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else if list.is_empty() {
                eprintln!("nenhum agendamento");
            } else {
                let rows = list
                    .iter()
                    .map(|s| {
                        let next = if s.enabled {
                            s.next_after(now).map(local).unwrap_or_else(|_| "-".into())
                        } else {
                            "desligado".to_owned()
                        };
                        let last = s
                            .last_run
                            .as_ref()
                            .map(|l| format!("{} ({}/{} ok)", when(l.started_at_ms), l.ok, l.total))
                            .unwrap_or_else(|| "-".to_owned());
                        vec![
                            s.name.clone(),
                            s.cron.clone(),
                            s.targets.to_string(),
                            s.max_parallel.to_string(),
                            next,
                            last,
                        ]
                    })
                    .collect();
                crate::inventory::table(
                    &[
                        "NOME",
                        "CRON",
                        "ALVOS",
                        "PARALELO",
                        "PRÓXIMO",
                        "ÚLTIMA RODADA",
                    ],
                    rows,
                );
            }
        }
        ScheduleCommand::Show { name, json } => {
            let schedule = schedules.get(&name).await?;
            let inventory = store.open().await?;
            let matched = inventory.select(&schedule.targets).await?;
            let upcoming = if schedule.enabled {
                schedule.upcoming(Utc::now(), 5).unwrap_or_default()
            } else {
                Vec::new()
            };
            if json {
                let mut value = serde_json::to_value(&schedule)?;
                value["devices"] = serde_json::json!(matched);
                value["upcoming"] =
                    serde_json::json!(upcoming.iter().map(|t| t.to_rfc3339()).collect::<Vec<_>>());
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!("nome:          {}", schedule.name);
                if let Some(d) = &schedule.description {
                    println!("descrição:     {d}");
                }
                println!("script:        {}", schedule.script);
                println!(
                    "cron:          {}{}",
                    schedule.cron,
                    schedule
                        .timezone
                        .as_deref()
                        .map(|tz| format!(" ({tz})"))
                        .unwrap_or_default()
                );
                println!(
                    "situação:      {}",
                    if schedule.enabled {
                        "ligado"
                    } else {
                        "desligado"
                    }
                );
                println!("alvos:         {}", schedule.targets);
                println!("paralelo:      {}", schedule.max_parallel);
                if !schedule.vars.is_empty() {
                    let vars: Vec<String> = schedule
                        .vars
                        .iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect();
                    println!("variáveis:     {}", vars.join(", "));
                }
                if let Some(last) = &schedule.last_run {
                    println!(
                        "última rodada: {} em {:.1}s: {} ok, {} falha(s) de {} (rodada {})",
                        when(last.started_at_ms),
                        last.duration_ms as f64 / 1000.0,
                        last.ok,
                        last.failed,
                        last.total,
                        last.batch
                    );
                }
                if !upcoming.is_empty() {
                    println!("próximos:");
                    for t in &upcoming {
                        println!("  {}", local(*t));
                    }
                }
                println!("equipamentos agora ({}):", matched.len());
                for name in &matched {
                    println!("  {name}");
                }
            }
        }
        ScheduleCommand::RunNow {
            name,
            dry_run,
            progress,
            json,
        } => {
            let schedule = schedules.get(&name).await?;
            if dry_run {
                let matched = store.open().await?.select(&schedule.targets).await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&matched)?);
                } else {
                    println!(
                        "{} equipamento(s), {} por vez:",
                        matched.len(),
                        schedule.max_parallel
                    );
                    for name in &matched {
                        println!("  {name}");
                    }
                }
                return Ok(ExitCode::SUCCESS);
            }
            let report = run_batch(schedule, store, &schedules, progress, None).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            return Ok(if report.failed == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        ScheduleCommand::Daemon {
            progress,
            max_rounds,
        } => {
            daemon(store, progress, max_rounds).await?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- rodada ----------------------------------------------------------------

/// Resultado de um equipamento na rodada.
#[derive(Debug, Serialize)]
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
#[derive(Debug, Serialize)]
pub struct BatchReport {
    pub schedule: String,
    pub batch: String,
    pub started_at: String,
    pub duration_ms: u64,
    pub max_parallel: u32,
    pub total: u32,
    pub ok: u32,
    pub failed: u32,
    pub devices: Vec<DeviceResult>,
}

/// Uma trava por equipamento, compartilhada entre as rodadas do daemon:
/// dois agendamentos nunca mexem no mesmo equipamento ao mesmo tempo.
#[derive(Clone, Default)]
pub struct DeviceLocks(Arc<Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>>);

impl DeviceLocks {
    fn lock_for(&self, device: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(device.to_owned()).or_default().clone()
    }
}

/// Tudo o que os equipamentos de uma rodada compartilham.
struct Batch<'a> {
    schedule: &'a Schedule,
    script: Script,
    script_info: ScriptInfo,
    inventory: Inventory,
    vault: Vault,
    history: Option<History>,
    engine: Engine,
    platforms: BTreeSet<String>,
    batch_id: String,
    progress: bool,
    locks: Option<DeviceLocks>,
}

/// Roda o agendamento agora em todos os equipamentos que casam, no máximo
/// `max_parallel` por vez, grava cada execução no histórico (origem
/// `schedule`) e o resumo no agendamento.
pub async fn run_batch(
    schedule: Schedule,
    store: &StoreArgs,
    schedules: &Schedules,
    progress: bool,
    locks: Option<DeviceLocks>,
) -> anyhow::Result<BatchReport> {
    let started_ms = time::now_ms();
    let batch_id = pongate_history::new_id(started_ms);
    let source = std::fs::read_to_string(&schedule.script)
        .with_context(|| format!("{}: não consegui ler {}", schedule.name, schedule.script))?;
    let script = pongate_script::parse(&source).map_err(|e| {
        anyhow::anyhow!(
            "{}: {}:{}:{}: {}",
            schedule.name,
            schedule.script,
            e.line,
            e.column,
            e.message
        )
    })?;
    let inventory = store.open().await?;
    let devices = inventory.select(&schedule.targets).await?;
    let vault = store.vault()?;
    let history = match store.db_url() {
        Ok(url) => match History::connect(&url).await {
            Ok(h) => Some(h),
            Err(err) => {
                eprintln!("aviso: a rodada não será gravada no histórico: {err}");
                None
            }
        },
        Err(_) => None,
    };
    let drivers = load_drivers(None)?;
    let platforms = drivers.names().map(str::to_owned).collect();
    let engine = build_engine(
        drivers,
        schedule.timeout.unwrap_or(30),
        schedule.connect_timeout.unwrap_or(15),
        match schedule.host_key.as_deref() {
            Some("strict") => HostKeyPolicy::Strict { known_hosts: None },
            Some("accept-any") => HostKeyPolicy::AcceptAny,
            _ => HostKeyPolicy::AcceptNew { known_hosts: None },
        },
    );
    let script_info = ScriptInfo {
        name: Path::new(&schedule.script)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| schedule.script.clone()),
        path: Some(schedule.script.clone()),
        source,
    };
    eprintln!(
        "rodada {} de {}: {} equipamento(s), até {} por vez",
        batch_id,
        schedule.name,
        devices.len(),
        schedule.max_parallel
    );
    let batch = Batch {
        schedule: &schedule,
        script,
        script_info,
        inventory,
        vault,
        history,
        engine,
        platforms,
        batch_id: batch_id.clone(),
        progress,
        locks,
    };
    let mut results = run_bounded(devices, schedule.max_parallel as usize, |name| {
        run_device(&batch, name)
    })
    .await;
    results.sort_by(|a, b| a.device.cmp(&b.device));

    let duration_ms = u64::try_from(time::now_ms() - started_ms).unwrap_or(0);
    let ok = results.iter().filter(|r| r.status == "ok").count() as u32;
    let total = results.len() as u32;
    let report = BatchReport {
        schedule: schedule.name.clone(),
        batch: batch_id.clone(),
        started_at: time::rfc3339(started_ms),
        duration_ms,
        max_parallel: schedule.max_parallel,
        total,
        ok,
        failed: total - ok,
        devices: results,
    };
    eprintln!(
        "rodada {} de {}: {} ok, {} falha(s) de {} em {:.1}s",
        batch_id,
        schedule.name,
        report.ok,
        report.failed,
        report.total,
        duration_ms as f64 / 1000.0
    );
    let last = LastRun {
        batch: batch_id,
        started_at: report.started_at.clone(),
        started_at_ms: started_ms,
        duration_ms,
        total,
        ok,
        failed: report.failed,
    };
    if let Err(err) = schedules.record_last_run(&schedule.name, last).await {
        eprintln!("aviso: não consegui gravar o resumo no agendamento: {err}");
    }
    Ok(report)
}

/// Um equipamento da rodada. Erro de um equipamento vira resultado
/// `failed`, nunca para os outros.
async fn run_device(batch: &Batch<'_>, name: String) -> DeviceResult {
    let started = std::time::Instant::now();
    let lock = batch.locks.as_ref().map(|l| l.lock_for(&name));
    let _guard = match &lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    let fail = |error: String, history_id: Option<String>| {
        eprintln!("[{name}] falhou: {error}");
        DeviceResult {
            device: name.clone(),
            status: "failed",
            error: Some(error),
            history_id,
            duration_ms: started.elapsed().as_millis() as u64,
        }
    };
    let resolved = match batch.inventory.resolve(&batch.vault, &name).await {
        Ok(r) => r,
        Err(err) => return fail(err.to_string(), None),
    };
    if !batch.platforms.contains(&resolved.device.platform) {
        return fail(
            format!("plataforma desconhecida `{}`", resolved.device.platform),
            None,
        );
    }
    let input = RunInput {
        device: resolved.device,
        credential: resolved.credential,
        credentials: resolved.protocol_credentials,
        vars: batch.schedule.vars.clone().into_iter().collect(),
    };
    let origin = Origin {
        trigger: Trigger::Schedule,
        trigger_name: Some(batch.schedule.name.clone()),
        batch: Some(batch.batch_id.clone()),
        ..Origin::manual()
    };
    let mut run = Run::start(batch.script_info.clone(), &input, origin);
    if let Some(history) = &batch.history
        && let Err(err) = history.begin(&run).await
    {
        eprintln!("[{name}] aviso: não consegui gravar no histórico: {err}");
    }
    eprintln!("[{name}] começou");
    let prefix = format!("[{name}] ");
    let result = batch
        .engine
        .run(&batch.script, &input, |event| {
            if batch.progress {
                let mut err = std::io::stderr().lock();
                write_event(&mut err, &event, &prefix);
                let _ = err.flush();
            }
            run.record(&event);
        })
        .await;
    run.finish(&result);
    let history_id = match &batch.history {
        Some(history) => match history.save(&run).await {
            Ok(()) => Some(run.id.clone()),
            Err(err) => {
                eprintln!("[{name}] aviso: não consegui gravar no histórico: {err}");
                None
            }
        },
        None => None,
    };
    match result {
        Ok(report) if report.all_ok() => {
            eprintln!("[{name}] ok em {:.1}s", started.elapsed().as_secs_f64());
            DeviceResult {
                device: name,
                status: "ok",
                error: None,
                history_id,
                duration_ms: started.elapsed().as_millis() as u64,
            }
        }
        Ok(_) => fail("um ou mais blocos falharam".to_owned(), history_id),
        Err(err) => fail(err.to_string(), history_id),
    }
}

// ---- daemon ----------------------------------------------------------------

/// Dispara os agendamentos no horário. Relê a lista a cada volta (no
/// máximo a cada 30 s), então `schedule add/edit` vale sem reiniciar. Um
/// agendamento que ainda está rodando não começa de novo (a vez é pulada).
async fn daemon(store: &StoreArgs, progress: bool, max_rounds: Option<u32>) -> anyhow::Result<()> {
    let store = store.clone();
    let locks = DeviceLocks::default();
    let running: Arc<Mutex<BTreeSet<String>>> = Arc::default();
    let mut tasks = tokio::task::JoinSet::new();
    let mut rounds = 0u32;
    let mut last_check = Utc::now();
    eprintln!("agendador iniciado (Ctrl+C para parar)");
    loop {
        let schedules = open_schedules(&store).await?;
        let list = schedules.list().await?;
        let now = Utc::now();
        for (name, at) in due(&list, last_check, now) {
            let Some(schedule) = list.iter().find(|s| s.name == name).cloned() else {
                continue;
            };
            {
                let mut set = running.lock().unwrap_or_else(|e| e.into_inner());
                if !set.insert(name.clone()) {
                    eprintln!(
                        "{name}: a rodada anterior ainda não terminou; pulando o disparo de {}",
                        local(at)
                    );
                    continue;
                }
            }
            let store = store.clone();
            let locks = locks.clone();
            let running = running.clone();
            tasks.spawn(async move {
                let result = match open_schedules(&store).await {
                    Ok(schedules) => {
                        run_batch(schedule, &store, &schedules, progress, Some(locks)).await
                    }
                    Err(err) => Err(err),
                };
                if let Err(err) = &result {
                    eprintln!("erro: {err:#}");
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
            return Ok(());
        }
        // Dorme até o próximo disparo (no máximo 30 s, para pegar edições).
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
            _ = tokio::signal::ctrl_c() => {
                eprintln!("parando: esperando {} rodada(s) em andamento", tasks.len());
                while tasks.join_next().await.is_some() {}
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_targets_everything() {
        let t = TargetArgs {
            all: true,
            ..TargetArgs::default()
        };
        assert!(t.given());
        assert_eq!(t.selector().devices, vec!["*"]);
        assert!(!TargetArgs::default().given());
    }
}
