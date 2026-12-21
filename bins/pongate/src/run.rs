//! `pongate run`: executa um script em um equipamento.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Args, ValueEnum};
use pongate_core::{Credential, CredentialKind, Device, Secret, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Event, RunInput};
use pongate_history::{History, Masker, Origin, Run, ScriptInfo, Trigger};
use pongate_runner::pongate_adapter_host::Adapters;
use pongate_ssh::HostKeyPolicy;

use crate::context::StoreArgs;

#[derive(Args)]
pub struct RunArgs {
    /// Script .pg
    script: PathBuf,

    /// Equipamento cadastrado no inventário (dados, variáveis dos grupos e
    /// credencial vêm de lá)
    #[arg(short, long, required_unless_present = "host", conflicts_with_all = ["host", "name", "platform", "key"])]
    device: Option<String>,

    /// Endereço do equipamento, para rodar sem inventário
    #[arg(long)]
    host: Option<String>,

    /// Nome do equipamento (`device.name` no script). Padrão: o host
    #[arg(long)]
    name: Option<String>,

    /// Driver de fabricante (veja `pongate drivers`). Padrão: generic
    #[arg(long)]
    platform: Option<String>,

    /// Porta SSH (padrão 22 ou a do inventário)
    #[arg(long)]
    port: Option<u16>,

    /// Porta Telnet (padrão 23 ou a do inventário)
    #[arg(long)]
    telnet_port: Option<u16>,

    /// Porta NETCONF (padrão 830 ou a do inventário)
    #[arg(long)]
    netconf_port: Option<u16>,

    /// Porta SNMP (padrão 161 ou a do inventário)
    #[arg(long)]
    snmp_port: Option<u16>,

    /// Credencial do cofre, no lugar da do inventário ou de -u/senha
    #[arg(long, conflicts_with = "key")]
    credential: Option<String>,

    /// Credencial do cofre só para um protocolo, ex.: --credential-for
    /// snmp=comunidade (pode repetir; vence a do inventário)
    #[arg(long = "credential-for", value_name = "PROTOCOLO=CREDENCIAL")]
    protocol_credentials: Vec<String>,

    /// Comunidade SNMP v1/v2c para os blocos <snmp> (use a variável de
    /// ambiente)
    #[arg(long, env = "PONGATE_SNMP_COMMUNITY", hide_env_values = true)]
    snmp_community: Option<String>,

    /// Usuário
    #[arg(short, long, env = "PONGATE_USERNAME")]
    username: Option<String>,

    /// Senha (prefira a variável de ambiente, que não aparece no `ps`)
    #[arg(long, env = "PONGATE_PASSWORD", hide_env_values = true)]
    password: Option<String>,

    /// Senha do modo enable
    #[arg(long, env = "PONGATE_ENABLE_PASSWORD", hide_env_values = true)]
    enable_password: Option<String>,

    /// Chave privada SSH (formato OpenSSH ou PuTTY). Tem prioridade sobre a senha
    #[arg(long, value_name = "ARQUIVO")]
    key: Option<PathBuf>,

    /// Senha da chave privada
    #[arg(long, env = "PONGATE_KEY_PASSPHRASE", hide_env_values = true)]
    key_passphrase: Option<String>,

    /// Variável do script, ex.: --var vlan=120 (pode repetir)
    #[arg(long = "var", value_name = "NOME=VALOR")]
    vars: Vec<String>,

    /// Variável secreta: vai para o script como --var, mas aparece como
    /// *** no histórico (pode repetir). Só o NOME lê o valor da variável de
    /// ambiente PONGATE_SECRET_<NOME> ou pergunta no terminal, sem deixar o
    /// valor na linha de comando
    #[arg(long = "secret-var", value_name = "NOME[=VALOR]")]
    secret_vars: Vec<String>,

    /// Tempo máximo por comando (SSH/Telnet) ou por RPC (NETCONF), em segundos
    #[arg(long, default_value_t = 30)]
    timeout: u64,

    /// Tempo máximo para conectar e chegar no prompt, em segundos
    #[arg(long, default_value_t = 15)]
    connect_timeout: u64,

    /// Verificação da chave do host
    #[arg(long, value_enum, default_value_t = HostKeyMode::AcceptNew)]
    host_key: HostKeyMode,

    /// Arquivo known_hosts. Padrão: ~/.ssh/known_hosts
    #[arg(long, value_name = "ARQUIVO")]
    known_hosts: Option<PathBuf>,

    /// Aceita só a chave com este fingerprint (SHA256:...)
    #[arg(long, value_name = "SHA256:...", conflicts_with = "host_key")]
    host_key_fingerprint: Option<String>,

    /// Diretório com drivers próprios em TOML
    #[arg(long, value_name = "DIR")]
    drivers_dir: Option<PathBuf>,

    /// Imprime o relatório final em JSON no stdout (o andamento vai para o
    /// stderr)
    #[arg(long)]
    json: bool,

    /// Guarda a configuração em uso no histórico antes do primeiro bloco
    /// (volta com `pongate rollback <execução>`)
    #[arg(long)]
    backup: bool,

    /// Não grava esta execução no histórico
    #[arg(long)]
    no_history: bool,

    /// Origem gravada no histórico: manual, schedule (agendador/cron) ou api
    #[arg(long, default_value = "manual", value_name = "ORIGEM")]
    trigger: Trigger,

    /// Nome do agendamento ou do cliente que disparou (vai para o histórico)
    #[arg(long, value_name = "NOME")]
    trigger_name: Option<String>,

    /// Usuário gravado no histórico. Padrão: o usuário do sistema
    #[arg(long, value_name = "USUÁRIO")]
    user: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum HostKeyMode {
    /// Grava chaves novas no known_hosts e recusa chaves que mudaram
    AcceptNew,
    /// Só aceita hosts que já estão no known_hosts
    Strict,
    /// Aceita qualquer chave (só para laboratório)
    AcceptAny,
}

pub fn load_drivers(dir: Option<&Path>, adapters: &Adapters) -> anyhow::Result<Drivers> {
    Ok(pongate_runner::load_drivers(dir, adapters)?)
}

pub use pongate_runner::build_engine;

/// Política de chave do host a partir das opções da linha de comando.
pub(crate) fn host_key_policy(
    fingerprint: Option<String>,
    mode: HostKeyMode,
    known_hosts: Option<PathBuf>,
) -> HostKeyPolicy {
    match (fingerprint, mode) {
        (Some(fp), _) => HostKeyPolicy::Fingerprint(fp),
        (None, HostKeyMode::AcceptNew) => HostKeyPolicy::AcceptNew { known_hosts },
        (None, HostKeyMode::Strict) => HostKeyPolicy::Strict { known_hosts },
        (None, HostKeyMode::AcceptAny) => HostKeyPolicy::AcceptAny,
    }
}

/// `--secret-var`: `NOME=VALOR`, ou só `NOME` (valor de
/// `PONGATE_SECRET_<NOME>` ou perguntado no terminal).
fn secret_vars(items: &[String]) -> anyhow::Result<Vars> {
    let mut given = Vec::new();
    let mut vars = Vars::new();
    for item in items {
        if item.contains('=') {
            given.push(item.clone());
            continue;
        }
        let name = item.trim();
        if name.is_empty() {
            bail!("--secret-var vazio");
        }
        let env = format!(
            "PONGATE_SECRET_{}",
            name.to_ascii_uppercase().replace('-', "_")
        );
        let value = crate::inventory::secret(&env, &format!("Valor de {name}"))?;
        vars.insert(
            name.to_owned(),
            serde_json::Value::String(value.expose().to_owned()),
        );
    }
    for (name, value) in parse_vars(&given)? {
        vars.insert(name, value);
    }
    Ok(vars)
}

pub fn parse_vars(items: &[String]) -> anyhow::Result<Vars> {
    let mut vars = Vars::new();
    for item in items {
        let Some((name, value)) = item.split_once('=') else {
            bail!("--var {item:?}: use NOME=VALOR");
        };
        let name = name.trim();
        if name.is_empty() {
            bail!("--var {item:?}: nome vazio");
        }
        // Inteiro vira número, menos com zero à esquerda (`007`, `01`),
        // que continua texto, igual ao <vars> do script.
        let digits = value.strip_prefix(['-', '+']).unwrap_or(value);
        let leading_zero = digits.len() > 1 && digits.starts_with('0');
        let value = match value.parse::<i64>() {
            Ok(n) if !leading_zero => serde_json::Value::from(n),
            _ => serde_json::Value::String(value.to_owned()),
        };
        vars.insert(name.to_owned(), value);
    }
    Ok(vars)
}

fn credential(args: &RunArgs) -> anyhow::Result<Credential> {
    let Some(username) = &args.username else {
        bail!(
            "informe o usuário (-u ou PONGATE_USERNAME), uma credencial do cofre (--credential) ou use --device"
        );
    };
    let kind = if let Some(path) = &args.key {
        let private_key = std::fs::read_to_string(path)
            .with_context(|| format!("não consegui ler a chave {}", path.display()))?;
        CredentialKind::Key {
            username: username.clone(),
            private_key: Secret::new(private_key),
            passphrase: args.key_passphrase.as_deref().map(Secret::new),
        }
    } else if let Some(password) = &args.password {
        CredentialKind::Password {
            username: username.clone(),
            password: Secret::new(password.as_str()),
            enable: args.enable_password.as_deref().map(Secret::new),
        }
    } else {
        bail!("informe a senha (PONGATE_PASSWORD ou --password) ou uma chave (--key)");
    };
    Ok(Credential {
        name: "cli".to_owned(),
        kind,
    })
}

/// Portas passadas na linha de comando vencem as do inventário.
fn apply_ports(args: &RunArgs, device: &mut Device) {
    for (protocol, port) in [
        ("ssh", args.port),
        ("telnet", args.telnet_port),
        ("netconf", args.netconf_port),
        ("snmp", args.snmp_port),
    ] {
        if let Some(port) = port {
            device.ports.insert(protocol.to_owned(), port);
        }
    }
}

/// Credenciais por protocolo da linha de comando: `--credential-for`
/// (cofre) e a comunidade SNMP da variável de ambiente.
async fn cli_protocol_credentials(
    args: &RunArgs,
    store: &StoreArgs,
) -> anyhow::Result<BTreeMap<String, Credential>> {
    let mut out = BTreeMap::new();
    let wanted = crate::inventory::parse_protocol_credentials(&args.protocol_credentials)?;
    if !wanted.is_empty() {
        let inventory = store.open().await?;
        let vault = store.vault()?;
        for (protocol, name) in wanted {
            out.insert(protocol, inventory.credential(&vault, &name).await?);
        }
    }
    if let Some(community) = &args.snmp_community {
        out.insert(
            "snmp".to_owned(),
            Credential {
                name: "cli-snmp".to_owned(),
                kind: CredentialKind::SnmpCommunity {
                    community: Secret::new(community.as_str()),
                },
            },
        );
    }
    Ok(out)
}

/// Equipamento e credenciais (geral e por protocolo): do inventário
/// (`--device`) ou da linha de comando (`--host`).
async fn target(
    args: &RunArgs,
    store: &StoreArgs,
) -> anyhow::Result<(Device, Credential, BTreeMap<String, Credential>)> {
    let from_cli = cli_protocol_credentials(args, store).await?;
    if let Some(name) = &args.device {
        let inventory = store.open().await?;
        let vault = store.vault()?;
        let (mut device, credential, mut protocols) = match &args.credential {
            Some(credential) => {
                let (device, _) = inventory.effective(name).await?;
                let mut protocols = BTreeMap::new();
                for (protocol, (c, _)) in inventory.effective_protocol_credentials(name).await? {
                    protocols.insert(protocol, inventory.credential(&vault, &c).await?);
                }
                (
                    device,
                    inventory.credential(&vault, credential).await?,
                    protocols,
                )
            }
            None => {
                let resolved = inventory.resolve(&vault, name).await?;
                tracing::debug!(
                    credential = %resolved.credential.name,
                    source = %resolved.credential_source,
                    "credencial do inventário"
                );
                (
                    resolved.device,
                    resolved.credential,
                    resolved.protocol_credentials,
                )
            }
        };
        protocols.extend(from_cli);
        apply_ports(args, &mut device);
        return Ok((device, credential, protocols));
    }

    let host = args.host.clone().unwrap_or_default();
    let mut device = Device::new(
        args.name.clone().unwrap_or_else(|| host.clone()),
        host,
        args.platform
            .clone()
            .unwrap_or_else(|| "generic".to_owned()),
    );
    apply_ports(args, &mut device);
    let credential = match &args.credential {
        Some(name) => {
            let inventory = store.open().await?;
            inventory.credential(&store.vault()?, name).await?
        }
        // Script só com <snmp>: a comunidade basta.
        None if args.username.is_none() && from_cli.contains_key("snmp") => {
            from_cli["snmp"].clone()
        }
        None => credential(args)?,
    };
    Ok((device, credential, from_cli))
}

pub async fn run(args: RunArgs, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let source = std::fs::read_to_string(&args.script)
        .with_context(|| format!("não consegui ler {}", args.script.display()))?;
    let script = pongate_script::parse(&source).map_err(|e| {
        anyhow::anyhow!(
            "{}:{}:{}: {}",
            args.script.display(),
            e.line,
            e.column,
            e.message
        )
    })?;

    let (device, credential, credentials) = target(&args, store).await?;
    let adapters = store.adapters_with_secrets().await?;
    let drivers = load_drivers(args.drivers_dir.as_deref(), &adapters)?;
    if drivers.get(&device.platform).is_none() {
        bail!(
            "plataforma desconhecida `{}` (disponíveis: {})",
            device.platform,
            drivers.names().collect::<Vec<_>>().join(", ")
        );
    }

    let host_key = host_key_policy(
        args.host_key_fingerprint.clone(),
        args.host_key,
        args.known_hosts.clone(),
    );

    let mut vars = parse_vars(&args.vars)?;
    let secret_vars = secret_vars(&args.secret_vars)?;
    if let Some(name) = secret_vars.keys().find(|k| vars.contains_key(*k)) {
        bail!("`{name}` veio em --var e em --secret-var; use um dos dois");
    }
    let secret_names: Vec<String> = secret_vars.keys().cloned().collect();
    vars.extend(secret_vars);
    if args.backup && args.no_history {
        bail!("--backup guarda a configuração no histórico; não combina com --no-history");
    }
    let input = RunInput {
        backup: args.backup,
        device,
        credential,
        credentials,
        vars,
    };
    let engine = build_engine(
        drivers,
        args.timeout,
        args.connect_timeout,
        host_key,
        &adapters,
    );

    // Tudo o que não pode aparecer: senhas da credencial, variáveis
    // secretas, senhas escritas no script e segredos dos adapters.
    let mut known: Vec<String> = std::iter::once(&input.credential)
        .chain(input.credentials.values())
        .flat_map(|c| c.kind.secret_values())
        .map(str::to_owned)
        .collect();
    for name in &secret_names {
        if let Some(value) = input.vars.get(name) {
            known.push(
                value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string()),
            );
        }
    }
    known.extend(pongate_engine::script_secrets(&script));
    known.extend(adapters.secret_values());
    let masker = || Masker::new(known.iter().cloned().chain(engine.secrets()));

    let json = args.json;
    let (history, mut run) =
        start_history(&args, store, &source, &input, &secret_names, &known).await;
    let result = engine
        .run(&script, &input, |event| {
            print_event(&event, json, &masker());
            if let Some(run) = run.as_mut() {
                run.record(&event);
            }
        })
        .await;
    if let Some(run) = run.as_mut() {
        run.add_secrets(engine.secrets());
        run.add_secrets(adapters.secret_values());
    }
    let run_id = finish_history(history.as_ref(), run.as_mut(), &result).await;
    let masker = masker();

    match result {
        Ok(report) => {
            if json {
                let mut value = serde_json::to_value(&report)?;
                masker.mask_json(&mut value);
                if let (Some(id), Some(map)) = (run_id, value.as_object_mut()) {
                    map.insert("history_id".to_owned(), id.into());
                }
                println!("{}", serde_json::to_string_pretty(&value)?);
            }
            Ok(if report.all_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Err(err) => {
            eprintln!("erro: {}", masker.mask(&err.to_string()));
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Abre o histórico e grava a execução como `running`. Se o banco não
/// abrir, avisa e segue sem histórico: a automação não para por isso.
async fn start_history(
    args: &RunArgs,
    store: &StoreArgs,
    source: &str,
    input: &RunInput,
    secret_vars: &[String],
    secrets: &[String],
) -> (Option<History>, Option<Run>) {
    if args.no_history {
        return (None, None);
    }
    let history = match store.db_url() {
        Ok(url) => History::connect(&url).await.map_err(anyhow::Error::from),
        Err(err) => Err(err),
    };
    let history = match history {
        Ok(history) => history,
        Err(err) => {
            eprintln!("aviso: execução não será gravada no histórico: {err:#}");
            return (None, None);
        }
    };
    let mut origin = Origin::manual();
    origin.trigger = args.trigger;
    origin.trigger_name = args.trigger_name.clone();
    if let Some(user) = &args.user {
        origin.user = Some(user.clone());
    }
    let script = ScriptInfo {
        name: args
            .script
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| args.script.display().to_string()),
        path: Some(args.script.display().to_string()),
        source: source.to_owned(),
    };
    let mut run = Run::start(script, input, origin);
    run.hide_vars(secret_vars.iter().map(String::as_str));
    run.add_secrets(secrets.iter().cloned());
    if let Err(err) = history.begin(&run).await {
        eprintln!("aviso: execução não será gravada no histórico: {err}");
        return (None, None);
    }
    (Some(history), Some(run))
}

/// Fecha a execução no histórico e devolve o id gravado.
async fn finish_history(
    history: Option<&History>,
    run: Option<&mut Run>,
    result: &Result<pongate_engine::RunReport, pongate_engine::EngineError>,
) -> Option<String> {
    let (history, run) = (history?, run?);
    run.finish(result);
    match history.save(run).await {
        Ok(()) => {
            eprintln!("histórico: execução {} ({})", run.id, run.status.as_str());
            Some(run.id.clone())
        }
        Err(err) => {
            eprintln!("aviso: não consegui gravar o fim da execução no histórico: {err}");
            None
        }
    }
}

/// Andamento legível. Com `--json` vai para o stderr, para o stdout ficar
/// só com o relatório.
fn print_event(event: &Event, json: bool, masker: &Masker) {
    let mut out: Box<dyn Write> = if json {
        Box::new(std::io::stderr().lock())
    } else {
        Box::new(std::io::stdout().lock())
    };
    write_event(&mut *out, event, "", masker);
}

/// Escreve o andamento de um evento; `prefix` vai no começo de cada linha
/// (o nome do equipamento nas rodadas com vários). Os segredos de `masker`
/// saem como `***`.
pub fn write_event(out: &mut dyn Write, event: &Event, prefix: &str, masker: &Masker) {
    let mut text = Vec::new();
    format_event(&mut text, event, prefix);
    let text = String::from_utf8_lossy(&text);
    let _ = out.write_all(masker.mask(&text).as_bytes());
}

fn format_event(out: &mut dyn Write, event: &Event, prefix: &str) {
    let _ = match event {
        Event::BlockStarted { line, tag, var, .. } => match var {
            Some(var) => writeln!(out, "{prefix}==> [{line}] <{tag} as=\"{var}\">"),
            None => writeln!(out, "{prefix}==> [{line}] <{tag}>"),
        },
        Event::BlockFinished { output, .. } => {
            for line in output.lines() {
                let _ = if line.is_empty() {
                    writeln!(out, "{prefix}")
                } else {
                    writeln!(out, "{prefix}    {line}")
                };
            }
            writeln!(out, "{prefix}    ok em {} ms", output.duration.as_millis())
        }
        Event::BlockFailed {
            line,
            tag,
            error,
            next,
        } => {
            let next = match *next {
                "retry" => "tentando de novo",
                "continue" => "seguindo (on_error=continue)",
                "wait" => "o <wait> tenta de novo",
                _ => "parando",
            };
            writeln!(out, "{prefix}!!! [{line}] <{tag}> falhou: {error} ({next})")
        }
        Event::VarSet { line, name, value } => {
            writeln!(out, "{prefix}    [{line}] {name} = {value}")
        }
        Event::Log { line, message } => writeln!(out, "{prefix}--- [{line}] {message}"),
        Event::Wait { line, message } => writeln!(out, "{prefix}... [{line}] <wait> {message}"),
        Event::Transaction { line, message } => {
            writeln!(out, "{prefix}*** [{line}] <transaction> {message}")
        }
        Event::Backup {
            protocol, config, ..
        } => writeln!(
            out,
            "{prefix}*** backup da configuração via {protocol} ({} bytes)",
            config.len()
        ),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vars_from_cli() {
        let vars = parse_vars(&["vlan=120".into(), "name=A=B".into()]).unwrap();
        assert_eq!(vars["vlan"], serde_json::json!(120));
        assert_eq!(vars["name"], serde_json::json!("A=B"));
        assert!(parse_vars(&["semigual".into()]).is_err());
        let vars = parse_vars(&["pin=007".into(), "zero=0".into(), "neg=-3".into()]).unwrap();
        assert_eq!(vars["pin"], serde_json::json!("007"));
        assert_eq!(vars["zero"], serde_json::json!(0));
        assert_eq!(vars["neg"], serde_json::json!(-3));
    }
}
