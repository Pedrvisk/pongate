//! Chaves da API do pongate.
//!
//! Uma chave tem nome, escopo ([`Scope`]: `read`, `run` ou `admin`),
//! expiração opcional e registro do último uso. A chave em si
//! (`pgk_<prefixo>_<segredo>`) só aparece uma vez, na criação: o banco
//! guarda o prefixo (para achar e mostrar) e o SHA-256 dela.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use pongate_history::time;
use pongate_store::{Collection, Record, Store, StoreError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Começo de toda chave.
pub const KEY_PREFIX: &str = "pgk_";

/// Intervalo mínimo entre duas gravações de "último uso" da mesma chave.
const LAST_USED_EVERY_MS: i64 = 60_000;

/// Intervalo mínimo entre duas releituras da lista de chaves quando
/// aparece um prefixo desconhecido. Segura quem manda chaves falsas sem
/// atrasar muito uma chave criada por outro processo (a CLI).
const INDEX_REFRESH: std::time::Duration = std::time::Duration::from_secs(5);

/// Registro em `meta` com o último uso de uma chave. Fica fora do registro
/// da chave para a conferência nunca regravar a chave (e desfazer uma
/// revogação feita ao mesmo tempo).
const LAST_USED_PREFIX: &str = "api_key_used:";

fn last_used_name(key: &str) -> String {
    format!("{LAST_USED_PREFIX}{key}")
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("chave `{0}` não existe")]
    NotFound(String),

    #[error("chave `{0}` já existe")]
    AlreadyExists(String),

    #[error("nome de chave inválido {0:?}: use letras, números, `-`, `_` ou `.`")]
    InvalidName(String),

    #[error("expiração inválida {0:?}: use 30d, 12h, 2w ou uma data (2027-01-31)")]
    InvalidExpiry(String),

    #[error("escopo inválido {0:?}: use read, run ou admin")]
    InvalidScope(String),

    #[error("não consegui gerar uma chave aleatória: {0}")]
    Random(String),

    #[error("dado corrompido em api_keys/{0}")]
    Corrupt(String),

    #[error(transparent)]
    Store(#[from] StoreError),
}

pub type Result<T, E = AuthError> = std::result::Result<T, E>;

/// O que a chave pode fazer. Cada escopo inclui os anteriores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Só consulta: inventário, agendamentos, histórico.
    Read,
    /// Consulta e dispara execuções (scripts e agendamentos).
    Run,
    /// Tudo: cadastro, credenciais, scripts e agendamentos.
    Admin,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Run => "run",
            Scope::Admin => "admin",
        }
    }

    /// `true` quando este escopo cobre `needed`.
    pub fn allows(self, needed: Scope) -> bool {
        self >= needed
    }
}

impl std::str::FromStr for Scope {
    type Err = AuthError;

    fn from_str(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "read" => Ok(Scope::Read),
            "run" => Ok(Scope::Run),
            "admin" => Ok(Scope::Admin),
            other => Err(AuthError::InvalidScope(other.to_owned())),
        }
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Uma chave como fica no banco (sem o segredo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKey {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub scope: Scope,
    /// Começo da chave (`pgk_ab12cd34`), para reconhecer sem o segredo.
    pub prefix: String,
    /// SHA-256 da chave inteira, em hexa. Nunca sai pela API.
    #[serde(default, skip_serializing)]
    pub hash: String,
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at_ms: Option<i64>,
}

/// O registro guardado: [`ApiKey`] com o hash (que a serialização pública
/// esconde).
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    key: ApiKey,
    hash: String,
}

impl ApiKey {
    /// `active`, `expired` ou `revoked`.
    pub fn status(&self, now_ms: i64) -> &'static str {
        if self.revoked_at_ms.is_some() {
            "revoked"
        } else if self.expires_at_ms.is_some_and(|e| e <= now_ms) {
            "expired"
        } else {
            "active"
        }
    }
}

fn hash(key: &str) -> String {
    Sha256::digest(key.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Compara sem parar no primeiro byte diferente.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn random_text(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| AuthError::Random(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(&buf))
}

/// Lê a expiração: duração a partir de agora (`30d`, `12h`, `2w`) ou data
/// UTC (`2027-01-31`).
pub fn parse_expiry(text: &str, now_ms: i64) -> Result<i64> {
    let text = text.trim();
    let invalid = || AuthError::InvalidExpiry(text.to_owned());
    let at = time::parse_instant(text, now_ms).ok_or_else(invalid)?;
    // Duração: o parse conta para trás; aqui é para frente.
    let at = if text.ends_with(|c: char| c.is_ascii_alphabetic()) {
        now_ms + (now_ms - at)
    } else {
        at
    };
    if at <= now_ms {
        return Err(invalid());
    }
    Ok(at)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Quem chamou a API, depois de conferida a chave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub name: String,
    pub scope: Scope,
}

/// Chaves no banco.
pub struct ApiKeys {
    store: Box<dyn Store>,
    /// Última gravação de uso por chave, para gravar no máximo uma vez
    /// por minuto.
    recorded: std::sync::Mutex<std::collections::HashMap<String, i64>>,
    /// Prefixo → nome da chave, para conferir lendo um registro só.
    index: std::sync::Mutex<KeyIndex>,
}

#[derive(Default)]
struct KeyIndex {
    by_prefix: std::collections::HashMap<String, String>,
    loaded_at: Option<std::time::Instant>,
}

impl ApiKeys {
    pub fn new(store: Box<dyn Store>) -> Self {
        Self {
            store,
            recorded: std::sync::Mutex::default(),
            index: std::sync::Mutex::default(),
        }
    }

    /// Último uso gravado em `meta` (`None` se nunca usada).
    async fn last_used(&self, name: &str) -> Result<Option<i64>> {
        Ok(self
            .store
            .get(Collection::Meta, &last_used_name(name))
            .await?
            .and_then(|r| r.data.get("at_ms").and_then(serde_json::Value::as_i64)))
    }

    /// Grava o último uso sem tocar no registro da chave.
    async fn record_use(&self, name: &str, now: i64) -> Result<()> {
        let record = Record::new(last_used_name(name), serde_json::json!({ "at_ms": now }));
        if !self.store.update(Collection::Meta, &record).await? {
            match self.store.insert(Collection::Meta, &record).await {
                // Outra chamada gravou ao mesmo tempo: tanto faz qual ficou.
                Ok(()) | Err(StoreError::Duplicate { .. }) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// Junta o último uso (de `meta`, ou do registro antigo).
    fn with_last_used(mut key: ApiKey, used: Option<i64>) -> ApiKey {
        key.last_used_at_ms = key.last_used_at_ms.max(used);
        key
    }

    pub async fn connect(url: &str) -> Result<Self> {
        Ok(Self::new(pongate_store::connect(url).await?))
    }

    async fn read(&self, name: &str) -> Result<Stored> {
        let record = self
            .store
            .get(Collection::ApiKeys, name)
            .await?
            .ok_or_else(|| AuthError::NotFound(name.to_owned()))?;
        serde_json::from_value(record.data).map_err(|_| AuthError::Corrupt(name.to_owned()))
    }

    async fn write(&self, stored: &Stored) -> Result<()> {
        let data = serde_json::to_value(stored)
            .map_err(|_| AuthError::Corrupt(stored.key.name.clone()))?;
        self.store
            .update(Collection::ApiKeys, &Record::new(&stored.key.name, data))
            .await?;
        Ok(())
    }

    /// Cria uma chave e devolve o registro e a chave em texto, que não é
    /// guardada e não tem como ser vista de novo.
    pub async fn create(
        &self,
        name: &str,
        scope: Scope,
        expires_at_ms: Option<i64>,
        description: Option<String>,
    ) -> Result<(ApiKey, String)> {
        if !valid_name(name) {
            return Err(AuthError::InvalidName(name.to_owned()));
        }
        // Prefixo sem `_` nem `-` para separar sem ambiguidade.
        let prefix: String = random_text(9)?
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(8)
            .collect();
        let prefix = format!("{KEY_PREFIX}{prefix}");
        let secret = format!("{prefix}_{}", random_text(32)?);
        let key = ApiKey {
            name: name.to_owned(),
            description: description.filter(|d| !d.trim().is_empty()),
            scope,
            prefix,
            hash: String::new(),
            created_at_ms: time::now_ms(),
            expires_at_ms,
            last_used_at_ms: None,
            revoked_at_ms: None,
        };
        let stored = Stored {
            key: key.clone(),
            hash: hash(&secret),
        };
        let data =
            serde_json::to_value(&stored).map_err(|_| AuthError::Corrupt(name.to_owned()))?;
        match self
            .store
            .insert(Collection::ApiKeys, &Record::new(name, data))
            .await
        {
            Ok(()) => {
                self.index_lock()
                    .by_prefix
                    .insert(key.prefix.clone(), key.name.clone());
                Ok((key, secret))
            }
            Err(StoreError::Duplicate { .. }) => Err(AuthError::AlreadyExists(name.to_owned())),
            Err(e) => Err(e.into()),
        }
    }

    /// Todas, por nome (sem hash).
    pub async fn list(&self) -> Result<Vec<ApiKey>> {
        let used: std::collections::HashMap<String, i64> = self
            .store
            .list(Collection::Meta)
            .await?
            .into_iter()
            .filter_map(|r| {
                let name = r.name.strip_prefix(LAST_USED_PREFIX)?.to_owned();
                Some((name, r.data.get("at_ms")?.as_i64()?))
            })
            .collect();
        self.store
            .list(Collection::ApiKeys)
            .await?
            .into_iter()
            .map(|r| {
                let name = r.name.clone();
                serde_json::from_value::<Stored>(r.data)
                    .map(|s| {
                        let used = used.get(&s.key.name).copied();
                        Self::with_last_used(s.key, used)
                    })
                    .map_err(|_| AuthError::Corrupt(name))
            })
            .collect()
    }

    pub async fn get(&self, name: &str) -> Result<ApiKey> {
        let key = self.read(name).await?.key;
        let used = self.last_used(name).await?;
        Ok(Self::with_last_used(key, used))
    }

    /// Revoga: a chave para de funcionar, e o registro fica para consulta.
    pub async fn revoke(&self, name: &str) -> Result<()> {
        let mut stored = self.read(name).await?;
        if stored.key.revoked_at_ms.is_none() {
            stored.key.revoked_at_ms = Some(time::now_ms());
            self.write(&stored).await?;
        }
        Ok(())
    }

    /// Apaga o registro.
    pub async fn delete(&self, name: &str) -> Result<()> {
        if self.store.delete(Collection::ApiKeys, name).await? {
            self.index_lock().by_prefix.retain(|_, n| n != name);
            self.store
                .delete(Collection::Meta, &last_used_name(name))
                .await?;
            Ok(())
        } else {
            Err(AuthError::NotFound(name.to_owned()))
        }
    }

    /// Confere a chave apresentada. Devolve quem é, ou `None` para chave
    /// desconhecida, revogada ou vencida. Atualiza o último uso (no máximo
    /// uma gravação por minuto por chave).
    pub async fn verify(&self, presented: &str) -> Result<Option<Caller>> {
        let presented = presented.trim();
        let Some(prefix) = presented
            .strip_prefix(KEY_PREFIX)
            .and_then(|rest| rest.split_once('_'))
            .map(|(p, _)| format!("{KEY_PREFIX}{p}"))
        else {
            return Ok(None);
        };
        let digest = hash(presented);
        let now = time::now_ms();
        let Some(name) = self.name_for(&prefix).await? else {
            return Ok(None);
        };
        // Sempre o registro atual: revogação vale no pedido seguinte.
        let stored = match self.read(&name).await {
            Ok(stored) => stored,
            Err(AuthError::NotFound(_) | AuthError::Corrupt(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        if stored.key.prefix != prefix || !same(&stored.hash, &digest) {
            return Ok(None);
        }
        if stored.key.status(now) != "active" {
            return Ok(None);
        }
        let caller = Caller {
            name: stored.key.name.clone(),
            scope: stored.key.scope,
        };
        let due = {
            let mut recorded = self.recorded.lock().unwrap_or_else(|e| e.into_inner());
            let due = recorded
                .get(&caller.name)
                .is_none_or(|t| now - t >= LAST_USED_EVERY_MS);
            if due {
                recorded.insert(caller.name.clone(), now);
            }
            due
        };
        // Só o registro de uso é gravado; falha aqui não barra a chamada.
        if due && let Err(err) = self.record_use(&caller.name, now).await {
            tracing::warn!(key = %caller.name, "não consegui gravar o último uso: {err}");
        }
        Ok(Some(caller))
    }

    fn index_lock(&self) -> std::sync::MutexGuard<'_, KeyIndex> {
        self.index.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Nome da chave com este prefixo. Prefixo desconhecido relê a lista,
    /// no máximo uma vez a cada [`INDEX_REFRESH`].
    async fn name_for(&self, prefix: &str) -> Result<Option<String>> {
        {
            let index = self.index_lock();
            if let Some(name) = index.by_prefix.get(prefix) {
                return Ok(Some(name.clone()));
            }
            if index
                .loaded_at
                .is_some_and(|at| at.elapsed() < INDEX_REFRESH)
            {
                return Ok(None);
            }
        }
        let mut by_prefix = std::collections::HashMap::new();
        for record in self.store.list(Collection::ApiKeys).await? {
            if let Some(p) = record
                .data
                .get("prefix")
                .and_then(serde_json::Value::as_str)
            {
                by_prefix.insert(p.to_owned(), record.name);
            }
        }
        let mut index = self.index_lock();
        index.by_prefix = by_prefix;
        index.loaded_at = Some(std::time::Instant::now());
        Ok(index.by_prefix.get(prefix).cloned())
    }
}
