//! CLI do pongate.

mod adapter;
mod apikey;
mod catalog;
mod context;
mod history;
mod inventory;
mod rollback;
mod run;
mod schedule;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "pongate", version, about = "Automação de equipamentos de rede")]
struct Cli {
    /// Mostra logs de depuração (repita para mais detalhes: -vv)
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,

    #[command(flatten)]
    store: context::StoreArgs,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Verifica a sintaxe de um ou mais scripts .pg
    Validate {
        /// Arquivos de script
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Mostra a árvore do script analisado
        #[arg(long)]
        tree: bool,
    },
    /// Executa um script .pg em um equipamento
    Run(Box<run::RunArgs>),
    /// Equipamentos do inventário
    #[command(subcommand)]
    Device(inventory::DeviceCommand),
    /// Grupos de equipamentos (herdam credencial e variáveis)
    #[command(subcommand)]
    Group(inventory::GroupCommand),
    /// Tipos de dispositivo (roteador, switch, OLT ...)
    #[command(subcommand)]
    Kind(inventory::KindCommand),
    /// Credenciais cifradas no cofre
    #[command(subcommand)]
    Credential(inventory::CredentialCommand),
    /// Chave mestra do cofre
    #[command(subcommand)]
    Vault(inventory::VaultCommand),
    /// Import/export do inventário em YAML
    #[command(subcommand)]
    Inventory(inventory::InventoryCommand),
    /// Agendamentos: script + equipamentos (por tipo, plataforma, grupo,
    /// tag) + cron, com no máximo N equipamentos por vez
    #[command(subcommand)]
    Schedule(schedule::ScheduleCommand),
    /// Chaves de acesso à API do pongated (escopo read, run ou admin)
    #[command(subcommand)]
    Apikey(apikey::ApiKeyCommand),
    /// Histórico de execuções gravado no banco
    #[command(subcommand)]
    History(history::HistoryCommand),
    /// Devolve um equipamento à configuração guardada no backup de uma
    /// execução (mostra o diff antes)
    Rollback(Box<rollback::RollbackArgs>),
    /// Adapters: tags de script e drivers extras em WebAssembly, isolados
    #[command(subcommand)]
    Adapter(adapter::AdapterCommand),
    /// Bancos de dados compilados neste binário
    Databases,
    /// Lista os drivers de fabricante disponíveis
    Drivers {
        /// Diretório com drivers próprios em TOML
        #[arg(long, value_name = "DIR")]
        drivers_dir: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logs(cli.verbose);
    match dispatch(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("erro: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(cli: Cli) -> anyhow::Result<ExitCode> {
    match cli.command {
        Command::Validate { files, tree } => validate(&files, tree),
        Command::Run(args) => block_on(run::run(*args, &cli.store)),
        Command::Device(c) => block_on(inventory::device(c, &cli.store)),
        Command::Group(c) => block_on(inventory::group(c, &cli.store)),
        Command::Kind(c) => block_on(inventory::kind(c, &cli.store)),
        Command::Credential(c) => block_on(inventory::credential(c, &cli.store)),
        Command::Vault(c) => block_on(inventory::vault(c, &cli.store)),
        Command::Inventory(c) => block_on(inventory::inventory(c, &cli.store)),
        Command::Schedule(c) => block_on(schedule::schedule(c, &cli.store)),
        Command::Apikey(c) => block_on(apikey::apikey(c, &cli.store)),
        Command::History(c) => block_on(history::history(c, &cli.store)),
        Command::Rollback(args) => block_on(rollback::rollback(*args, &cli.store)),
        Command::Adapter(c) => adapter::adapter(c, &cli.store),
        Command::Databases => {
            for name in pongate_store::backends() {
                println!("{name}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Drivers { drivers_dir } => {
            let adapters = cli.store.adapters()?;
            let drivers = run::load_drivers(drivers_dir.as_deref(), &adapters)?;
            for name in drivers.names() {
                let description = drivers.get(name).map(|d| d.description.clone());
                println!("{name:<16} {}", description.unwrap_or_default());
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn block_on(
    future: impl std::future::Future<Output = anyhow::Result<ExitCode>>,
) -> anyhow::Result<ExitCode> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("não consegui iniciar o runtime")?;
    runtime.block_on(future)
}

fn init_logs(verbose: u8) {
    let level = match verbose {
        0 => tracing::Level::WARN,
        1 => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}

fn validate(files: &[PathBuf], tree: bool) -> anyhow::Result<ExitCode> {
    let mut failed = false;
    for path in files {
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("não consegui ler {}", path.display()))?;
        match pongate_script::parse(&source) {
            Ok(script) => {
                let blocks = script.blocks();
                println!(
                    "ok  {} ({} nós, {} blocos)",
                    path.display(),
                    script.nodes.len(),
                    blocks.len()
                );
                if tree {
                    println!("{script:#?}");
                }
            }
            Err(err) => {
                failed = true;
                eprintln!(
                    "erro {}:{}:{}: {}",
                    path.display(),
                    err.line,
                    err.column,
                    err.message
                );
            }
        }
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
