//! `pongate adapter`: instala, lista, liga/desliga, configura e remove
//! adapters (componentes WebAssembly com tags de script e drivers).

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::Subcommand;
use pongate_runner::pongate_adapter_host::{
    self as host, Installed, Limits, Manifest, Permissions, Registry,
};
use serde_json::json;

use crate::catalog;
use crate::context::StoreArgs;

#[derive(Subcommand)]
pub enum AdapterCommand {
    /// Adapters oficiais que vêm com o pongate (instale pelo nome)
    Available {
        /// Saída em JSON
        #[arg(long)]
        json: bool,
    },
    /// Instala (ou atualiza) um adapter: o nome de um oficial (veja
    /// `available`) ou a pasta com o pongate-adapter.toml. Mostra as
    /// permissões pedidas e pede confirmação
    Install {
        /// Nome do catálogo ou pasta do adapter (ou o caminho do
        /// pongate-adapter.toml)
        source: PathBuf,
        /// Libera as permissões sem perguntar (obrigatório fora de um
        /// terminal quando o adapter pede rede ou segredos)
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Lista os adapters instalados
    List {
        /// Saída em JSON
        #[arg(long)]
        json: bool,
    },
    /// Detalhes de um adapter: tags, drivers, permissões e configuração
    Show {
        name: String,
        /// Saída em JSON
        #[arg(long)]
        json: bool,
    },
    /// Liga um adapter (as tags passam a valer nos scripts)
    Enable { name: String },
    /// Desliga um adapter sem remover
    Disable { name: String },
    /// Mostra ou altera a configuração (CHAVE=VALOR; CHAVE= volta ao
    /// padrão do manifesto)
    Config {
        name: String,
        /// Pares CHAVE=VALOR
        values: Vec<String>,
    },
    /// Libera rede, banco ou segredo a mais para um adapter (ex.: o banco
    /// que o adapter mysql pode acessar)
    Allow {
        name: String,
        #[command(flatten)]
        perms: PermArgs,
    },
    /// Tira o que foi liberado com `allow`
    Deny {
        name: String,
        #[command(flatten)]
        perms: PermArgs,
    },
    /// Remove um adapter
    Remove {
        name: String,
        /// Não pede confirmação
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(clap::Args)]
pub struct PermArgs {
    /// Banco `host:porta` (pode repetir; aceita *.dominio:porta e host:*)
    #[arg(long = "db", value_name = "HOST:PORTA")]
    db: Vec<String>,
    /// Destino HTTP(S) `host:porta` (pode repetir)
    #[arg(long = "net", value_name = "HOST:PORTA")]
    net: Vec<String>,
    /// Credencial do cofre que o adapter pode usar, pelo nome (pode repetir)
    #[arg(long = "secret", value_name = "CREDENCIAL")]
    secret: Vec<String>,
}

impl PermArgs {
    fn permissions(self) -> anyhow::Result<Permissions> {
        let perms = Permissions {
            net: self.net,
            secrets: self.secret,
            db: self.db,
        };
        if perms.is_empty() {
            bail!("informe --db, --net ou --secret");
        }
        Ok(perms)
    }
}

fn info_json(adapter: &Installed) -> serde_json::Value {
    let m = &adapter.manifest;
    json!({
        "name": m.adapter.name,
        "version": m.adapter.version,
        "description": m.adapter.description,
        "enabled": adapter.state.enabled,
        "pongate": m.adapter.pongate,
        "tags": m.provides.tags,
        "drivers": m.provides.drivers,
        "permissions": adapter.permissions(),
        "config": adapter.effective_config(),
        "missing_config": adapter.missing_config(),
    })
}

fn list_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "nenhuma".to_owned()
    } else {
        items.join(", ")
    }
}

/// O que o adapter pede, mostrado antes de instalar.
fn print_request(manifest: &Manifest) {
    let a = &manifest.adapter;
    println!("adapter:   {} {}", a.name, a.version);
    if !a.description.is_empty() {
        println!("descrição: {}", a.description);
    }
    println!("tags:      {}", list_or_none(&manifest.provides.tags));
    println!("drivers:   {}", list_or_none(&manifest.provides.drivers));
    println!("rede:      {}", list_or_none(&manifest.permissions.net));
    println!("segredos:  {}", list_or_none(&manifest.permissions.secrets));
    if !manifest.permissions.db.is_empty() {
        println!("bancos:    {}", list_or_none(&manifest.permissions.db));
    }
}

fn print_installed(adapter: &Installed) {
    print_request(&adapter.manifest);
    println!(
        "situação:  {}",
        if adapter.state.enabled {
            "ligado"
        } else {
            "desligado"
        }
    );
    let allowed = &adapter.state.allowed;
    if !allowed.is_empty() {
        println!("liberado depois (pongate adapter allow):");
        println!("  rede:     {}", list_or_none(&allowed.net));
        println!("  bancos:   {}", list_or_none(&allowed.db));
        println!("  segredos: {}", list_or_none(&allowed.secrets));
    }
    println!("pasta:     {}", adapter.dir.display());
    let config = adapter.effective_config();
    if !adapter.manifest.config.is_empty() {
        println!("configuração:");
        for (key, field) in &adapter.manifest.config {
            let value = config
                .get(key)
                .map(String::as_str)
                .unwrap_or("(não definida)");
            let required = if field.required {
                " (obrigatória)"
            } else {
                ""
            };
            println!("  {key} = {value}{required}");
            if !field.description.is_empty() {
                println!("    {}", field.description);
            }
        }
    }
}

fn ask(question: &str) -> anyhow::Result<bool> {
    eprint!("{question} [s/N] ");
    std::io::stderr().flush().ok();
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "s" | "S" | "sim" | "y" | "yes"))
}

pub fn adapter(command: AdapterCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let registry = store.registry()?;
    match command {
        AdapterCommand::Available { json } => available(&registry, json),
        AdapterCommand::Install { source, yes } => {
            // Nome sem barra que não é uma pasta: adapter do catálogo.
            let name = source.to_string_lossy().into_owned();
            match catalog::find(&name).filter(|_| !source.exists()) {
                Some(entry) => {
                    std::fs::create_dir_all(registry.dir()).with_context(|| {
                        format!("não consegui criar {}", registry.dir().display())
                    })?;
                    let dir = entry.extract(registry.dir())?;
                    let result = install(&registry, &dir, yes);
                    let _ = std::fs::remove_dir_all(&dir);
                    result
                }
                None => install(&registry, &source, yes),
            }
        }
        AdapterCommand::List { json } => {
            let adapters = registry.list()?;
            if json {
                let items: Vec<_> = adapters.iter().map(info_json).collect();
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else if adapters.is_empty() {
                eprintln!("nenhum adapter instalado em {}", registry.dir().display());
            } else {
                for a in &adapters {
                    let m = &a.manifest;
                    println!(
                        "{:<16} {:<10} {:<10} tags: {}",
                        m.adapter.name,
                        m.adapter.version,
                        if a.state.enabled {
                            "ligado"
                        } else {
                            "desligado"
                        },
                        m.provides.tags.join(", ")
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Show { name, json } => {
            let adapter = registry.get(&name)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info_json(&adapter))?);
            } else {
                print_installed(&adapter);
            }
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Enable { name } => {
            registry.set_enabled(&name, true)?;
            // Avisa já se ele não vai carregar junto com os outros.
            if let Err(err) = store.adapters() {
                eprintln!("aviso: {err:#}");
            }
            eprintln!("adapter {name} ligado");
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Disable { name } => {
            registry.set_enabled(&name, false)?;
            eprintln!("adapter {name} desligado");
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Config { name, values } => {
            if values.is_empty() {
                let adapter = registry.get(&name)?;
                for (key, value) in adapter.effective_config() {
                    println!("{key}={value}");
                }
                return Ok(ExitCode::SUCCESS);
            }
            for pair in &values {
                let (key, value) = pair
                    .split_once('=')
                    .with_context(|| format!("`{pair}` não está no formato CHAVE=VALOR"))?;
                let value = (!value.is_empty()).then_some(value);
                registry.set_config(&name, key.trim(), value)?;
            }
            eprintln!("configuração do adapter {name} atualizada");
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Allow { name, perms } => {
            let installed = registry.allow(&name, &perms.permissions()?)?;
            let p = installed.permissions();
            eprintln!(
                "adapter {name}: rede {}; bancos {}; segredos {}",
                list_or_none(&p.net),
                list_or_none(&p.db),
                list_or_none(&p.secrets)
            );
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Deny { name, perms } => {
            let installed = registry.deny(&name, &perms.permissions()?)?;
            let p = installed.permissions();
            eprintln!(
                "adapter {name}: rede {}; bancos {}; segredos {}",
                list_or_none(&p.net),
                list_or_none(&p.db),
                list_or_none(&p.secrets)
            );
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Remove { name, yes } => {
            registry.get(&name)?;
            if !yes {
                if !std::io::stdin().is_terminal() {
                    bail!("confirme com --yes para remover fora de um terminal");
                }
                if !ask(&format!("remover o adapter {name}?"))? {
                    eprintln!("nada foi removido");
                    return Ok(ExitCode::FAILURE);
                }
            }
            registry.remove(&name)?;
            eprintln!("adapter {name} removido");
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn available(registry: &Registry, json: bool) -> anyhow::Result<ExitCode> {
    let mut items = Vec::new();
    for entry in catalog::CATALOG {
        let manifest = entry.manifest()?;
        let installed = registry.get(entry.name).ok();
        items.push((manifest, installed));
    }
    if json {
        let list: Vec<_> = items
            .iter()
            .map(|(m, installed)| {
                json!({
                    "name": m.adapter.name,
                    "version": m.adapter.version,
                    "description": m.adapter.description,
                    "pongate": m.adapter.pongate,
                    "tags": m.provides.tags,
                    "drivers": m.provides.drivers,
                    "permissions": m.permissions,
                    "installed": installed.as_ref().map(|i| i.manifest.adapter.version.clone()),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(ExitCode::SUCCESS);
    }
    for (m, installed) in &items {
        let status = match installed {
            Some(i) if i.manifest.adapter.version == m.adapter.version => "instalado".to_owned(),
            Some(i) => format!("instalado {} (atualize)", i.manifest.adapter.version),
            None => "disponível".to_owned(),
        };
        println!(
            "{:<12} {:<8} {:<24} {}",
            m.adapter.name, m.adapter.version, status, m.adapter.description
        );
    }
    eprintln!("instale com: pongate adapter install <nome>");
    Ok(ExitCode::SUCCESS)
}

fn install(registry: &Registry, source: &std::path::Path, yes: bool) -> anyhow::Result<ExitCode> {
    let (source_dir, manifest) = Registry::inspect(source)?;
    print_request(&manifest);
    // Confere o componente antes de mexer na pasta dos instalados.
    let candidate = Installed {
        dir: source_dir,
        manifest: manifest.clone(),
        state: Default::default(),
    };
    host::verify(&candidate, Limits::default())?;
    let asks_access = !manifest.permissions.is_empty();
    if asks_access && !yes {
        if !std::io::stdin().is_terminal() {
            bail!("o adapter pede rede ou segredos; confirme com --yes fora de um terminal");
        }
        if !ask("liberar essas permissões e instalar?")? {
            eprintln!("nada foi instalado");
            return Ok(ExitCode::FAILURE);
        }
    }
    let installed = registry.install(source, env!("CARGO_PKG_VERSION"))?;
    let missing = installed.missing_config();
    eprintln!(
        "adapter {} {} instalado em {}",
        installed.name(),
        installed.manifest.adapter.version,
        installed.dir.display()
    );
    if !missing.is_empty() {
        eprintln!(
            "falta configurar: {} (pongate adapter config {} {}=...)",
            missing.join(", "),
            installed.name(),
            missing[0]
        );
    }
    for secret in &installed.permissions().secrets {
        eprintln!(
            "o segredo `{secret}` vem da credencial de mesmo nome no cofre (pongate credential add {secret} ...)"
        );
    }
    Ok(ExitCode::SUCCESS)
}
