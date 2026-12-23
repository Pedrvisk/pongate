//! `pongate adapter`: manages WebAssembly and trusted native adapters that
//! add script tags and drivers.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::Subcommand;
use pongate_runner::pongate_adapter_host::{
    self as host, Installed, Limits, Manifest, Permissions, Registry, State,
};
use serde_json::json;

use crate::catalog;
use crate::context::StoreArgs;

#[derive(Subcommand)]
pub enum AdapterCommand {
    /// List bundled adapters (install them by name)
    Available {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Install or upgrade an adapter, prompting for requested permissions
    Install {
        /// Catalog name, package directory, or path to pongate-adapter.toml
        source: PathBuf,
        /// Grant requested permissions without prompting, including in non-interactive sessions
        #[arg(long, short = 'y')]
        yes: bool,
        /// Trust this native executable to run with your account's permissions, without a sandbox
        #[arg(long)]
        trust_native: bool,
    },
    /// List installed adapters
    List {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Show an adapter's tags, drivers, permissions, and settings
    Show {
        name: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Enable an adapter and its script tags
    Enable { name: String },
    /// Disable an adapter without removing it
    Disable { name: String },
    /// Show or change settings (`KEY=VALUE`, or `KEY=` to restore the manifest default)
    Config {
        name: String,
        /// KEY=VALUE pairs
        values: Vec<String>,
    },
    /// Grant additional network, database, or secret permissions
    Allow {
        name: String,
        #[command(flatten)]
        perms: PermArgs,
    },
    /// Revoke permissions granted with `allow`
    Deny {
        name: String,
        #[command(flatten)]
        perms: PermArgs,
    },
    /// Remove an adapter
    Remove {
        name: String,
        /// Skip confirmation
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(clap::Args)]
pub struct PermArgs {
    /// Database `host:port` (repeatable, accepts `*.domain:port` and `host:*`)
    #[arg(long = "db", value_name = "HOST:PORTA")]
    db: Vec<String>,
    /// HTTP(S) destination `host:port` (repeatable)
    #[arg(long = "net", value_name = "HOST:PORTA")]
    net: Vec<String>,
    /// Vault credential name the adapter may use (repeatable)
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

/// Show package details and requested permissions before installation.
fn print_request(manifest: &Manifest) {
    let a = &manifest.adapter;
    println!("adapter:   {} {}", a.name, a.version);
    if !a.description.is_empty() {
        println!("descrição: {}", a.description);
    }
    if let Some(native) = &a.native {
        println!("native:    {native} (not sandboxed)");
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
        AdapterCommand::Install {
            source,
            yes,
            trust_native,
        } => {
            // Prefer a local package over a matching catalog name.
            let name = source.to_string_lossy().into_owned();
            match catalog::find(&name).filter(|_| !source.exists()) {
                Some(entry) => {
                    std::fs::create_dir_all(registry.dir()).with_context(|| {
                        format!("não consegui criar {}", registry.dir().display())
                    })?;
                    let dir = entry.extract(registry.dir())?;
                    let result = install(&registry, &dir, yes, trust_native);
                    let _ = std::fs::remove_dir_all(&dir);
                    result
                }
                None => install(&registry, &source, yes, trust_native),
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
            // Warn immediately if the adapter cannot load with the others.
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

fn install(
    registry: &Registry,
    source: &std::path::Path,
    yes: bool,
    trust_native: bool,
) -> anyhow::Result<ExitCode> {
    let (source_dir, manifest) = Registry::inspect(source)?;
    print_request(&manifest);
    if manifest.adapter.native.is_some() && !trust_native {
        bail!(
            "Native adapters run without a sandbox. Install only from a source you trust and opt in with --trust-native."
        );
    }
    // Verify the candidate before changing the registry.
    let candidate = Installed {
        dir: source_dir,
        manifest: manifest.clone(),
        state: State {
            trusted_native: trust_native,
            ..State::default()
        },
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
    let installed = registry.install_with_trust(source, env!("CARGO_PKG_VERSION"), trust_native)?;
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

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[test]
    fn native_install_requires_explicit_trust_even_with_yes() {
        let source = tempfile::tempdir().unwrap();
        let storage = tempfile::tempdir().unwrap();
        std::fs::write(
            source.path().join("pongate-adapter.toml"),
            "[adapter]\nname = 'sample'\nversion = '1.0.0'\nnative = 'sample.exe'\n[provides]\ntags = ['sample']",
        ).unwrap();
        // Verification must not try to execute this file.
        std::fs::write(source.path().join("sample.exe"), b"not an executable").unwrap();

        let args = [
            "pongate",
            "--adapters-dir",
            storage.path().to_str().unwrap(),
            "adapter",
            "install",
            source.path().to_str().unwrap(),
            "--yes",
        ];
        let cli = crate::Cli::try_parse_from(args).unwrap();
        let err = crate::dispatch(cli).unwrap_err();
        assert!(err.to_string().contains("--trust-native"));
        assert!(Registry::new(storage.path()).list().unwrap().is_empty());

        let cli = crate::Cli::try_parse_from(args.into_iter().chain(["--trust-native"])).unwrap();
        assert_eq!(crate::dispatch(cli).unwrap(), ExitCode::SUCCESS);
        assert!(
            Registry::new(storage.path())
                .get("sample")
                .unwrap()
                .state
                .trusted_native
        );
    }
}
