//! Onde ficam o banco e a chave mestra, e como abrir os dois.

use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::Args;
use pongate_inventory::{Inventory, MasterKey, Vault};

/// Opções globais de banco e cofre.
#[derive(Args, Clone, Debug)]
pub struct StoreArgs {
    /// Banco do inventário: caminho de arquivo SQLite ou URL `sqlite://`,
    /// `postgres://`, `mysql://` ou `mongodb://`. Padrão: pongate.db na pasta
    /// de dados do usuário
    #[arg(long, global = true, env = "PONGATE_DB", hide_env_values = true)]
    pub db: Option<String>,

    /// Arquivo da chave mestra do cofre. A variável PONGATE_MASTER_KEY (a
    /// chave em base64) tem prioridade. Padrão: master.key na pasta de
    /// configuração do usuário
    #[arg(
        long,
        global = true,
        env = "PONGATE_MASTER_KEY_FILE",
        value_name = "ARQUIVO"
    )]
    pub master_key_file: Option<PathBuf>,
}

/// De onde veio a chave mestra.
pub enum KeySource {
    Env,
    File(PathBuf),
}

impl std::fmt::Display for KeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeySource::Env => f.write_str("variável PONGATE_MASTER_KEY"),
            KeySource::File(path) => write!(f, "{}", path.display()),
        }
    }
}

impl StoreArgs {
    pub fn db_url(&self) -> anyhow::Result<String> {
        if let Some(db) = &self.db {
            return Ok(db.clone());
        }
        let dir = dirs::data_local_dir()
            .context("não achei a pasta de dados do usuário; informe --db ou PONGATE_DB")?;
        Ok(dir
            .join("pongate")
            .join("pongate.db")
            .to_string_lossy()
            .into_owned())
    }

    pub fn key_path(&self) -> anyhow::Result<PathBuf> {
        if let Some(path) = &self.master_key_file {
            return Ok(path.clone());
        }
        let dir = dirs::config_dir()
            .context("não achei a pasta de configuração do usuário; informe --master-key-file")?;
        Ok(dir.join("pongate").join("master.key"))
    }

    pub async fn open(&self) -> anyhow::Result<Inventory> {
        let url = self.db_url()?;
        Inventory::connect(&url).await.with_context(|| {
            format!(
                "não consegui abrir o banco {}",
                pongate_store::redact_url(&url)
            )
        })
    }

    /// Chave da variável de ambiente, se existir.
    pub fn env_key() -> anyhow::Result<Option<MasterKey>> {
        match std::env::var("PONGATE_MASTER_KEY") {
            Ok(text) if !text.trim().is_empty() => Ok(Some(
                MasterKey::from_base64(&text).context("PONGATE_MASTER_KEY")?,
            )),
            _ => Ok(None),
        }
    }

    pub fn master_key(&self) -> anyhow::Result<(MasterKey, KeySource)> {
        if let Some(key) = Self::env_key()? {
            return Ok((key, KeySource::Env));
        }
        let path = self.key_path()?;
        if !path.exists() {
            bail!(
                "chave mestra não encontrada em {} (crie com `pongate vault init` ou defina PONGATE_MASTER_KEY)",
                path.display()
            );
        }
        let key = MasterKey::load(&path)
            .with_context(|| format!("não consegui ler a chave mestra {}", path.display()))?;
        Ok((key, KeySource::File(path)))
    }

    pub fn vault(&self) -> anyhow::Result<Vault> {
        Ok(Vault::new(&self.master_key()?.0))
    }
}
