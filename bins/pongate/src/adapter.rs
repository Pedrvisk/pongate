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
        /// Install the bundled WASM adapter without contacting GitHub
        #[arg(long)]
        bundled: bool,
        /// Skip the permission prompt for sandboxed adapters
        #[arg(long, short = 'y')]
        yes: bool,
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
    #[arg(long = "db", value_name = "HOST:PORT")]
    db: Vec<String>,
    /// HTTP(S) destination `host:port` (repeatable)
    #[arg(long = "net", value_name = "HOST:PORT")]
    net: Vec<String>,
    /// Vault credential name the adapter may use (repeatable)
    #[arg(long = "secret", value_name = "CREDENTIAL")]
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
            bail!("Specify --db, --net, or --secret");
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
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

/// Show package details and requested permissions before installation.
fn print_request(manifest: &Manifest) {
    let a = &manifest.adapter;
    println!("adapter:   {} {}", a.name, a.version);
    if !a.description.is_empty() {
        println!("description: {}", a.description);
    }
    if let Some(native) = &a.native {
        println!("native:    {native} (not sandboxed)");
    }
    println!("tags:      {}", list_or_none(&manifest.provides.tags));
    println!("drivers:   {}", list_or_none(&manifest.provides.drivers));
    println!("network:   {}", list_or_none(&manifest.permissions.net));
    println!("secrets:   {}", list_or_none(&manifest.permissions.secrets));
    if !manifest.permissions.db.is_empty() {
        println!("databases: {}", list_or_none(&manifest.permissions.db));
    }
}

fn print_installed(adapter: &Installed) {
    print_request(&adapter.manifest);
    println!(
        "status:    {}",
        if adapter.state.enabled {
            "enabled"
        } else {
            "disabled"
        }
    );
    let allowed = &adapter.state.allowed;
    if !allowed.is_empty() {
        println!("Additional grants (pongate adapter allow):");
        println!("  network:   {}", list_or_none(&allowed.net));
        println!("  databases: {}", list_or_none(&allowed.db));
        println!("  secrets:   {}", list_or_none(&allowed.secrets));
    }
    println!("directory: {}", adapter.dir.display());
    let config = adapter.effective_config();
    if !adapter.manifest.config.is_empty() {
        println!("configuration:");
        for (key, field) in &adapter.manifest.config {
            let value = config.get(key).map(String::as_str).unwrap_or("(not set)");
            let required = if field.required { " (required)" } else { "" };
            println!("  {key} = {value}{required}");
            if !field.description.is_empty() {
                println!("    {}", field.description);
            }
        }
    }
}

fn ask(question: &str) -> anyhow::Result<bool> {
    eprint!("{question} [y/N] ");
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
            bundled,
            yes,
        } => {
            if !bundled && source.exists() {
                return install(&registry, &source, yes, None);
            }
            let name = source
                .to_str()
                .filter(|_| source.file_name() == Some(source.as_os_str()));
            if let Some(name) = name {
                if !bundled && let Some(package) = catalog::resolve_remote(name)? {
                    require_native_terminal()?;
                    std::fs::create_dir_all(registry.dir())?;
                    let dir = package.stage(registry.dir())?;
                    return install(&registry, dir.path(), yes, Some(package.origin()));
                }
                if let Some(entry) = catalog::find(name) {
                    let dir = entry.extract()?;
                    return install(&registry, dir.path(), yes, None);
                }
            }
            if bundled {
                bail!("No bundled adapter named {}", source.display());
            }
            if let Some(name) = name {
                bail!("No adapter package named {name:?} is available for this platform");
            }
            install(&registry, &source, yes, None)
        }
        AdapterCommand::List { json } => {
            let adapters = registry.list()?;
            if json {
                let items: Vec<_> = adapters.iter().map(info_json).collect();
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else if adapters.is_empty() {
                eprintln!("No adapters installed in {}", registry.dir().display());
            } else {
                for a in &adapters {
                    let m = &a.manifest;
                    println!(
                        "{:<16} {:<10} {:<10} tags: {}",
                        m.adapter.name,
                        m.adapter.version,
                        if a.state.enabled {
                            "enabled"
                        } else {
                            "disabled"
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
                eprintln!("warning: {err:#}");
            }
            eprintln!("adapter {name} enabled");
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Disable { name } => {
            registry.set_enabled(&name, false)?;
            eprintln!("adapter {name} disabled");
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
                    .with_context(|| format!("`{pair}` is not in KEY=VALUE format"))?;
                let value = (!value.is_empty()).then_some(value);
                registry.set_config(&name, key.trim(), value)?;
            }
            eprintln!("adapter {name} configuration updated");
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Allow { name, perms } => {
            let installed = registry.allow(&name, &perms.permissions()?)?;
            let p = installed.permissions();
            eprintln!(
                "adapter {name}: network {}; databases {}; secrets {}",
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
                "adapter {name}: network {}; databases {}; secrets {}",
                list_or_none(&p.net),
                list_or_none(&p.db),
                list_or_none(&p.secrets)
            );
            Ok(ExitCode::SUCCESS)
        }
        AdapterCommand::Remove { name, yes } => {
            if !yes {
                if !std::io::stdin().is_terminal() {
                    bail!("Confirm removal with --yes outside a terminal");
                }
                if !ask(&format!("Remove adapter {name}?"))? {
                    eprintln!("Nothing removed");
                    return Ok(ExitCode::FAILURE);
                }
            }
            registry.remove(&name)?;
            eprintln!("adapter {name} removed");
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
            Some(i) if i.manifest.adapter.version == m.adapter.version => "installed".to_owned(),
            Some(i) => format!(
                "installed {} (update available)",
                i.manifest.adapter.version
            ),
            None => "available".to_owned(),
        };
        println!(
            "{:<12} {:<8} {:<24} {}",
            m.adapter.name, m.adapter.version, status, m.adapter.description
        );
    }
    eprintln!("Install with: pongate adapter install <name>");
    Ok(ExitCode::SUCCESS)
}

fn require_native_terminal() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        "Native adapter installation requires confirmation in an interactive terminal; --yes does not bypass it"
    );
    Ok(())
}

fn install(
    registry: &Registry,
    source: &std::path::Path,
    yes: bool,
    origin: Option<&str>,
) -> anyhow::Result<ExitCode> {
    let (source_dir, manifest) = Registry::inspect(source)?;
    print_request(&manifest);
    let native = manifest.adapter.native.is_some();
    if native {
        require_native_terminal()?;
        if let Some(origin) = origin {
            eprintln!("Native package: {origin}");
        } else {
            eprintln!("Native package: {}", source_dir.display());
        }
        eprintln!(
            "This executable runs without a sandbox, with your account's permissions. Install it only if you trust its source."
        );
        if !ask(&format!(
            "Trust and install adapter {}?",
            manifest.adapter.name
        ))? {
            eprintln!("Nothing installed");
            return Ok(ExitCode::FAILURE);
        }
    }
    // Verify the candidate before changing the registry.
    let candidate = Installed {
        dir: source_dir,
        manifest: manifest.clone(),
        state: State {
            trusted_native: native,
            ..State::default()
        },
    };
    host::verify(&candidate, Limits::default())?;
    let asks_access = !manifest.permissions.is_empty();
    if !native && asks_access && !yes {
        if !std::io::stdin().is_terminal() {
            bail!("This adapter requests permissions. Confirm with --yes outside a terminal");
        }
        if !ask("Grant these permissions and install?")? {
            eprintln!("Nothing installed");
            return Ok(ExitCode::FAILURE);
        }
    }
    let installed = registry.install_with_trust(source, env!("CARGO_PKG_VERSION"), native)?;
    let missing = installed.missing_config();
    eprintln!(
        "adapter {} {} installed in {}",
        installed.name(),
        installed.manifest.adapter.version,
        installed.dir.display()
    );
    if !missing.is_empty() {
        eprintln!(
            "Missing configuration: {} (pongate adapter config {} {}=...)",
            missing.join(", "),
            installed.name(),
            missing[0]
        );
    }
    for secret in &installed.permissions().secrets {
        eprintln!(
            "Secret `{secret}` uses the vault credential of the same name (pongate credential add {secret} ...)"
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[test]
    fn native_install_requires_terminal_confirmation_even_with_yes() {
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
        assert!(err.to_string().contains("interactive terminal"));
        assert!(Registry::new(storage.path()).list().unwrap().is_empty());
        assert!(crate::Cli::try_parse_from(args.into_iter().chain(["--trust-native"])).is_err());
    }
}
