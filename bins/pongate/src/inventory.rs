//! Comandos de inventário: `device`, `group`, `kind`, `credential`,
//! `vault` e `inventory` (import/export).

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Args, Subcommand, ValueEnum};
use pongate_core::{Credential, CredentialKind, Device, Secret};
use pongate_inventory::{DeviceEntry, DeviceKind, Group, InventoryFile, MasterKey, Vault};
use serde_json::{Value, json};

use crate::context::{KeySource, StoreArgs};
use crate::run::{load_drivers, parse_vars};

// ---- equipamentos ---------------------------------------------------------

#[derive(Subcommand)]
pub enum DeviceCommand {
    /// Add a device
    Add(DeviceAdd),
    /// Update a device
    Edit(DeviceEdit),
    /// List devices
    List {
        /// Filter by group
        #[arg(long)]
        group: Option<String>,
        /// Filter by tag
        #[arg(long)]
        tag: Option<String>,
        /// Filter by device kind (explicit or inherited), e.g. --kind olt
        #[arg(long)]
        kind: Option<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a device with its inherited variables and credential
    Show {
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Remove a device
    Remove { name: String },
}

#[derive(Args)]
pub struct DeviceAdd {
    /// Unique name (`device.name` in scripts)
    name: String,
    /// IP address or DNS name
    #[arg(long)]
    host: String,
    /// Device driver (see `pongate drivers`)
    #[arg(long, default_value = "generic")]
    platform: String,
    /// Device kind, such as router, switch, or olt (see `pongate kind list`).
    /// Defaults to the inherited group kind
    #[arg(long)]
    kind: Option<String>,
    /// Port by protocol, e.g. --port ssh=2222 (repeatable)
    #[arg(long = "port", value_name = "PROTOCOL=PORT")]
    ports: Vec<String>,
    /// Group (repeatable, last group takes precedence for inherited values)
    #[arg(long = "group")]
    groups: Vec<String>,
    /// Tag (repeatable)
    #[arg(long = "tag")]
    tags: Vec<String>,
    /// Device variable, e.g. --var site=sp (repeatable)
    #[arg(long = "var", value_name = "NAME=VALUE")]
    vars: Vec<String>,
    /// Vault credential for this device (defaults to the inherited group credential)
    #[arg(long)]
    credential: Option<String>,
    /// Protocol-specific credential, e.g. --credential-for snmp=community (repeatable)
    #[arg(long = "credential-for", value_name = "PROTOCOL=CREDENTIAL")]
    protocol_credentials: Vec<String>,
}

#[derive(Args)]
pub struct DeviceEdit {
    name: String,
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    platform: Option<String>,
    /// Device kind
    #[arg(long, conflicts_with = "unset_kind")]
    kind: Option<String>,
    /// Clear the device kind and inherit it from the group
    #[arg(long)]
    unset_kind: bool,
    /// Set a protocol port, e.g. --port ssh=2222
    #[arg(long = "port", value_name = "PROTOCOL=PORT")]
    ports: Vec<String>,
    /// Reset the protocol to its default port
    #[arg(long = "unset-port", value_name = "PROTOCOL")]
    unset_ports: Vec<String>,
    /// Add the group to the end of the list
    #[arg(long = "add-group")]
    add_groups: Vec<String>,
    /// Remove the device from the group
    #[arg(long = "remove-group")]
    remove_groups: Vec<String>,
    #[arg(long = "add-tag")]
    add_tags: Vec<String>,
    #[arg(long = "remove-tag")]
    remove_tags: Vec<String>,
    /// Set a variable
    #[arg(long = "var", value_name = "NAME=VALUE")]
    vars: Vec<String>,
    /// Remove a variable
    #[arg(long = "unset-var", value_name = "NAME")]
    unset_vars: Vec<String>,
    /// Use this vault credential
    #[arg(long, conflicts_with = "no_credential")]
    credential: Option<String>,
    /// Clear the device credential and inherit it from the group
    #[arg(long)]
    no_credential: bool,
    /// Protocol-specific credential, e.g. --credential-for snmp=community
    #[arg(long = "credential-for", value_name = "PROTOCOL=CREDENTIAL")]
    protocol_credentials: Vec<String>,
    /// Clear the device's protocol-specific credential
    #[arg(long = "unset-credential-for", value_name = "PROTOCOL")]
    unset_protocol_credentials: Vec<String>,
}

fn parse_ports(items: &[String]) -> anyhow::Result<BTreeMap<String, u16>> {
    let mut out = BTreeMap::new();
    for item in items {
        let parsed = item
            .split_once('=')
            .and_then(|(proto, port)| Some((proto.trim(), port.trim().parse::<u16>().ok()?)))
            .filter(|(proto, port)| !proto.is_empty() && *port > 0);
        let Some((proto, port)) = parsed else {
            bail!("--port {item:?}: use PROTOCOL=PORT, e.g. ssh=2222");
        };
        out.insert(proto.to_owned(), port);
    }
    Ok(out)
}

/// `snmp=comunidade` repetido vira mapa protocolo -> credencial.
pub fn parse_protocol_credentials(items: &[String]) -> anyhow::Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for item in items {
        let parsed = item
            .split_once('=')
            .map(|(p, c)| (p.trim(), c.trim()))
            .filter(|(p, c)| !p.is_empty() && !c.is_empty());
        let Some((protocol, credential)) = parsed else {
            bail!("--credential-for {item:?}: use PROTOCOL=CREDENTIAL, e.g. snmp=community");
        };
        out.insert(protocol.to_owned(), credential.to_owned());
    }
    Ok(out)
}

fn vars_map(items: &[String]) -> anyhow::Result<BTreeMap<String, Value>> {
    Ok(parse_vars(items)?.into_iter().collect())
}

fn push_unique(list: &mut Vec<String>, items: &[String]) {
    for item in items {
        if !list.contains(item) {
            list.push(item.clone());
        }
    }
}

/// Plataforma desconhecida vira aviso, não erro: pode ser um driver de
/// `--drivers-dir` que só existe na hora do `run`. Drivers dos adapters
/// ligados contam como conhecidos.
fn warn_platform(platform: &str, store: &StoreArgs) {
    let from_adapters = store
        .registry()
        .and_then(|r| Ok(r.list()?))
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a.state.enabled)
        .any(|a| a.manifest.provides.drivers.iter().any(|d| d == platform));
    if from_adapters {
        return;
    }
    if let Ok(drivers) = load_drivers(None, &Default::default())
        && drivers.get(platform).is_none()
    {
        eprintln!(
            "warning: platform `{platform}` is not a built-in driver (available: {}). Use --drivers-dir with `run`",
            drivers.names().collect::<Vec<_>>().join(", ")
        );
    }
}

pub async fn device(command: DeviceCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let inventory = store.open().await?;
    match command {
        DeviceCommand::Add(args) => {
            let mut device = Device::new(&args.name, &args.host, &args.platform);
            device.kind = args.kind;
            device.ports = parse_ports(&args.ports)?;
            push_unique(&mut device.groups, &args.groups);
            push_unique(&mut device.tags, &args.tags);
            device.vars = vars_map(&args.vars)?;
            warn_platform(&device.platform, store);
            inventory
                .add_device(&DeviceEntry {
                    device,
                    credential: args.credential,
                    protocol_credentials: parse_protocol_credentials(&args.protocol_credentials)?,
                })
                .await?;
            println!("Added device {}", args.name);
        }
        DeviceCommand::Edit(args) => {
            let mut entry = inventory.device(&args.name).await?;
            let device = &mut entry.device;
            if let Some(host) = args.host {
                device.host = host;
            }
            if let Some(platform) = args.platform {
                warn_platform(&platform, store);
                device.platform = platform;
            }
            if args.unset_kind {
                device.kind = None;
            } else if args.kind.is_some() {
                device.kind = args.kind;
            }
            device.ports.extend(parse_ports(&args.ports)?);
            for proto in &args.unset_ports {
                device.ports.remove(proto);
            }
            device.groups.retain(|g| !args.remove_groups.contains(g));
            push_unique(&mut device.groups, &args.add_groups);
            device.tags.retain(|t| !args.remove_tags.contains(t));
            push_unique(&mut device.tags, &args.add_tags);
            device.vars.extend(vars_map(&args.vars)?);
            for name in &args.unset_vars {
                device.vars.remove(name);
            }
            if args.no_credential {
                entry.credential = None;
            } else if let Some(credential) = args.credential {
                entry.credential = Some(credential);
            }
            entry
                .protocol_credentials
                .extend(parse_protocol_credentials(&args.protocol_credentials)?);
            for protocol in &args.unset_protocol_credentials {
                entry.protocol_credentials.remove(protocol);
            }
            inventory.save_device(&entry).await?;
            println!("Updated device {}", args.name);
        }
        DeviceCommand::List {
            group,
            tag,
            kind,
            json,
        } => {
            if let Some(kind) = &kind {
                // Tipo que não existe é erro, não lista vazia.
                inventory.kind(kind).await?;
            }
            let group_kinds: BTreeMap<String, Option<String>> = inventory
                .groups()
                .await?
                .into_iter()
                .map(|g| (g.name, g.kind))
                .collect();
            let effective_kind = |e: &DeviceEntry| -> Option<String> {
                e.device.kind.clone().or_else(|| {
                    e.device
                        .groups
                        .iter()
                        .find_map(|g| group_kinds.get(g).cloned().flatten())
                })
            };
            let devices: Vec<DeviceEntry> = inventory
                .devices()
                .await?
                .into_iter()
                .filter(|e| group.as_ref().is_none_or(|g| e.device.groups.contains(g)))
                .filter(|e| tag.as_ref().is_none_or(|t| e.device.tags.contains(t)))
                .filter(|e| kind.is_none() || effective_kind(e) == kind)
                .collect();
            if json {
                println!("{}", serde_json::to_string_pretty(&devices)?);
            } else if devices.is_empty() {
                eprintln!("No devices found");
            } else {
                let rows = devices
                    .iter()
                    .map(|e| {
                        vec![
                            e.device.name.clone(),
                            e.device.host.clone(),
                            effective_kind(e).unwrap_or_else(|| "-".to_owned()),
                            e.device.platform.clone(),
                            e.device.groups.join(","),
                            e.device.tags.join(","),
                            e.credential.clone().unwrap_or_else(|| "-".to_owned()),
                        ]
                    })
                    .collect();
                table(
                    &[
                        "NAME",
                        "HOST",
                        "KIND",
                        "PLATFORM",
                        "GROUPS",
                        "TAGS",
                        "CREDENTIAL",
                    ],
                    rows,
                );
            }
        }
        DeviceCommand::Show { name, json } => {
            let (device, credential) = inventory.effective(&name).await?;
            let (credential, source) = credential.unzip();
            let by_protocol = inventory.effective_protocol_credentials(&name).await?;
            if json {
                let protocols: BTreeMap<&String, Value> = by_protocol
                    .iter()
                    .map(|(p, (c, s))| (p, json!({ "credential": c, "source": s })))
                    .collect();
                let value = json!({
                    "device": device,
                    "credential": credential,
                    "credential_source": source,
                    "protocol_credentials": protocols,
                });
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!("name:        {}", device.name);
                println!("host:        {}", device.host);
                match &device.kind {
                    Some(kind) => {
                        let label = inventory.kind(kind).await.map(|k| k.label).ok();
                        match label {
                            Some(label) => println!("kind:        {kind} ({label})"),
                            None => println!("kind:        {kind}"),
                        }
                    }
                    None => println!("kind:        -"),
                }
                println!("platform:    {}", device.platform);
                if !device.ports.is_empty() {
                    let ports: Vec<_> = device
                        .ports
                        .iter()
                        .map(|(p, n)| format!("{p}={n}"))
                        .collect();
                    println!("ports:       {}", ports.join(", "));
                }
                println!("groups:      {}", list_or_dash(&device.groups));
                println!("tags:        {}", list_or_dash(&device.tags));
                match (credential, source) {
                    (Some(c), Some(s)) => println!("credential:  {c} ({s})"),
                    _ => println!("credential:  - (none)"),
                }
                for (protocol, (c, s)) in &by_protocol {
                    println!("  {protocol}: {c} ({s})");
                }
                if !device.vars.is_empty() {
                    println!("variables (including inherited group variables):");
                    for (k, v) in &device.vars {
                        println!("  {k} = {v}");
                    }
                }
            }
        }
        DeviceCommand::Remove { name } => {
            inventory.remove_device(&name).await?;
            println!("Removed device {name}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn list_or_dash(items: &[String]) -> String {
    if items.is_empty() {
        "-".to_owned()
    } else {
        items.join(", ")
    }
}

/// Tabela simples alinhada por coluna.
pub fn table(headers: &[&str], rows: Vec<Vec<String>>) {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let mut out = std::io::stdout().lock();
    let line = |cells: Vec<String>| {
        let mut text = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                text.push_str(cell);
            } else {
                let pad = widths[i] - cell.chars().count();
                text.push_str(cell);
                text.push_str(&" ".repeat(pad + 2));
            }
        }
        text
    };
    let _ = writeln!(
        out,
        "{}",
        line(headers.iter().map(|h| (*h).to_owned()).collect())
    );
    for row in rows {
        let _ = writeln!(out, "{}", line(row));
    }
}

// ---- grupos ---------------------------------------------------------------

#[derive(Subcommand)]
pub enum GroupCommand {
    /// Create a group
    Add {
        name: String,
        #[arg(long)]
        description: Option<String>,
        /// Credential inherited by group members
        #[arg(long)]
        credential: Option<String>,
        /// Device kind inherited by members without an explicit kind
        #[arg(long)]
        kind: Option<String>,
        /// Protocol-specific credential inherited by group members,
        /// e.g. --credential-for snmp=community
        #[arg(long = "credential-for", value_name = "PROTOCOL=CREDENTIAL")]
        protocol_credentials: Vec<String>,
        /// Inherited variable, e.g. --var site=sp (repeatable)
        #[arg(long = "var", value_name = "NAME=VALUE")]
        vars: Vec<String>,
    },
    /// Update a group
    Edit {
        name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, conflicts_with = "no_credential")]
        credential: Option<String>,
        /// Clear the group credential
        #[arg(long)]
        no_credential: bool,
        #[arg(long, conflicts_with = "unset_kind")]
        kind: Option<String>,
        /// Clear the group device kind
        #[arg(long)]
        unset_kind: bool,
        #[arg(long = "credential-for", value_name = "PROTOCOL=CREDENTIAL")]
        protocol_credentials: Vec<String>,
        #[arg(long = "unset-credential-for", value_name = "PROTOCOL")]
        unset_protocol_credentials: Vec<String>,
        #[arg(long = "var", value_name = "NAME=VALUE")]
        vars: Vec<String>,
        #[arg(long = "unset-var", value_name = "NAME")]
        unset_vars: Vec<String>,
    },
    /// List groups
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show a group and its devices
    Show {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Remove an empty group
    Remove { name: String },
}

pub async fn group(command: GroupCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let inventory = store.open().await?;
    match command {
        GroupCommand::Add {
            name,
            description,
            credential,
            kind,
            protocol_credentials,
            vars,
        } => {
            let group = Group {
                name: name.clone(),
                description,
                credential,
                kind,
                protocol_credentials: parse_protocol_credentials(&protocol_credentials)?,
                vars: vars_map(&vars)?,
            };
            inventory.add_group(&group).await?;
            println!("Created group {name}");
        }
        GroupCommand::Edit {
            name,
            description,
            credential,
            no_credential,
            kind,
            unset_kind,
            protocol_credentials,
            unset_protocol_credentials,
            vars,
            unset_vars,
        } => {
            let mut group = inventory.group(&name).await?;
            if unset_kind {
                group.kind = None;
            } else if kind.is_some() {
                group.kind = kind;
            }
            if let Some(description) = description {
                group.description = Some(description).filter(|d| !d.is_empty());
            }
            if no_credential {
                group.credential = None;
            } else if credential.is_some() {
                group.credential = credential;
            }
            group
                .protocol_credentials
                .extend(parse_protocol_credentials(&protocol_credentials)?);
            for protocol in &unset_protocol_credentials {
                group.protocol_credentials.remove(protocol);
            }
            group.vars.extend(vars_map(&vars)?);
            for var in &unset_vars {
                group.vars.remove(var);
            }
            inventory.save_group(&group).await?;
            println!("Updated group {name}");
        }
        GroupCommand::List { json } => {
            let groups = inventory.groups().await?;
            let devices = inventory.devices().await?;
            let members = |name: &str| {
                devices
                    .iter()
                    .filter(|e| e.device.groups.iter().any(|g| g == name))
                    .count()
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&groups)?);
            } else if groups.is_empty() {
                eprintln!("No groups found");
            } else {
                let rows = groups
                    .iter()
                    .map(|g| {
                        vec![
                            g.name.clone(),
                            members(&g.name).to_string(),
                            g.kind.clone().unwrap_or_else(|| "-".to_owned()),
                            g.credential.clone().unwrap_or_else(|| "-".to_owned()),
                            g.description.clone().unwrap_or_default(),
                        ]
                    })
                    .collect();
                table(
                    &["NAME", "DEVICES", "KIND", "CREDENTIAL", "DESCRIPTION"],
                    rows,
                );
            }
        }
        GroupCommand::Show { name, json } => {
            let group = inventory.group(&name).await?;
            let members: Vec<String> = inventory
                .devices()
                .await?
                .into_iter()
                .filter(|e| e.device.groups.contains(&name))
                .map(|e| e.device.name)
                .collect();
            if json {
                let mut value = serde_json::to_value(&group)?;
                value["devices"] = json!(members);
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!("name:          {}", group.name);
                if let Some(d) = &group.description {
                    println!("description:   {d}");
                }
                println!("kind:          {}", group.kind.as_deref().unwrap_or("-"));
                println!(
                    "credential:    {}",
                    group.credential.as_deref().unwrap_or("-")
                );
                for (protocol, c) in &group.protocol_credentials {
                    println!("  {protocol}: {c}");
                }
                println!("devices:       {}", list_or_dash(&members));
                if !group.vars.is_empty() {
                    println!("variables:");
                    for (k, v) in &group.vars {
                        println!("  {k} = {v}");
                    }
                }
            }
        }
        GroupCommand::Remove { name } => {
            inventory.remove_group(&name).await?;
            println!("Removed group {name}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- tipos de dispositivo -------------------------------------------------

#[derive(Subcommand)]
pub enum KindCommand {
    /// List built-in and custom device kinds with their device counts
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show a device kind and the devices using it
    Show {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Create a custom kind, e.g. pongate kind add olt_xgs --label "OLT XGS-PON"
    Add {
        name: String,
        /// Display label
        #[arg(long)]
        label: String,
        #[arg(long)]
        description: Option<String>,
    },
    /// Change the label or description of a custom kind
    Edit {
        name: String,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Remove an unused custom kind
    Remove { name: String },
}

pub async fn kind(command: KindCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let inventory = store.open().await?;
    match command {
        KindCommand::List { json } => {
            let kinds = inventory.kinds().await?;
            let devices = inventory.devices().await?;
            let groups = inventory.groups().await?;
            // Contagem pelo tipo efetivo (próprio ou herdado do grupo).
            let mut count: BTreeMap<String, usize> = BTreeMap::new();
            for e in &devices {
                let kind = e.device.kind.clone().or_else(|| {
                    e.device.groups.iter().find_map(|g| {
                        groups
                            .iter()
                            .find(|x| &x.name == g)
                            .and_then(|x| x.kind.clone())
                    })
                });
                if let Some(kind) = kind {
                    *count.entry(kind).or_default() += 1;
                }
            }
            if json {
                let value: Vec<Value> = kinds
                    .iter()
                    .map(|k| {
                        let mut v = serde_json::to_value(k).unwrap_or(Value::Null);
                        v["source"] = json!(k.source);
                        v["devices"] = json!(count.get(&k.name).copied().unwrap_or(0));
                        v
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                let rows = kinds
                    .iter()
                    .map(|k| {
                        vec![
                            k.name.clone(),
                            k.label.clone(),
                            count.get(&k.name).copied().unwrap_or(0).to_string(),
                            k.source.to_string(),
                        ]
                    })
                    .collect();
                table(&["KIND", "NAME", "DEVICES", "SOURCE"], rows);
            }
        }
        KindCommand::Show { name, json } => {
            let kind = inventory.kind(&name).await?;
            let users = inventory.kind_users(&name).await?;
            if json {
                let mut value = serde_json::to_value(&kind)?;
                value["source"] = json!(kind.source);
                value["used_by"] = json!(users);
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!("kind:        {}", kind.name);
                println!("label:       {}", kind.label);
                if let Some(d) = &kind.description {
                    println!("description: {d}");
                }
                println!("source:      {}", kind.source);
                println!("used by:     {}", list_or_dash(&users));
            }
        }
        KindCommand::Add {
            name,
            label,
            description,
        } => {
            let mut kind = DeviceKind::custom(&name, label);
            kind.description = description.filter(|d| !d.is_empty());
            inventory.add_kind(&kind).await?;
            println!("Created kind {name}");
        }
        KindCommand::Edit {
            name,
            label,
            description,
        } => {
            let mut kind = inventory.kind(&name).await?;
            if let Some(label) = label {
                kind.label = label;
            }
            if let Some(description) = description {
                kind.description = Some(description).filter(|d| !d.is_empty());
            }
            inventory.save_kind(&kind).await?;
            println!("Updated kind {name}");
        }
        KindCommand::Remove { name } => {
            inventory.remove_kind(&name).await?;
            println!("Removed kind {name}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- credenciais ----------------------------------------------------------

#[derive(Clone, Copy, ValueEnum)]
pub enum CredentialType {
    /// Username and password (optional enable password)
    Password,
    /// SSH private key
    Key,
    /// SNMP v1/v2c community
    SnmpCommunity,
}

#[derive(Subcommand)]
pub enum CredentialCommand {
    /// Encrypt and store a vault credential. Read secrets from the environment
    /// or prompt in the terminal, never from command-line arguments
    Add(CredentialAdd),
    /// List credentials without secrets
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show the credential type and username, masking secrets
    Show { name: String },
    /// Remove an unused credential
    Remove { name: String },
}

#[derive(Args)]
pub struct CredentialAdd {
    name: String,
    #[arg(long = "type", value_enum, default_value_t = CredentialType::Password)]
    kind: CredentialType,
    /// Username (password and key)
    #[arg(short, long)]
    username: Option<String>,
    /// Private key file (key type)
    #[arg(long, value_name = "FILE")]
    private_key: Option<PathBuf>,
    /// Prompt for the enable password if PONGATE_ENABLE_PASSWORD is not set
    #[arg(long)]
    enable: bool,
    /// Replace an existing credential (for password rotation)
    #[arg(long)]
    replace: bool,
}

/// Lê um segredo da variável de ambiente ou, num terminal, pede sem eco.
pub(crate) fn secret(env: &str, prompt: &str) -> anyhow::Result<Secret> {
    if let Ok(value) = std::env::var(env)
        && !value.is_empty()
    {
        return Ok(Secret::new(value));
    }
    if !std::io::stdin().is_terminal() {
        bail!("set {env} (no terminal available to prompt)");
    }
    let value = rpassword::prompt_password(format!("{prompt}: "))
        .with_context(|| format!("could not read {prompt}"))?;
    if value.is_empty() {
        bail!("{prompt} cannot be empty");
    }
    Ok(Secret::new(value))
}

fn optional_secret(env: &str) -> Option<Secret> {
    std::env::var(env)
        .ok()
        .filter(|v| !v.is_empty())
        .map(Secret::new)
}

fn build_credential(args: &CredentialAdd) -> anyhow::Result<Credential> {
    let username = || args.username.clone().context("supply a username with -u");
    let kind = match args.kind {
        CredentialType::Password => {
            let username = username()?;
            let password = secret("PONGATE_PASSWORD", "Password")?;
            let enable = match optional_secret("PONGATE_ENABLE_PASSWORD") {
                Some(enable) => Some(enable),
                None if args.enable => Some(secret("PONGATE_ENABLE_PASSWORD", "Enable password")?),
                None => None,
            };
            CredentialKind::Password {
                username,
                password,
                enable,
            }
        }
        CredentialType::Key => {
            let username = username()?;
            let path = args
                .private_key
                .as_ref()
                .context("supply the key file with --private-key")?;
            let private_key = std::fs::read_to_string(path)
                .with_context(|| format!("could not read key {}", path.display()))?;
            CredentialKind::Key {
                username,
                private_key: Secret::new(private_key),
                passphrase: optional_secret("PONGATE_KEY_PASSPHRASE"),
            }
        }
        CredentialType::SnmpCommunity => CredentialKind::SnmpCommunity {
            community: secret("PONGATE_SNMP_COMMUNITY", "Community")?,
        },
    };
    Ok(Credential {
        name: args.name.clone(),
        kind,
    })
}

pub async fn credential(command: CredentialCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let inventory = store.open().await?;
    match command {
        CredentialCommand::Add(args) => {
            let vault = store.vault()?;
            let credential = build_credential(&args)?;
            if args.replace {
                let created = inventory.save_credential(&vault, &credential).await?;
                let verb = if created { "stored" } else { "replaced" };
                println!("Credential {} {verb}", args.name);
            } else {
                inventory.add_credential(&vault, &credential).await?;
                println!("Stored credential {}", args.name);
            }
        }
        CredentialCommand::List { json } => {
            let credentials = inventory.credentials().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&credentials)?);
            } else if credentials.is_empty() {
                eprintln!("No credentials found");
            } else {
                let rows = credentials
                    .into_iter()
                    .map(|c| vec![c.name, c.kind, c.used_by.to_string()])
                    .collect();
                table(&["NAME", "KIND", "IN USE"], rows);
            }
        }
        CredentialCommand::Show { name } => {
            let credential = inventory.credential(&store.vault()?, &name).await?;
            println!("name:     {}", credential.name);
            let mask = |s: &Option<Secret>| if s.is_some() { "***" } else { "-" };
            match &credential.kind {
                CredentialKind::Password {
                    username, enable, ..
                } => {
                    println!("type:     password");
                    println!("username: {username}");
                    println!("password: ***");
                    println!("enable:   {}", mask(enable));
                }
                CredentialKind::Key {
                    username,
                    passphrase,
                    ..
                } => {
                    println!("type:     key");
                    println!("username: {username}");
                    println!("key:      ***");
                    println!("passphrase: {}", mask(passphrase));
                }
                CredentialKind::SnmpCommunity { .. } => {
                    println!("type:     snmp_community");
                    println!("community: ***");
                }
                CredentialKind::SnmpV3 { username, .. } => {
                    println!("type:     snmp_v3");
                    println!("username: {username}");
                }
            }
        }
        CredentialCommand::Remove { name } => {
            inventory.remove_credential(&name).await?;
            println!("Removed credential {name}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- cofre ----------------------------------------------------------------

#[derive(Subcommand)]
pub enum VaultCommand {
    /// Generate the master key and initialize the database
    Init,
    /// Show the database, master key source, and verification result
    Status,
}

pub async fn vault(command: VaultCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    match command {
        VaultCommand::Init => {
            let (key, source) = match StoreArgs::env_key()? {
                Some(key) => (key, KeySource::Env),
                None => {
                    let path = store.key_path()?;
                    if path.exists() {
                        bail!(
                            "a key already exists at {} and will not be overwritten",
                            path.display()
                        );
                    }
                    let key = MasterKey::generate();
                    key.write_new(&path).with_context(|| {
                        format!("could not write the key to {}", path.display())
                    })?;
                    (key, KeySource::File(path))
                }
            };
            let inventory = store.open().await?;
            inventory.verify_key(&Vault::new(&key)).await?;
            println!("database: {}", pongate_store::redact_url(&store.db_url()?));
            println!("key: {source}");
            if let KeySource::File(_) = source {
                println!(
                    "Keep a copy of the key in a safe place. Credentials cannot be decrypted without it."
                );
            }
        }
        VaultCommand::Status => {
            let inventory = store.open().await?;
            println!(
                "database:     {} ({})",
                pongate_store::redact_url(&store.db_url()?),
                inventory.backend()
            );
            println!("devices:      {}", inventory.devices().await?.len());
            println!("groups:       {}", inventory.groups().await?.len());
            println!("credentials:  {}", inventory.credentials().await?.len());
            match store.master_key() {
                Ok((key, source)) => match inventory.verify_key(&Vault::new(&key)).await {
                    Ok(()) => println!("key:           ok ({source})"),
                    Err(err) => {
                        println!("key:           {err} ({source})");
                        return Ok(ExitCode::FAILURE);
                    }
                },
                Err(err) => {
                    println!("key:           {err}");
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- import/export --------------------------------------------------------

#[derive(Subcommand)]
pub enum InventoryCommand {
    /// Export groups and devices as YAML, without secrets
    Export {
        /// Output file. Defaults to stdout
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Create or update groups and devices from YAML
    Import {
        /// YAML file
        file: PathBuf,
    },
}

pub async fn inventory(command: InventoryCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let inventory = store.open().await?;
    match command {
        InventoryCommand::Export { output } => {
            let yaml = inventory.export().await?.to_yaml()?;
            match output {
                Some(path) => std::fs::write(&path, yaml)
                    .with_context(|| format!("could not write {}", path.display()))?,
                None => print!("{yaml}"),
            }
        }
        InventoryCommand::Import { file } => {
            let source = std::fs::read_to_string(&file)
                .with_context(|| format!("could not read {}", file.display()))?;
            let parsed =
                InventoryFile::from_yaml(&source).with_context(|| format!("{}", file.display()))?;
            for entry in &parsed.devices {
                warn_platform(&entry.device.platform, store);
            }
            let summary = inventory.import(&parsed).await?;
            println!(
                "Kinds: {} created, {} updated. Groups: {} created, {} updated. Devices: {} created, {} updated",
                summary.kinds_created,
                summary.kinds_updated,
                summary.groups_created,
                summary.groups_updated,
                summary.devices_created,
                summary.devices_updated
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
