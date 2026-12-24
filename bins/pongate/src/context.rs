//! Onde ficam o banco, a chave mestra e os adapters, e como abrir cada um.

use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::Args;
use pongate_inventory::{Inventory, MasterKey, Vault};
use pongate_runner::pongate_adapter_host::{Adapters, Registry};

/// Opções globais de banco e cofre.
#[derive(Args, Clone, Debug)]
pub struct StoreArgs {
    /// Inventory database: SQLite file path or a `sqlite://`, `postgres://`,
    /// `mysql://`, or `mongodb://` URL. Defaults to pongate.db in the user
    /// data directory
    #[arg(long, global = true, env = "PONGATE_DB", hide_env_values = true)]
    pub db: Option<String>,

    /// Vault master key file. PONGATE_MASTER_KEY (the base64 key) takes
    /// precedence. Defaults to master.key in the user configuration directory
    #[arg(
        long,
        global = true,
        env = "PONGATE_MASTER_KEY_FILE",
        value_name = "FILE"
    )]
    pub master_key_file: Option<PathBuf>,

    /// Installed adapter directory. Defaults to adapters in the user data directory
    #[arg(long, global = true, env = "PONGATE_ADAPTERS_DIR", value_name = "DIR")]
    pub adapters_dir: Option<PathBuf>,

    /// Maximum concurrent native workers per adapter (1-64)
    #[arg(long, global = true, env = "PONGATE_ADAPTER_WORKERS", default_value_t = 4, value_parser = parse_worker_count)]
    pub adapter_workers: usize,
}

/// Parse worker count and reject values outside the supported process limit.
fn parse_worker_count(value: &str) -> Result<usize, String> {
    let workers = value
        .parse::<usize>()
        .map_err(|_| "worker count must be an integer".to_owned())?;
    if (1..=64).contains(&workers) {
        Ok(workers)
    } else {
        Err("worker count must be between 1 and 64".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::parse_worker_count;

    #[test]
    fn worker_count_parser_enforces_bounds() {
        assert_eq!(parse_worker_count("1").unwrap(), 1);
        assert_eq!(parse_worker_count("64").unwrap(), 64);
        for invalid in ["0", "65", "many"] {
            assert!(parse_worker_count(invalid).is_err());
        }
    }
}

/// De onde veio a chave mestra.
#[derive(Debug, Clone)]
pub enum KeySource {
    Env,
    File(PathBuf),
}

impl std::fmt::Display for KeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeySource::Env => f.write_str("PONGATE_MASTER_KEY environment variable"),
            KeySource::File(path) => write!(f, "{}", path.display()),
        }
    }
}

impl StoreArgs {
    pub fn db_url(&self) -> anyhow::Result<String> {
        if let Some(db) = &self.db {
            return Ok(db.clone());
        }
        pongate_runner::config::default_db_url()
            .context("user data directory not found. Set --db or PONGATE_DB")
    }

    pub fn key_path(&self) -> anyhow::Result<PathBuf> {
        if let Some(path) = &self.master_key_file {
            return Ok(path.clone());
        }
        pongate_runner::config::default_key_path()
            .context("user configuration directory not found. Set --master-key-file")
    }

    pub async fn open(&self) -> anyhow::Result<Inventory> {
        let url = self.db_url()?;
        Inventory::connect(&url).await.with_context(|| {
            format!(
                "could not open database {}",
                pongate_store::redact_url(&url)
            )
        })
    }

    /// Chave da variável de ambiente, se existir.
    pub fn env_key() -> anyhow::Result<Option<MasterKey>> {
        pongate_runner::config::env_key().context("PONGATE_MASTER_KEY")
    }

    pub fn master_key(&self) -> anyhow::Result<(MasterKey, KeySource)> {
        if let Some(key) = Self::env_key()? {
            return Ok((key, KeySource::Env));
        }
        let path = self.key_path()?;
        if !path.exists() {
            bail!(
                "master key not found at {} (run `pongate vault init` or set PONGATE_MASTER_KEY)",
                path.display()
            );
        }
        let key = MasterKey::load(&path)
            .with_context(|| format!("could not read master key {}", path.display()))?;
        Ok((key, KeySource::File(path)))
    }

    pub fn vault(&self) -> anyhow::Result<Vault> {
        Ok(Vault::new(&self.master_key()?.0))
    }

    pub fn adapters_path(&self) -> anyhow::Result<PathBuf> {
        if let Some(dir) = &self.adapters_dir {
            return Ok(dir.clone());
        }
        pongate_runner::config::default_adapters_dir()
            .context("user data directory not found. Set --adapters-dir")
    }

    pub fn registry(&self) -> anyhow::Result<Registry> {
        Ok(Registry::new(self.adapters_path()?))
    }

    /// Compila os adapters ligados.
    pub fn adapters(&self) -> anyhow::Result<Adapters> {
        let dir = self.adapters_path()?;
        pongate_runner::load_adapters_with_workers(&dir, self.adapter_workers)
            .with_context(|| format!("could not load adapters from {}", dir.display()))
    }

    /// Adapters ligados, com os segredos liberados já buscados no cofre.
    /// Segredo que falta (ou cofre que não abre) vira aviso.
    pub async fn adapters_with_secrets(&self) -> anyhow::Result<Adapters> {
        let adapters = self.adapters()?;
        if adapters.wanted_secrets().is_empty() {
            return Ok(adapters);
        }
        let opened = async { anyhow::Ok((self.open().await?, self.vault()?)) }.await;
        match opened {
            Ok((inventory, vault)) => {
                for name in
                    pongate_runner::resolve_adapter_secrets(&adapters, &inventory, &vault).await
                {
                    eprintln!(
                        "warning: secret `{name}` granted to an adapter is missing from the vault"
                    );
                }
            }
            Err(err) => eprintln!("warning: could not read adapter secrets: {err:#}"),
        }
        Ok(adapters)
    }
}
