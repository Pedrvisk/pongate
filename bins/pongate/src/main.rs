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
#[command(name = "pongate", version, about = "Network device automation")]
struct Cli {
    /// Show debug logs (repeat for more detail: -vv)
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,

    #[command(flatten)]
    store: context::StoreArgs,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check the syntax of one or more .pg scripts
    Validate {
        /// Script files
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Show the parsed script tree
        #[arg(long)]
        tree: bool,
    },
    /// Run a .pg script on a device
    Run(Box<run::RunArgs>),
    /// Inventory devices
    #[command(subcommand)]
    Device(inventory::DeviceCommand),
    /// Device groups (members inherit credentials and variables)
    #[command(subcommand)]
    Group(inventory::GroupCommand),
    /// Device kinds (router, switch, OLT, etc.)
    #[command(subcommand)]
    Kind(inventory::KindCommand),
    /// Credentials encrypted in the vault
    #[command(subcommand)]
    Credential(inventory::CredentialCommand),
    /// Vault master key
    #[command(subcommand)]
    Vault(inventory::VaultCommand),
    /// Import or export inventory as YAML
    #[command(subcommand)]
    Inventory(inventory::InventoryCommand),
    /// Schedule scripts with cron for devices filtered by kind, platform,
    /// group, or tag, with a limit on concurrent devices
    #[command(subcommand)]
    Schedule(schedule::ScheduleCommand),
    /// API keys for pongated (read, run, or admin scope)
    #[command(subcommand)]
    Apikey(apikey::ApiKeyCommand),
    /// Execution history stored in the database
    #[command(subcommand)]
    History(history::HistoryCommand),
    /// Restore a device configuration from a run backup (show the diff first)
    Rollback(Box<rollback::RollbackArgs>),
    /// Manage adapters that add script tags or device drivers
    Adapter {
        // Stop Clap from propagating the inventory --db into permission subcommands.
        #[arg(long, hide = true)]
        db: Option<String>,
        #[command(subcommand)]
        command: adapter::AdapterCommand,
    },
    /// List database backends built into this binary
    Databases,
    /// List available drivers
    Drivers {
        /// Directory containing custom TOML drivers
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
            eprintln!("error: {err:#}");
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
        Command::Adapter { command, .. } => adapter::adapter(command, &cli.store),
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
        .context("could not start the runtime")?;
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
            .with_context(|| format!("could not read {}", path.display()))?;
        match pongate_script::parse(&source) {
            Ok(script) => {
                let blocks = script.blocks();
                println!(
                    "ok  {} ({} nodes, {} blocks)",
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
                    "error {}:{}:{}: {}",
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
