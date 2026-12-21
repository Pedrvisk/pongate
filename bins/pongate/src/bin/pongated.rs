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

/// Daemon do pongate: API REST + agendador.
#[derive(Parser)]
#[command(name = "pongated", version, about)]
struct Args {
    /// Endereço e porta da API. Use 0.0.0.0:8080 para aceitar de outras
    /// máquinas (de preferência atrás de um proxy com TLS)
    #[arg(long, env = "PONGATE_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,

    /// Banco: caminho SQLite ou URL `sqlite://`, `postgres://`, `mysql://`,
    /// `mongodb://`. Padrão: o mesmo da CLI
    #[arg(long, env = "PONGATE_DB", hide_env_values = true)]
    db: Option<String>,

    /// Arquivo da chave mestra (PONGATE_MASTER_KEY tem prioridade)
    #[arg(long, env = "PONGATE_MASTER_KEY_FILE", value_name = "ARQUIVO")]
    master_key_file: Option<PathBuf>,

    /// Pasta dos scripts .pg que a API lista, grava e usa nos agendamentos
    #[arg(long, env = "PONGATE_SCRIPTS_DIR", value_name = "DIR")]
    scripts_dir: Option<PathBuf>,

    /// Diretório com drivers próprios em TOML
    #[arg(long, value_name = "DIR")]
    drivers_dir: Option<PathBuf>,

    /// Pasta dos adapters instalados (os ligados são carregados ao subir).
    /// Padrão: a mesma da CLI
    #[arg(long, env = "PONGATE_ADAPTERS_DIR", value_name = "DIR")]
    adapters_dir: Option<PathBuf>,

    /// known_hosts usado nas conexões SSH/NETCONF das rodadas. Padrão: o
    /// ~/.ssh/known_hosts do usuário do serviço
    #[arg(long, env = "PONGATE_KNOWN_HOSTS", value_name = "ARQUIVO")]
    known_hosts: Option<PathBuf>,

    /// Só a API, sem disparar agendamentos (para quando outro processo
    /// roda o agendador)
    #[arg(long)]
    no_scheduler: bool,

    /// Mais detalhes no log (-v, -vv)
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
}

/// Loga as rodadas do agendador.
struct LogObserver;

impl Observer for LogObserver {
    fn batch_started(&self, batch: &str, name: &str, devices: usize, max_parallel: u32) {
        tracing::info!(
            "rodada {batch} de {name}: {devices} equipamento(s), até {max_parallel} por vez"
        );
    }

    fn device_finished(&self, result: &DeviceResult) {
        match &result.error {
            None => tracing::info!("[{}] ok em {} ms", result.device, result.duration_ms),
            Some(error) => tracing::warn!("[{}] falhou: {error}", result.device),
        }
    }

    fn batch_finished(&self, report: &BatchReport) {
        tracing::info!(
            "rodada {} de {}: {} ok, {} falha(s) de {}",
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
            .context("não achei a pasta de configuração; informe --master-key-file")?,
    };
    if !path.exists() {
        bail!(
            "chave mestra não encontrada em {} (crie com `pongate vault init` ou defina PONGATE_MASTER_KEY)",
            path.display()
        );
    }
    MasterKey::load(&path)
        .with_context(|| format!("não consegui ler a chave mestra {}", path.display()))
}

async fn serve(args: Args) -> anyhow::Result<()> {
    let url = match &args.db {
        Some(db) => db.clone(),
        None => config::default_db_url()
            .context("não achei a pasta de dados; informe --db ou PONGATE_DB")?,
    };
    let redacted = pongate_store::redact_url(&url);
    let open_error = || format!("não consegui abrir o banco {redacted}");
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
        .context("a chave mestra não confere com o cofre deste banco")?;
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
        Ok(n) => tracing::warn!("{n} execução(ões) da API interrompida(s) na última parada"),
        Err(err) => tracing::warn!("não consegui conferir execuções abertas: {err}"),
    }
    let schedules = Schedules::new(Box::new(store.clone()));
    let keys = ApiKeys::new(Box::new(store));
    let scripts_dir = match args.scripts_dir {
        Some(dir) => dir,
        None => config::default_scripts_dir()
            .context("não achei a pasta de dados; informe --scripts-dir")?,
    };
    std::fs::create_dir_all(&scripts_dir)
        .with_context(|| format!("não consegui criar {}", scripts_dir.display()))?;
    let adapters_dir = match &args.adapters_dir {
        Some(dir) => dir.clone(),
        None => config::default_adapters_dir()
            .context("não achei a pasta de dados; informe --adapters-dir")?,
    };
    let adapters = pongate_runner::load_adapters(&adapters_dir).with_context(|| {
        format!(
            "não consegui carregar os adapters de {}",
            adapters_dir.display()
        )
    })?;
    for (name, version) in adapters.names() {
        tracing::info!("adapter {name} {version} carregado");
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
        .with_context(|| format!("não consegui escutar em {}", args.listen))?;
    let address = listener.local_addr().context("endereço local")?;
    // Linha fixa: scripts e testes leem a porta daqui.
    println!("pongated escutando em http://{address}/api/v1");
    tracing::info!("banco {redacted}; scripts em {}", scripts_dir.display());

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let wait_stop = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|stop| *stop).await;
    };
    let scheduler = if args.no_scheduler {
        tracing::info!("agendador desligado (--no-scheduler)");
        None
    } else {
        tracing::info!("agendador ligado");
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
        eprintln!("parando: esperando as rodadas em andamento");
        let _ = stop_tx.send(true);
    };
    tokio::spawn(signal);
    server.await.context("servidor HTTP")?;
    // Rodadas disparadas pela API (com ou sem `wait`) vão até o fim.
    state.wait_runs().await;
    if let Some(task) = scheduler {
        task.await.context("agendador")??;
    }
    eprintln!("parado");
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
                tracing::warn!("não consegui ouvir o SIGTERM: {err}");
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
            eprintln!("erro: não consegui iniciar o runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("erro: {err:#}");
            ExitCode::FAILURE
        }
    }
}
