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
    /// Cadastra um equipamento
    Add(DeviceAdd),
    /// Altera um equipamento
    Edit(DeviceEdit),
    /// Lista os equipamentos
    List {
        /// Só os do grupo
        #[arg(long)]
        group: Option<String>,
        /// Só os com a tag
        #[arg(long)]
        tag: Option<String>,
        /// Só os do tipo (o próprio ou o herdado do grupo), ex.: --kind olt
        #[arg(long)]
        kind: Option<String>,
        /// Saída em JSON
        #[arg(long)]
        json: bool,
    },
    /// Mostra um equipamento com as variáveis e a credencial herdadas
    Show {
        name: String,
        /// Saída em JSON
        #[arg(long)]
        json: bool,
    },
    /// Remove um equipamento
    Remove { name: String },
}

#[derive(Args)]
pub struct DeviceAdd {
    /// Nome único (`device.name` no script)
    name: String,
    /// Endereço IP ou nome DNS
    #[arg(long)]
    host: String,
    /// Driver de fabricante (veja `pongate drivers`)
    #[arg(long, default_value = "generic")]
    platform: String,
    /// Tipo de dispositivo: router, switch, olt ... (veja `pongate kind
    /// list`). Sem ele, vale o do grupo
    #[arg(long)]
    kind: Option<String>,
    /// Porta por protocolo, ex.: --port ssh=2222 (pode repetir)
    #[arg(long = "port", value_name = "PROTOCOLO=PORTA")]
    ports: Vec<String>,
    /// Grupo (pode repetir; a ordem define a herança, o último vence)
    #[arg(long = "group")]
    groups: Vec<String>,
    /// Tag (pode repetir)
    #[arg(long = "tag")]
    tags: Vec<String>,
    /// Variável do equipamento, ex.: --var site=sp (pode repetir)
    #[arg(long = "var", value_name = "NOME=VALOR")]
    vars: Vec<String>,
    /// Credencial do cofre usada por este equipamento (senão vale a do
    /// grupo)
    #[arg(long)]
    credential: Option<String>,
    /// Credencial só para um protocolo, ex.: --credential-for snmp=comunidade
    /// (pode repetir)
    #[arg(long = "credential-for", value_name = "PROTOCOLO=CREDENCIAL")]
    protocol_credentials: Vec<String>,
}

#[derive(Args)]
pub struct DeviceEdit {
    name: String,
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    platform: Option<String>,
    /// Tipo de dispositivo
    #[arg(long, conflicts_with = "unset_kind")]
    kind: Option<String>,
    /// Tira o tipo próprio (passa a valer o do grupo)
    #[arg(long)]
    unset_kind: bool,
    /// Define a porta de um protocolo, ex.: --port ssh=2222
    #[arg(long = "port", value_name = "PROTOCOLO=PORTA")]
    ports: Vec<String>,
    /// Volta o protocolo para a porta padrão
    #[arg(long = "unset-port", value_name = "PROTOCOLO")]
    unset_ports: Vec<String>,
    /// Coloca no grupo (vai para o fim da lista)
    #[arg(long = "add-group")]
    add_groups: Vec<String>,
    /// Tira do grupo
    #[arg(long = "remove-group")]
    remove_groups: Vec<String>,
    #[arg(long = "add-tag")]
    add_tags: Vec<String>,
    #[arg(long = "remove-tag")]
    remove_tags: Vec<String>,
    /// Define uma variável
    #[arg(long = "var", value_name = "NOME=VALOR")]
    vars: Vec<String>,
    /// Remove uma variável
    #[arg(long = "unset-var", value_name = "NOME")]
    unset_vars: Vec<String>,
    /// Usa esta credencial do cofre
    #[arg(long, conflicts_with = "no_credential")]
    credential: Option<String>,
    /// Tira a credencial própria (passa a valer a do grupo)
    #[arg(long)]
    no_credential: bool,
    /// Credencial só para um protocolo, ex.: --credential-for snmp=comunidade
    #[arg(long = "credential-for", value_name = "PROTOCOLO=CREDENCIAL")]
    protocol_credentials: Vec<String>,
    /// Tira a credencial própria do protocolo
    #[arg(long = "unset-credential-for", value_name = "PROTOCOLO")]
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
            bail!("--port {item:?}: use PROTOCOLO=PORTA, ex.: ssh=2222");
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
            bail!("--credential-for {item:?}: use PROTOCOLO=CREDENCIAL, ex.: snmp=comunidade");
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
            "aviso: plataforma `{platform}` não é um driver embutido (disponíveis: {}); use --drivers-dir no `run`",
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
            println!("equipamento {} cadastrado", args.name);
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
            println!("equipamento {} alterado", args.name);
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
                eprintln!("nenhum equipamento");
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
                        "NOME",
                        "HOST",
                        "TIPO",
                        "PLATAFORMA",
                        "GRUPOS",
                        "TAGS",
                        "CREDENCIAL",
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
                println!("nome:        {}", device.name);
                println!("host:        {}", device.host);
                match &device.kind {
                    Some(kind) => {
                        let label = inventory.kind(kind).await.map(|k| k.label).ok();
                        match label {
                            Some(label) => println!("tipo:        {kind} ({label})"),
                            None => println!("tipo:        {kind}"),
                        }
                    }
                    None => println!("tipo:        -"),
                }
                println!("plataforma:  {}", device.platform);
                if !device.ports.is_empty() {
                    let ports: Vec<_> = device
                        .ports
                        .iter()
                        .map(|(p, n)| format!("{p}={n}"))
                        .collect();
                    println!("portas:      {}", ports.join(", "));
                }
                println!("grupos:      {}", list_or_dash(&device.groups));
                println!("tags:        {}", list_or_dash(&device.tags));
                match (credential, source) {
                    (Some(c), Some(s)) => println!("credencial:  {c} ({s})"),
                    _ => println!("credencial:  - (nenhuma)"),
                }
                for (protocol, (c, s)) in &by_protocol {
                    println!("  {protocol}: {c} ({s})");
                }
                if !device.vars.is_empty() {
                    println!("variáveis (já com as dos grupos):");
                    for (k, v) in &device.vars {
                        println!("  {k} = {v}");
                    }
                }
            }
        }
        DeviceCommand::Remove { name } => {
            inventory.remove_device(&name).await?;
            println!("equipamento {name} removido");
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
    /// Cria um grupo
    Add {
        name: String,
        #[arg(long)]
        description: Option<String>,
        /// Credencial herdada pelos equipamentos do grupo
        #[arg(long)]
        credential: Option<String>,
        /// Tipo de dispositivo herdado pelos membros sem tipo próprio
        #[arg(long)]
        kind: Option<String>,
        /// Credencial de um protocolo herdada pelos membros, ex.:
        /// --credential-for snmp=comunidade
        #[arg(long = "credential-for", value_name = "PROTOCOLO=CREDENCIAL")]
        protocol_credentials: Vec<String>,
        /// Variável herdada, ex.: --var site=sp (pode repetir)
        #[arg(long = "var", value_name = "NOME=VALOR")]
        vars: Vec<String>,
    },
    /// Altera um grupo
    Edit {
        name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, conflicts_with = "no_credential")]
        credential: Option<String>,
        /// Tira a credencial do grupo
        #[arg(long)]
        no_credential: bool,
        #[arg(long, conflicts_with = "unset_kind")]
        kind: Option<String>,
        /// Tira o tipo do grupo
        #[arg(long)]
        unset_kind: bool,
        #[arg(long = "credential-for", value_name = "PROTOCOLO=CREDENCIAL")]
        protocol_credentials: Vec<String>,
        #[arg(long = "unset-credential-for", value_name = "PROTOCOLO")]
        unset_protocol_credentials: Vec<String>,
        #[arg(long = "var", value_name = "NOME=VALOR")]
        vars: Vec<String>,
        #[arg(long = "unset-var", value_name = "NOME")]
        unset_vars: Vec<String>,
    },
    /// Lista os grupos
    List {
        #[arg(long)]
        json: bool,
    },
    /// Mostra um grupo e seus equipamentos
    Show {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Remove um grupo sem equipamentos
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
            println!("grupo {name} criado");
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
            println!("grupo {name} alterado");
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
                eprintln!("nenhum grupo");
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
                    &["NOME", "EQUIPAMENTOS", "TIPO", "CREDENCIAL", "DESCRIÇÃO"],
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
                println!("nome:          {}", group.name);
                if let Some(d) = &group.description {
                    println!("descrição:     {d}");
                }
                println!("tipo:          {}", group.kind.as_deref().unwrap_or("-"));
                println!(
                    "credencial:    {}",
                    group.credential.as_deref().unwrap_or("-")
                );
                for (protocol, c) in &group.protocol_credentials {
                    println!("  {protocol}: {c}");
                }
                println!("equipamentos:  {}", list_or_dash(&members));
                if !group.vars.is_empty() {
                    println!("variáveis:");
                    for (k, v) in &group.vars {
                        println!("  {k} = {v}");
                    }
                }
            }
        }
        GroupCommand::Remove { name } => {
            inventory.remove_group(&name).await?;
            println!("grupo {name} removido");
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- tipos de dispositivo -------------------------------------------------

#[derive(Subcommand)]
pub enum KindCommand {
    /// Lista os tipos (embutidos e personalizados) com quantos
    /// equipamentos usam cada um
    List {
        #[arg(long)]
        json: bool,
    },
    /// Mostra um tipo e quem usa
    Show {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Cria um tipo personalizado, ex.: pongate kind add olt_xgs --label "OLT XGS-PON"
    Add {
        name: String,
        /// Nome para mostrar
        #[arg(long)]
        label: String,
        #[arg(long)]
        description: Option<String>,
    },
    /// Altera o nome para mostrar ou a descrição de um tipo personalizado
    Edit {
        name: String,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Remove um tipo personalizado sem uso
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
                table(&["TIPO", "NOME", "EQUIPAMENTOS", "ORIGEM"], rows);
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
                println!("tipo:       {}", kind.name);
                println!("nome:       {}", kind.label);
                if let Some(d) = &kind.description {
                    println!("descrição:  {d}");
                }
                println!("origem:     {}", kind.source);
                println!("usado por:  {}", list_or_dash(&users));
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
            println!("tipo {name} criado");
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
            println!("tipo {name} alterado");
        }
        KindCommand::Remove { name } => {
            inventory.remove_kind(&name).await?;
            println!("tipo {name} removido");
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- credenciais ----------------------------------------------------------

#[derive(Clone, Copy, ValueEnum)]
pub enum CredentialType {
    /// Usuário e senha (com senha de enable opcional)
    Password,
    /// Chave privada SSH
    Key,
    /// Community SNMP v1/v2c
    SnmpCommunity,
}

#[derive(Subcommand)]
pub enum CredentialCommand {
    /// Guarda uma credencial cifrada no cofre. Os segredos vêm das
    /// variáveis de ambiente ou são pedidos no terminal, nunca de argumentos
    Add(CredentialAdd),
    /// Lista as credenciais (sem segredos)
    List {
        #[arg(long)]
        json: bool,
    },
    /// Mostra o tipo e o usuário de uma credencial (segredos mascarados)
    Show { name: String },
    /// Remove uma credencial sem uso
    Remove { name: String },
}

#[derive(Args)]
pub struct CredentialAdd {
    name: String,
    #[arg(long = "type", value_enum, default_value_t = CredentialType::Password)]
    kind: CredentialType,
    /// Usuário (password e key)
    #[arg(short, long)]
    username: Option<String>,
    /// Arquivo da chave privada (type key)
    #[arg(long, value_name = "ARQUIVO")]
    private_key: Option<PathBuf>,
    /// Pede também a senha de enable (se PONGATE_ENABLE_PASSWORD não
    /// estiver definida)
    #[arg(long)]
    enable: bool,
    /// Substitui uma credencial existente (troca de senha)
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
        bail!("defina {env} (não há terminal para perguntar)");
    }
    let value = rpassword::prompt_password(format!("{prompt}: "))
        .with_context(|| format!("não consegui ler {prompt}"))?;
    if value.is_empty() {
        bail!("{prompt} vazia");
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
    let username = || args.username.clone().context("informe o usuário com -u");
    let kind = match args.kind {
        CredentialType::Password => {
            let username = username()?;
            let password = secret("PONGATE_PASSWORD", "Senha")?;
            let enable = match optional_secret("PONGATE_ENABLE_PASSWORD") {
                Some(enable) => Some(enable),
                None if args.enable => Some(secret("PONGATE_ENABLE_PASSWORD", "Senha de enable")?),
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
                .context("informe o arquivo da chave com --private-key")?;
            let private_key = std::fs::read_to_string(path)
                .with_context(|| format!("não consegui ler a chave {}", path.display()))?;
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
                let verb = if created { "guardada" } else { "substituída" };
                println!("credencial {} {verb}", args.name);
            } else {
                inventory.add_credential(&vault, &credential).await?;
                println!("credencial {} guardada", args.name);
            }
        }
        CredentialCommand::List { json } => {
            let credentials = inventory.credentials().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&credentials)?);
            } else if credentials.is_empty() {
                eprintln!("nenhuma credencial");
            } else {
                let rows = credentials
                    .into_iter()
                    .map(|c| vec![c.name, c.kind, c.used_by.to_string()])
                    .collect();
                table(&["NOME", "TIPO", "EM USO"], rows);
            }
        }
        CredentialCommand::Show { name } => {
            let credential = inventory.credential(&store.vault()?, &name).await?;
            println!("nome:     {}", credential.name);
            let mask = |s: &Option<Secret>| if s.is_some() { "***" } else { "-" };
            match &credential.kind {
                CredentialKind::Password {
                    username, enable, ..
                } => {
                    println!("tipo:     password");
                    println!("usuário:  {username}");
                    println!("senha:    ***");
                    println!("enable:   {}", mask(enable));
                }
                CredentialKind::Key {
                    username,
                    passphrase,
                    ..
                } => {
                    println!("tipo:     key");
                    println!("usuário:  {username}");
                    println!("chave:    ***");
                    println!("senha da chave: {}", mask(passphrase));
                }
                CredentialKind::SnmpCommunity { .. } => {
                    println!("tipo:     snmp_community");
                    println!("community: ***");
                }
                CredentialKind::SnmpV3 { username, .. } => {
                    println!("tipo:     snmp_v3");
                    println!("usuário:  {username}");
                }
            }
        }
        CredentialCommand::Remove { name } => {
            inventory.remove_credential(&name).await?;
            println!("credencial {name} removida");
        }
    }
    Ok(ExitCode::SUCCESS)
}

// ---- cofre ----------------------------------------------------------------

#[derive(Subcommand)]
pub enum VaultCommand {
    /// Gera a chave mestra e prepara o banco
    Init,
    /// Mostra banco, origem da chave e se ela confere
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
                            "já existe uma chave em {}; ela não será sobrescrita",
                            path.display()
                        );
                    }
                    let key = MasterKey::generate();
                    key.write_new(&path).with_context(|| {
                        format!("não consegui gravar a chave em {}", path.display())
                    })?;
                    (key, KeySource::File(path))
                }
            };
            let inventory = store.open().await?;
            inventory.verify_key(&Vault::new(&key)).await?;
            println!("banco: {}", pongate_store::redact_url(&store.db_url()?));
            println!("chave: {source}");
            if let KeySource::File(_) = source {
                println!(
                    "Guarde uma cópia da chave em lugar seguro: sem ela as credenciais não podem ser decifradas."
                );
            }
        }
        VaultCommand::Status => {
            let inventory = store.open().await?;
            println!(
                "banco:        {} ({})",
                pongate_store::redact_url(&store.db_url()?),
                inventory.backend()
            );
            println!("equipamentos: {}", inventory.devices().await?.len());
            println!("grupos:       {}", inventory.groups().await?.len());
            println!("credenciais:  {}", inventory.credentials().await?.len());
            match store.master_key() {
                Ok((key, source)) => match inventory.verify_key(&Vault::new(&key)).await {
                    Ok(()) => println!("chave:        ok ({source})"),
                    Err(err) => {
                        println!("chave:        {err} ({source})");
                        return Ok(ExitCode::FAILURE);
                    }
                },
                Err(err) => {
                    println!("chave:        {err}");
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
    /// Exporta grupos e equipamentos em YAML (sem segredos)
    Export {
        /// Arquivo de saída. Padrão: stdout
        #[arg(short, long, value_name = "ARQUIVO")]
        output: Option<PathBuf>,
    },
    /// Cria ou atualiza grupos e equipamentos a partir de um YAML
    Import {
        /// Arquivo YAML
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
                    .with_context(|| format!("não consegui gravar {}", path.display()))?,
                None => print!("{yaml}"),
            }
        }
        InventoryCommand::Import { file } => {
            let source = std::fs::read_to_string(&file)
                .with_context(|| format!("não consegui ler {}", file.display()))?;
            let parsed =
                InventoryFile::from_yaml(&source).with_context(|| format!("{}", file.display()))?;
            for entry in &parsed.devices {
                warn_platform(&entry.device.platform, store);
            }
            let summary = inventory.import(&parsed).await?;
            println!(
                "tipos: {} criados, {} atualizados; grupos: {} criados, {} atualizados; equipamentos: {} criados, {} atualizados",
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
