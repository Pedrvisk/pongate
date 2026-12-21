//! `pongate schedule`: agendamentos (script + equipamentos + cron) e o
//! laço que dispara cada um no horário.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, bail};
use chrono::Utc;
use clap::{Args, Subcommand};
use pongate_history::{History, Masker};
use pongate_inventory::{Inventory, Selector};
use pongate_runner::{
    BatchReport, DeviceLocks, DeviceResult, Observer, Services, run_schedule, schedule_origin,
};
use pongate_schedule::{DEFAULT_PARALLEL, Schedule, Schedules};
use serde_json::Value;

use crate::context::StoreArgs;
use crate::run::{parse_vars, write_event};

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
        /// known_hosts das conexões. Padrão: ~/.ssh/known_hosts
        #[arg(long, env = "PONGATE_KNOWN_HOSTS", value_name = "ARQUIVO")]
        known_hosts: Option<PathBuf>,
    },
    /// Fica rodando e dispara cada agendamento no horário (Ctrl+C para)
    Daemon {
        /// Mostra o andamento de cada bloco
        #[arg(long)]
        progress: bool,
        /// Sai depois de N rodadas (para testes)
        #[arg(long, hide = true)]
        max_rounds: Option<u32>,
        /// known_hosts das conexões. Padrão: ~/.ssh/known_hosts
        #[arg(long, env = "PONGATE_KNOWN_HOSTS", value_name = "ARQUIVO")]
        known_hosts: Option<PathBuf>,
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
    /// Tempo máximo de cada equipamento na rodada (conexão e todos os
    /// blocos), em segundos. Padrão: sem limite
    #[arg(long, value_name = "SEGUNDOS")]
    device_timeout: Option<u64>,
    /// Guarda a configuração em uso de cada equipamento no histórico antes
    /// do primeiro bloco
    #[arg(long)]
    backup: bool,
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
    /// Tempo máximo de cada equipamento, em segundos (0 tira o limite)
    #[arg(long, value_name = "SEGUNDOS")]
    device_timeout: Option<u64>,
    /// Liga (true) ou desliga (false) o backup antes do primeiro bloco
    #[arg(long, value_name = "true|false")]
    backup: Option<bool>,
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
            schedule.device_timeout = args.device_timeout.filter(|s| *s > 0);
            schedule.backup = args.backup;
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
            if let Some(secs) = args.device_timeout {
                schedule.device_timeout = Some(secs).filter(|s| *s > 0);
            }
            if let Some(backup) = args.backup {
                schedule.backup = backup;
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
                if schedule.backup {
                    println!("backup:        sim (configuração guardada antes do primeiro bloco)");
                }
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
            known_hosts,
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
            let report = run_batch(schedule, store, progress, known_hosts).await?;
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
            known_hosts,
        } => {
            daemon(store, progress, max_rounds, known_hosts).await?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- rodada ----------------------------------------------------------------

/// Andamento no stderr, com o nome do equipamento em cada linha.
pub struct CliObserver {
    pub progress: bool,
}

impl Observer for CliObserver {
    fn batch_started(&self, batch: &str, name: &str, devices: usize, max_parallel: u32) {
        eprintln!("rodada {batch} de {name}: {devices} equipamento(s), até {max_parallel} por vez");
    }

    fn device_started(&self, device: &str) {
        eprintln!("[{device}] começou");
    }

    fn event(&self, device: &str, event: &pongate_engine::Event, masker: &Masker) {
        if self.progress {
            let mut err = std::io::stderr().lock();
            write_event(&mut err, event, &format!("[{device}] "), masker);
            let _ = err.flush();
        }
    }

    fn device_finished(&self, result: &DeviceResult) {
        match &result.error {
            None => eprintln!(
                "[{}] ok em {:.1}s",
                result.device,
                result.duration_ms as f64 / 1000.0
            ),
            Some(error) => eprintln!("[{}] falhou: {error}", result.device),
        }
    }

    fn batch_finished(&self, report: &BatchReport) {
        eprintln!(
            "rodada {} de {}: {} ok, {} falha(s) de {} em {:.1}s",
            report.batch,
            report.name,
            report.ok,
            report.failed,
            report.total,
            report.duration_ms as f64 / 1000.0
        );
    }

    fn warn(&self, message: &str) {
        eprintln!("aviso: {message}");
    }

    fn info(&self, message: &str) {
        eprintln!("{message}");
    }
}

/// Banco, cofre, histórico e agendamentos abertos uma vez.
pub async fn services(store: &StoreArgs, known_hosts: Option<PathBuf>) -> anyhow::Result<Services> {
    let inventory = store.open().await?;
    let vault = store.vault()?;
    let url = store.db_url()?;
    let history = match History::connect(&url).await {
        Ok(h) => Some(h),
        Err(err) => {
            eprintln!("aviso: as execuções não serão gravadas no histórico: {err}");
            None
        }
    };
    Ok(Services {
        inventory,
        vault,
        history,
        schedules: open_schedules(store).await?,
        drivers_dir: None,
        known_hosts,
        adapters: Arc::new(store.adapters()?),
    })
}

/// Roda o agendamento agora (origem `schedule`).
async fn run_batch(
    schedule: Schedule,
    store: &StoreArgs,
    progress: bool,
    known_hosts: Option<PathBuf>,
) -> anyhow::Result<BatchReport> {
    let services = Arc::new(services(store, known_hosts).await?);
    let origin = schedule_origin(&schedule);
    Ok(run_schedule(
        services,
        &schedule,
        origin,
        None,
        Arc::new(CliObserver { progress }),
    )
    .await?)
}

/// `pongate schedule daemon`: o agendador até o Ctrl+C.
async fn daemon(
    store: &StoreArgs,
    progress: bool,
    max_rounds: Option<u32>,
    known_hosts: Option<PathBuf>,
) -> anyhow::Result<()> {
    let services = Arc::new(services(store, known_hosts).await?);
    eprintln!("agendador iniciado (Ctrl+C para parar)");
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
        eprintln!("parando: esperando as rodadas em andamento");
    };
    pongate_runner::scheduler(
        services,
        Arc::new(CliObserver { progress }),
        DeviceLocks::default(),
        max_rounds,
        shutdown,
    )
    .await?;
    Ok(())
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
