//! `pongated`: serve a API REST do pongate e roda o agendador no mesmo
//! processo, com a mesma trava por equipamento (API e cron nunca mexem no
//! mesmo equipamento ao mesmo tempo).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, bail};
use clap::Parser;
use pongate_api::AppState;
use pongate_auth::ApiKeys;
use pongate_history::History;
use pongate_inventory::{Inventory, MasterKey, Vault};
use pongate_runner::{BatchReport, DeviceLocks, DeviceResult, Observer, Services, config};
use pongate_schedule::Schedules;

/// Pongate daemon: REST API and scheduler.
#[derive(Parser)]
#[command(name = "pongated", version, about)]
struct Args {
    /// API address and port. Use 0.0.0.0:8080 to accept remote connections,
    /// preferably behind a proxy with TLS
    #[arg(long, env = "PONGATE_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,

    /// Database: SQLite file path or a `sqlite://`, `postgres://`, `mysql://`,
    /// or `mongodb://` URL. Same default as the CLI
    #[arg(long, env = "PONGATE_DB", hide_env_values = true)]
    db: Option<String>,

    /// Master key file (PONGATE_MASTER_KEY takes precedence)
    #[arg(long, env = "PONGATE_MASTER_KEY_FILE", value_name = "FILE")]
    master_key_file: Option<PathBuf>,

    /// Directory for .pg scripts managed by the API and used by the scheduler
    #[arg(long, env = "PONGATE_SCRIPTS_DIR", value_name = "DIR")]
    scripts_dir: Option<PathBuf>,

    /// Directory containing custom TOML drivers
    #[arg(long, value_name = "DIR")]
    drivers_dir: Option<PathBuf>,

    /// Installed adapter directory (enabled adapters load at startup).
    /// Same default as the CLI
    #[arg(long, env = "PONGATE_ADAPTERS_DIR", value_name = "DIR")]
    adapters_dir: Option<PathBuf>,

    /// Maximum concurrent native workers per adapter (1-64)
    #[arg(long, env = "PONGATE_ADAPTER_WORKERS", default_value_t = 4, value_parser = parse_worker_count)]
    adapter_workers: usize,

    /// known_hosts file for SSH and NETCONF connections. Defaults to
    /// ~/.ssh/known_hosts for the service user
    #[arg(long, env = "PONGATE_KNOWN_HOSTS", value_name = "FILE")]
    known_hosts: Option<PathBuf>,

    /// Serve only the API, for deployments with a separate scheduler process
    #[arg(long)]
    no_scheduler: bool,

    /// Increase log verbosity (-v, -vv)
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
}

fn parse_worker_count(value: &str) -> Result<usize, String> {
    let workers = value
        .parse::<usize>()
        .map_err(|_| "worker count must be an integer".to_owned())?;
    if (1..=64).contains(&workers) {
        Ok(workers)
    } else {
        Err("worker count must be between 1 and 64".to_owned())
    }
}

/// Loga as rodadas do agendador.
struct LogObserver;

impl Observer for LogObserver {
    fn batch_started(&self, batch: &str, name: &str, devices: usize, max_parallel: u32) {
        tracing::info!(
            "Batch {batch} for {name}: {devices} device(s), up to {max_parallel} at a time"
        );
    }

    fn device_finished(&self, result: &DeviceResult) {
        match &result.error {
            None => tracing::info!("[{}] ok in {} ms", result.device, result.duration_ms),
            Some(error) => tracing::warn!("[{}] failed: {error}", result.device),
        }
    }

    fn batch_finished(&self, report: &BatchReport) {
        tracing::info!(
            "Batch {} for {}: {} succeeded, {} failed, {} total",
            report.batch,
            report.name,
            report.ok,
            report.failed,
            report.total
        );
    }

    fn warn(&self, message: &str) {
        tracing::warn!("{message}");
    }

    fn info(&self, message: &str) {
        tracing::info!("{message}");
    }
}

fn master_key(args: &Args) -> anyhow::Result<MasterKey> {
    if let Some(key) = config::env_key().context("PONGATE_MASTER_KEY")? {
        return Ok(key);
    }
    let path = match &args.master_key_file {
        Some(path) => path.clone(),
        None => config::default_key_path()
            .context("configuration directory not found. Set --master-key-file")?,
    };
    if !path.exists() {
        bail!(
            "master key not found at {} (run `pongate vault init` or set PONGATE_MASTER_KEY)",
            path.display()
        );
    }
    MasterKey::load(&path).with_context(|| format!("could not read master key {}", path.display()))
}

async fn serve(args: Args) -> anyhow::Result<()> {
    let url = match &args.db {
        Some(db) => db.clone(),
        None => {
            config::default_db_url().context("data directory not found. Set --db or PONGATE_DB")?
        }
    };
    let redacted = pongate_store::redact_url(&url);
    let open_error = || format!("could not open database {redacted}");
    // Uma conexão (um pool) para inventário, histórico, agendamentos e
    // chaves.
    let store = pongate_store::connect_shared(&url)
        .await
        .with_context(open_error)?;
    let inventory = Inventory::from_store(Box::new(store.clone()));
    let vault = Vault::new(&master_key(&args)?);
    inventory
        .verify_key(&vault)
        .await
        .context("master key does not match the vault in this database")?;
    let history = History::new(Box::new(store.clone()));
    // Execuções da API desta máquina que ficaram abertas (o processo caiu
    // ou foi morto) são fechadas como interrompidas.
    let machine = pongate_history::Origin::manual().machine;
    match history
        .close_orphans(
            pongate_history::Trigger::Api,
            machine.as_deref(),
            pongate_history::time::now_ms(),
        )
        .await
    {
        Ok(0) => {}
        Ok(n) => tracing::warn!("Marked {n} API run(s) from the previous process as interrupted"),
        Err(err) => tracing::warn!("could not check unfinished runs: {err}"),
    }
    let schedules = Schedules::new(Box::new(store.clone()));
    let keys = ApiKeys::new(Box::new(store));
    let scripts_dir = match args.scripts_dir {
        Some(dir) => dir,
        None => {
            config::default_scripts_dir().context("data directory not found. Set --scripts-dir")?
        }
    };
    std::fs::create_dir_all(&scripts_dir)
        .with_context(|| format!("could not create {}", scripts_dir.display()))?;
    let adapters_dir = match &args.adapters_dir {
        Some(dir) => dir.clone(),
        None => config::default_adapters_dir()
            .context("data directory not found. Set --adapters-dir")?,
    };
    let adapters = pongate_runner::load_adapters_with_workers(&adapters_dir, args.adapter_workers)
        .with_context(|| format!("could not load adapters from {}", adapters_dir.display()))?;
    for (name, version) in adapters.names() {
        tracing::info!("loaded adapter {name} {version}");
    }
    let services = Arc::new(Services {
        inventory,
        vault,
        history: Some(history),
        schedules,
        drivers_dir: args.drivers_dir,
        known_hosts: args.known_hosts,
        adapters: Arc::new(adapters),
    });
    let locks = DeviceLocks::default();
    let state = AppState::new(services.clone(), keys, scripts_dir.clone(), locks.clone());
    let app = pongate_api::router(state.clone());

    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("could not listen on {}", args.listen))?;
    let address = listener.local_addr().context("local address")?;
    // Linha fixa: scripts e testes leem a porta daqui.
    println!("pongated listening on http://{address}/api/v1");
    tracing::info!("database {redacted}, scripts in {}", scripts_dir.display());

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let wait_stop = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|stop| *stop).await;
    };
    let scheduler = if args.no_scheduler {
        tracing::info!("scheduler disabled (--no-scheduler)");
        None
    } else {
        tracing::info!("scheduler enabled");
        Some(tokio::spawn(pongate_runner::scheduler(
            services,
            Arc::new(LogObserver),
            locks,
            None,
            wait_stop(stop_rx.clone()),
        )))
    };
    let server = axum::serve(listener, app).with_graceful_shutdown(wait_stop(stop_rx));
    let signal = async move {
        stop_signal().await;
        eprintln!("stopping: waiting for active batches to finish");
        let _ = stop_tx.send(true);
    };
    tokio::spawn(signal);
    server.await.context("HTTP server")?;
    // Rodadas disparadas pela API (com ou sem `wait`) vão até o fim.
    state.wait_runs().await;
    if let Some(task) = scheduler {
        task.await.context("scheduler")??;
    }
    eprintln!("stopped");
    Ok(())
}

/// Ctrl+C em qualquer sistema; no Unix também SIGTERM, que é o que o
/// systemd, o Docker e o `kill` mandam.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(err) => {
                tracing::warn!("could not listen for SIGTERM: {err}");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    let level = match args.verbose {
        0 => tracing::Level::INFO,
        1 => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("error: could not start the runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
