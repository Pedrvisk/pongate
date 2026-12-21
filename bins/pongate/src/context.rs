//! Onde ficam o banco, a chave mestra e os adapters, e como abrir cada um.

use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::Args;
use pongate_inventory::{Inventory, MasterKey, Vault};
use pongate_runner::pongate_adapter_host::{Adapters, Registry};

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

    /// Pasta dos adapters instalados. Padrão: adapters na pasta de dados do
    /// usuário
    #[arg(
        long,
        global = true,
        env = "PONGATE_ADAPTERS_DIR",
        value_name = "PASTA"
    )]
    pub adapters_dir: Option<PathBuf>,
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
        pongate_runner::config::default_db_url()
            .context("não achei a pasta de dados do usuário; informe --db ou PONGATE_DB")
    }

    pub fn key_path(&self) -> anyhow::Result<PathBuf> {
        if let Some(path) = &self.master_key_file {
            return Ok(path.clone());
        }
        pongate_runner::config::default_key_path()
            .context("não achei a pasta de configuração do usuário; informe --master-key-file")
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
        pongate_runner::config::env_key().context("PONGATE_MASTER_KEY")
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

    pub fn adapters_path(&self) -> anyhow::Result<PathBuf> {
        if let Some(dir) = &self.adapters_dir {
            return Ok(dir.clone());
        }
        pongate_runner::config::default_adapters_dir()
            .context("não achei a pasta de dados do usuário; informe --adapters-dir")
    }

    pub fn registry(&self) -> anyhow::Result<Registry> {
        Ok(Registry::new(self.adapters_path()?))
    }

    /// Compila os adapters ligados.
    pub fn adapters(&self) -> anyhow::Result<Adapters> {
        let dir = self.adapters_path()?;
        pongate_runner::load_adapters(&dir)
            .with_context(|| format!("não consegui carregar os adapters de {}", dir.display()))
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
                        "aviso: segredo `{name}` liberado para um adapter não existe no cofre"
                    );
                }
            }
            Err(err) => eprintln!("aviso: não consegui ler os segredos dos adapters: {err:#}"),
        }
        Ok(adapters)
    }
}
