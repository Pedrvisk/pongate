//! `pongate history`: consulta e limpeza do histórico de execuções.

use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::Subcommand;
use pongate_history::{History, Run, RunStatus, Step, Trigger, time};
use pongate_store::RunFilter;
use serde_json::Value;

use crate::context::StoreArgs;

/// Linhas de saída mostradas por bloco no `show` sem `--full`.
const PREVIEW_LINES: usize = 15;

#[derive(Subcommand)]
pub enum HistoryCommand {
    /// Lista as execuções, da mais recente para a mais antiga
    List {
        /// Só deste equipamento
        #[arg(long)]
        device: Option<String>,
        /// Só deste script (nome do arquivo, ex.: backup.pg)
        #[arg(long)]
        script: Option<String>,
        /// Só com este status: running, ok, failed ou rolled_back
        #[arg(long, value_parser = ["running", "ok", "failed", "rolled_back"])]
        status: Option<String>,
        /// Só desta origem: manual, schedule ou api
        #[arg(long)]
        trigger: Option<Trigger>,
        /// A partir de: duração para trás (30m, 24h, 7d, 2w) ou data UTC
        /// (2026-12-01, 2026-12-01T10:00)
        #[arg(long, value_name = "QUANDO")]
        since: Option<String>,
        /// Antes de: mesmo formato de --since
        #[arg(long, value_name = "QUANDO")]
        until: Option<String>,
        /// Quantas mostrar (0 = todas)
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Pula as N primeiras (paginação)
        #[arg(long, default_value_t = 0)]
        offset: u32,
        /// Saída em JSON (execuções completas, com os passos)
        #[arg(long)]
        json: bool,
    },
    /// Mostra uma execução com todos os passos
    Show {
        /// Id da execução, o começo dele (basta ser único) ou `last`
        #[arg(default_value = "last")]
        id: String,
        /// Mostra a saída inteira de cada bloco e o script
        #[arg(long)]
        full: bool,
        /// Saída em JSON
        #[arg(long)]
        json: bool,
    },
    /// Mostra a configuração guardada no backup de uma execução
    Backup {
        /// Id da execução, o começo dele ou `last`
        #[arg(default_value = "last")]
        id: String,
        /// Qual backup, quando há mais de um (1 = o primeiro)
        #[arg(long, default_value_t = 1)]
        index: usize,
    },
    /// Apaga execuções antigas
    Prune {
        /// Apaga as que começaram antes disso: duração (90d, 4w) ou data UTC
        #[arg(long, value_name = "QUANDO")]
        older_than: String,
    },
}

pub async fn history(command: HistoryCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let url = store.db_url()?;
    let history = History::connect(&url).await.with_context(|| {
        format!(
            "não consegui abrir o banco {}",
            pongate_store::redact_url(&url)
        )
    })?;
    let now = time::now_ms();
    match command {
        HistoryCommand::List {
            device,
            script,
            status,
            trigger,
            since,
            until,
            limit,
            offset,
            json,
        } => {
            let filter = RunFilter {
                device,
                script,
                status,
                trigger: trigger.map(|t| t.as_str().to_owned()),
                since: since.map(|s| instant(&s, now, "--since")).transpose()?,
                until: until.map(|s| instant(&s, now, "--until")).transpose()?,
                id_prefix: None,
                limit,
                offset,
            };
            let runs = history.list(&filter).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&runs)?);
                return Ok(ExitCode::SUCCESS);
            }
            if runs.is_empty() {
                println!("nenhuma execução encontrada");
                return Ok(ExitCode::SUCCESS);
            }
            let total = history.count(&filter).await?;
            print_list(&runs);
            let shown = u64::from(offset) + runs.len() as u64;
            if shown < total {
                println!(
                    "\nmostrando {} de {total}; use --offset {shown} para ver mais",
                    runs.len()
                );
            }
        }
        HistoryCommand::Show { id, full, json } => {
            let run = history.get(&id).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&run)?);
            } else {
                print_run(&run, full);
            }
        }
        HistoryCommand::Backup { id, index } => {
            let run = history.get(&id).await?;
            let backup = pick_backup(&run, index)?;
            print!("{}", backup.config);
            if !backup.config.ends_with('\n') {
                println!();
            }
        }
        HistoryCommand::Prune { older_than } => {
            let before = instant(&older_than, now, "--older-than")?;
            let removed = history.prune(before).await?;
            println!(
                "{removed} execução(ões) anteriores a {} apagada(s)",
                time::display(before)
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Backup número `index` (a partir de 1) da execução.
pub fn pick_backup(run: &Run, index: usize) -> anyhow::Result<&pongate_history::Backup> {
    if run.backups.is_empty() {
        bail!(
            "a execução {} não tem backup (use `pongate run --backup` ou <transaction backup=\"true\">)",
            run.id
        );
    }
    match index.checked_sub(1).and_then(|i| run.backups.get(i)) {
        Some(backup) => Ok(backup),
        None => bail!(
            "a execução {} tem {} backup(s); --index vai de 1 a {}",
            run.id,
            run.backups.len(),
            run.backups.len()
        ),
    }
}

fn instant(text: &str, now: i64, flag: &str) -> anyhow::Result<i64> {
    match time::parse_instant(text, now) {
        Some(ms) => Ok(ms),
        None => bail!(
            "{flag} {text:?}: use uma duração (30m, 24h, 7d, 2w) ou uma data UTC (2026-12-01, 2026-12-01T10:00)"
        ),
    }
}

fn status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Running => "rodando",
        RunStatus::Ok => "ok",
        RunStatus::Failed => "falhou",
        RunStatus::RolledBack => "desfeita",
    }
}

fn print_list(runs: &[Run]) {
    let rows: Vec<[String; 8]> = runs
        .iter()
        .map(|r| {
            [
                short_id(&r.id).to_owned(),
                time::display(r.started_at_ms),
                status_label(r.status).to_owned(),
                r.trigger.as_str().to_owned(),
                r.device.name.clone(),
                r.script.name.clone(),
                r.duration_ms
                    .map(|d| time::human_duration(i64::try_from(d).unwrap_or(i64::MAX)))
                    .unwrap_or_else(|| "-".to_owned()),
                format!("{}/{}", r.blocks.ok, r.blocks.total),
            ]
        })
        .collect();
    let header = [
        "ID",
        "INÍCIO",
        "STATUS",
        "ORIGEM",
        "EQUIPAMENTO",
        "SCRIPT",
        "DURAÇÃO",
        "BLOCOS OK",
    ];
    let mut widths = header.map(|h| h.chars().count());
    for row in &rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let mut out = String::new();
        for (cell, w) in cells.iter().zip(widths) {
            out.push_str(cell);
            out.push_str(&" ".repeat(w - cell.chars().count() + 2));
        }
        println!("{}", out.trim_end());
    };
    line(header.to_vec());
    for row in &rows {
        line(row.iter().map(String::as_str).collect());
    }
}

/// Começo do id que basta para o `show` (o tempo + 4 caracteres).
fn short_id(id: &str) -> &str {
    id.get(..17).unwrap_or(id)
}

fn print_run(run: &Run, full: bool) {
    println!("execução   {}", run.id);
    println!("status     {}", status_label(run.status));
    if let Some(error) = &run.error {
        println!("erro       {error}");
    }
    let mut origin = run.trigger.as_str().to_owned();
    if let Some(name) = &run.trigger_name {
        origin.push_str(&format!(" ({name})"));
    }
    if let Some(batch) = &run.batch {
        origin.push_str(&format!(", rodada {batch}"));
    }
    println!("origem     {origin}");
    if let Some(user) = &run.user {
        match &run.machine {
            Some(machine) => println!("usuário    {user}@{machine}"),
            None => println!("usuário    {user}"),
        }
    }
    println!(
        "script     {}",
        run.script.path.as_deref().unwrap_or(&run.script.name)
    );
    println!(
        "equip.     {} ({}, {}{})",
        run.device.name,
        run.device.host,
        run.device.platform,
        run.device
            .kind
            .as_deref()
            .map(|k| format!(", tipo {k}"))
            .unwrap_or_default()
    );
    let mut credentials = run.credential.clone();
    for (protocol, name) in &run.protocol_credentials {
        credentials.push_str(&format!(", {protocol}: {name}"));
    }
    println!("credencial {credentials}");
    println!("início     {}", time::display(run.started_at_ms));
    if let Some(finished) = run.finished_at_ms {
        println!("fim        {}", time::display(finished));
    }
    if let Some(duration) = run.duration_ms {
        println!(
            "duração    {}",
            time::human_duration(i64::try_from(duration).unwrap_or(i64::MAX))
        );
    }
    println!(
        "blocos     {} ok, {} com falha, {} no total",
        run.blocks.ok, run.blocks.failed, run.blocks.total
    );
    if !run.input_vars.is_empty() {
        println!("entrada    {}", inline_vars(&run.input_vars));
    }
    if let Some(original) = &run.rollback_of {
        println!("rollback   da execução {original}");
    }
    for (i, backup) in run.backups.iter().enumerate() {
        println!(
            "backup {}   via {}, {} bytes{} (pongate history backup {} --index {})",
            i + 1,
            backup.protocol,
            backup.config.len(),
            if backup.truncated { ", cortado" } else { "" },
            short_id(&run.id),
            i + 1
        );
    }

    println!("\npassos");
    for step in &run.steps {
        print_step(step, full);
    }
    if !run.vars.is_empty() {
        println!("\nvariáveis no fim");
        for (name, value) in &run.vars {
            println!("  {name} = {value}");
        }
    }
    if full {
        println!("\nscript");
        for line in run.script.source.lines() {
            println!("  {line}");
        }
    }
}

fn inline_vars(vars: &pongate_core::Vars) -> String {
    vars.iter()
        .map(|(k, v)| match v {
            Value::String(s) => format!("{k}={s}"),
            other => format!("{k}={other}"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_step(step: &Step, full: bool) {
    let n = step.seq;
    let line = step.line;
    match step.kind.as_str() {
        "block" => {
            let tag = step.tag.as_deref().unwrap_or("?");
            let var = step
                .var
                .as_ref()
                .map(|v| format!(" as=\"{v}\""))
                .unwrap_or_default();
            let duration = step
                .duration_ms
                .map(|d| format!(" em {d} ms"))
                .unwrap_or_default();
            let status = match step.status.as_str() {
                "ok" => "ok",
                "failed" => "falhou",
                _ => "não terminou",
            };
            println!("{n:>3}. [linha {line}] <{tag}{var}> {status}{duration}");
            if let Some(request) = &step.request {
                for l in request.lines().filter(|l| !l.trim().is_empty()) {
                    println!("       > {}", l.trim());
                }
            }
            for failure in &step.failures {
                if step.error.as_deref() != Some(failure.as_str()) {
                    println!("       tentativa falhou: {failure}");
                }
            }
            if let Some(error) = &step.error {
                println!("       erro: {error}");
            }
            if let Some(raw) = step
                .output
                .as_ref()
                .and_then(|o| o.get("raw"))
                .and_then(Value::as_str)
            {
                let lines: Vec<&str> = raw.lines().map(|l| l.trim_end_matches('\r')).collect();
                let limit = if full { lines.len() } else { PREVIEW_LINES };
                for l in lines.iter().take(limit) {
                    println!("       | {l}");
                }
                if lines.len() > limit {
                    println!(
                        "       | ... mais {} linha(s) (use --full)",
                        lines.len() - limit
                    );
                }
            }
        }
        "var" => {
            let value = step.value.clone().unwrap_or(Value::Null);
            println!(
                "{n:>3}. [linha {line}] {} = {value}",
                step.var.as_deref().unwrap_or("?")
            );
        }
        "wait" => println!(
            "{n:>3}. [linha {line}] <wait> {}",
            step.value.as_ref().and_then(Value::as_str).unwrap_or("")
        ),
        "transaction" => println!(
            "{n:>3}. [linha {line}] <transaction> {}",
            step.value.as_ref().and_then(Value::as_str).unwrap_or("")
        ),
        "backup" => {
            let value = step.value.clone().unwrap_or(Value::Null);
            println!(
                "{n:>3}. [linha {line}] backup via {} ({} bytes)",
                step.tag.as_deref().unwrap_or("?"),
                value.get("bytes").and_then(Value::as_u64).unwrap_or(0)
            );
        }
        _ => println!(
            "{n:>3}. [linha {line}] {}",
            step.value.as_ref().and_then(Value::as_str).unwrap_or("")
        ),
    }
}
