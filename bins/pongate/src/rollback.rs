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
    /// Run containing the backup: ID, unique prefix, or `last`
    id: String,

    /// Backup to use when the run has multiple backups (1 = the first,
    /// taken before any change)
    #[arg(long, default_value_t = 1)]
    index: usize,

    /// Show the difference between the backup and current configuration without applying it
    #[arg(long)]
    diff: bool,

    /// Apply without prompting (required outside a terminal)
    #[arg(short, long)]
    yes: bool,

    /// Command or RPC timeout in seconds
    #[arg(long, default_value_t = 60)]
    timeout: u64,

    /// Connection timeout in seconds
    #[arg(long, default_value_t = 15)]
    connect_timeout: u64,

    /// Host key verification
    #[arg(long, value_enum, default_value_t = HostKeyMode::AcceptNew)]
    host_key: HostKeyMode,

    /// known_hosts file. Defaults to ~/.ssh/known_hosts
    #[arg(long, value_name = "FILE")]
    known_hosts: Option<PathBuf>,

    /// Directory containing custom TOML drivers
    #[arg(long, value_name = "DIR")]
    drivers_dir: Option<PathBuf>,
}

pub async fn rollback(args: RollbackArgs, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let url = store.db_url()?;
    let history = History::connect(&url).await.with_context(|| {
        format!(
            "could not open database {}",
            pongate_store::redact_url(&url)
        )
    })?;
    let original = history.get(&args.id).await?;
    let backup = crate::history::pick_backup(&original, args.index)?.clone();
    if backup.truncated {
        bail!(
            "backup from run {} exceeded {} bytes and was truncated. It cannot be restored",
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
                "device {} must be in the inventory to roll back",
                original.device.name
            )
        })?;
    let adapters = store.adapters()?;
    let drivers = load_drivers(args.drivers_dir.as_deref(), &adapters)?;
    if drivers.get(&resolved.device.platform).is_none() {
        bail!("unknown platform `{}`", resolved.device.platform);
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
            "{} already matches the backup from run {}. No changes needed",
            original.device.name, original.id
        );
        return Ok(ExitCode::SUCCESS);
    }
    println!("{changes} differing line(s) (- current, + backup)");
    if args.diff {
        return Ok(ExitCode::SUCCESS);
    }

    if protocol != "netconf" {
        bail!(
            "automatic restore over {protocol} is not supported. The diff above shows what changed since the backup"
        );
    }
    if backup.config.contains(MASK) {
        bail!(
            "the backup contains masked secrets ({MASK}) and cannot be applied as is. Restore it manually using `pongate history backup {}`",
            original.id
        );
    }
    if !args.yes && !confirm(&original.device.name, &original.id)? {
        println!("No changes made");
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
        eprintln!("warning: the restore will not be saved in history: {err}");
    }
    let result = engine
        .restore_config(&input, protocol, &backup.config, |event| {
            write_event(&mut std::io::stdout().lock(), &event, "", &run.masker());
            run.record(&event);
        })
        .await;
    run.finish(&result);
    match history.save(&run).await {
        Ok(()) => eprintln!("history: run {} ({})", run.id, run.status.as_str()),
        Err(err) => eprintln!("warning: could not save the restore in history: {err}"),
    }
    match result {
        Ok(_) => {
            println!(
                "{} restored from the backup of run {}",
                original.device.name, original.id
            );
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => {
            eprintln!("error: {err}");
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
        bail!("confirm with --yes when running outside a terminal");
    }
    print!("Apply the backup from run {id} to {device}? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim(),
        "y" | "Y" | "yes" | "s" | "S" | "sim"
    ))
}
