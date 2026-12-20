//! CLI do pongate.

mod run;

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
    /// Lista os drivers de fabricante disponíveis
    Drivers {
        /// Diretório com drivers próprios em TOML
        #[arg(long, value_name = "DIR")]
        drivers_dir: Option<PathBuf>,
    },
}

fn main() -> anyhow::Result<ExitCode> {
    let cli = Cli::parse();
    init_logs(cli.verbose);
    match cli.command {
        Command::Validate { files, tree } => validate(&files, tree),
        Command::Run(args) => {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("não consegui iniciar o runtime")?;
            runtime.block_on(run::run(*args))
        }
        Command::Drivers { drivers_dir } => {
            let drivers = run::load_drivers(drivers_dir.as_deref())?;
            for name in drivers.names() {
                let description = drivers.get(name).map(|d| d.description.clone());
                println!("{name:<16} {}", description.unwrap_or_default());
            }
            Ok(ExitCode::SUCCESS)
        }
    }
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
