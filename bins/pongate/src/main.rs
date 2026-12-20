//! CLI do pongate.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "pongate", version, about = "Automação de equipamentos de rede")]
struct Cli {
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
}

fn main() -> anyhow::Result<ExitCode> {
    let cli = Cli::parse();
    match cli.command {
        Command::Validate { files, tree } => validate(&files, tree),
    }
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
