//! `pongate rollback`: devolve um equipamento à configuração guardada no
//! backup de uma execução.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::Args;
use pongate_engine::RunInput;
use pongate_history::{History, MASK, Origin, Run, ScriptInfo};
use similar::{ChangeTag, TextDiff};

use crate::context::StoreArgs;
use crate::run::{HostKeyMode, build_engine, host_key_policy, load_drivers, write_event};

#[derive(Args)]
pub struct RollbackArgs {
    /// Execução com o backup: id, o começo dele ou `last`
    id: String,

    /// Qual backup da execução, quando há mais de um (1 = o primeiro, o de
    /// antes de qualquer mudança)
    #[arg(long, default_value_t = 1)]
    index: usize,

    /// Só mostra a diferença entre o backup e a configuração atual, sem
    /// mudar nada
    #[arg(long)]
    diff: bool,

    /// Aplica sem perguntar (obrigatório fora de um terminal)
    #[arg(short, long)]
    yes: bool,

    /// Tempo máximo por comando ou RPC, em segundos
    #[arg(long, default_value_t = 60)]
    timeout: u64,

    /// Tempo máximo para conectar, em segundos
    #[arg(long, default_value_t = 15)]
    connect_timeout: u64,

    /// Verificação da chave do host
    #[arg(long, value_enum, default_value_t = HostKeyMode::AcceptNew)]
    host_key: HostKeyMode,

    /// Arquivo known_hosts. Padrão: ~/.ssh/known_hosts
    #[arg(long, value_name = "ARQUIVO")]
    known_hosts: Option<PathBuf>,

    /// Diretório com drivers próprios em TOML
    #[arg(long, value_name = "DIR")]
    drivers_dir: Option<PathBuf>,
}

pub async fn rollback(args: RollbackArgs, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let url = store.db_url()?;
    let history = History::connect(&url).await.with_context(|| {
        format!(
            "não consegui abrir o banco {}",
            pongate_store::redact_url(&url)
        )
    })?;
    let original = history.get(&args.id).await?;
    let backup = crate::history::pick_backup(&original, args.index)?.clone();
    if backup.truncated {
        bail!(
            "o backup de {} foi cortado (passou de {} bytes) e não serve para restaurar",
            original.id,
            pongate_history::MAX_BACKUP_BYTES
        );
    }

    let inventory = store.open().await?;
    let vault = store.vault()?;
    let resolved = inventory
        .resolve(&vault, &original.device.name)
        .await
        .with_context(|| {
            format!(
                "o equipamento {} precisa estar no inventário para o rollback",
                original.device.name
            )
        })?;
    let adapters = store.adapters()?;
    let drivers = load_drivers(args.drivers_dir.as_deref(), &adapters)?;
    if drivers.get(&resolved.device.platform).is_none() {
        bail!("plataforma desconhecida `{}`", resolved.device.platform);
    }
    let input = RunInput {
        device: resolved.device,
        credential: resolved.credential,
        credentials: resolved.protocol_credentials,
        vars: Default::default(),
        backup: false,
    };
    let host_key = host_key_policy(None, args.host_key, args.known_hosts.clone());
    let engine = build_engine(
        drivers,
        args.timeout,
        args.connect_timeout,
        host_key,
        &adapters,
    );

    let protocol = backup.protocol.as_str();
    let current = engine.fetch_config(&input, protocol).await?;
    let changes = print_diff(&backup.config, &current);
    if changes == 0 {
        println!(
            "{} já está com a configuração do backup de {}; nada a fazer",
            original.device.name, original.id
        );
        return Ok(ExitCode::SUCCESS);
    }
    println!("{changes} linha(s) diferente(s) (- atual, + backup)");
    if args.diff {
        return Ok(ExitCode::SUCCESS);
    }

    if protocol != "netconf" {
        bail!(
            "a restauração automática por {protocol} ainda não existe; o diff acima mostra o que mudou desde o backup"
        );
    }
    if backup.config.contains(MASK) {
        bail!(
            "o backup tem segredos mascarados ({MASK}) e não pode ser aplicado como está; restaure à mão a partir de `pongate history backup {}`",
            original.id
        );
    }
    if !args.yes && !confirm(&original.device.name, &original.id)? {
        println!("nada foi alterado");
        return Ok(ExitCode::FAILURE);
    }

    let script = ScriptInfo {
        name: "rollback".to_owned(),
        path: None,
        source: format!("pongate rollback {} --index {}", original.id, args.index),
    };
    let mut run = Run::start(script, &input, Origin::manual());
    run.rollback_of = Some(original.id.clone());
    if let Err(err) = history.begin(&run).await {
        eprintln!("aviso: restauração não será gravada no histórico: {err}");
    }
    let result = engine
        .restore_config(&input, protocol, &backup.config, |event| {
            write_event(&mut std::io::stdout().lock(), &event, "", &run.masker());
            run.record(&event);
        })
        .await;
    run.finish(&result);
    match history.save(&run).await {
        Ok(()) => eprintln!("histórico: execução {} ({})", run.id, run.status.as_str()),
        Err(err) => eprintln!("aviso: não consegui gravar a restauração no histórico: {err}"),
    }
    match result {
        Ok(_) => {
            println!(
                "{} voltou à configuração do backup de {}",
                original.device.name, original.id
            );
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            eprintln!("erro: {err}");
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Mostra as linhas que mudam (`-` some, `+` volta) e devolve quantas são.
fn print_diff(backup: &str, current: &str) -> usize {
    let diff = TextDiff::from_lines(current, backup);
    let mut changes = 0;
    let mut out = std::io::stdout().lock();
    for group in diff.grouped_ops(2) {
        for op in group {
            for change in diff.iter_changes(&op) {
                let sign = match change.tag() {
                    ChangeTag::Delete => {
                        changes += 1;
                        "-"
                    }
                    ChangeTag::Insert => {
                        changes += 1;
                        "+"
                    }
                    ChangeTag::Equal => " ",
                };
                let _ = write!(out, "{sign} {change}");
                if change.missing_newline() {
                    let _ = writeln!(out);
                }
            }
        }
        let _ = writeln!(out, "---");
    }
    changes
}

fn confirm(device: &str, id: &str) -> anyhow::Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!("fora de um terminal, confirme com --yes");
    }
    print!("Aplicar o backup de {id} em {device}? [s/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "s" | "S" | "sim" | "y" | "yes"))
}
