//! Persistência do pongate.
//!
//! Tudo o que o pongate guarda passa pela trait [`Store`]: equipamentos,
//! grupos e credenciais cifradas são registros JSON identificados por nome
//! dentro de uma [`Collection`], e o histórico de execuções fica numa
//! tabela própria ([`RunRow`]), com as colunas usadas nos filtros separadas
//! do JSON. A regra de negócio (referências, herança, validação) fica
//! nos crates de cima, então qualquer banco que saiba guardar um documento
//! por chave serve.
//!
//! Bancos suportados, cada um atrás de uma feature:
//!
//! | Feature | URL |
//! | --- | --- |
//! | `sqlite` (padrão) | `sqlite://caminho.db`, `sqlite::memory:` ou só o caminho do arquivo |
//! | `postgres` | `postgres://usuario:senha@host/banco` |
//! | `mysql` | `mysql://usuario:senha@host/banco` (MySQL e MariaDB) |
//! | `mongodb` | `mongodb://host/banco` ou `mongodb+srv://...` |

#[cfg(feature = "mongodb")]
mod mongo;
#[cfg(feature = "mysql")]
mod mysql;
#[cfg(feature = "postgres")]
mod postgres;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
mod runs_sql;
#[cfg(feature = "sqlite")]
mod sqlite;

use async_trait::async_trait;
use serde_json::Value;

/// Agrupamento de registros, como uma tabela.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Collection {
    Devices,
    Groups,
    Credentials,
    /// Metadados internos (versão do esquema, verificação da chave mestra).
    Meta,
    /// Tipos de dispositivo criados pelo usuário (os embutidos e os de
    /// adapters não são gravados).
    DeviceKinds,
    /// Agendamentos (script + alvos + cron).
    Schedules,
    /// Chaves da API (só o hash da chave).
    ApiKeys,
}

impl Collection {
    pub const ALL: [Collection; 7] = [
        Collection::Devices,
        Collection::Groups,
        Collection::Credentials,
        Collection::Meta,
        Collection::DeviceKinds,
        Collection::Schedules,
        Collection::ApiKeys,
    ];

    /// Nome usado no banco.
    pub fn as_str(self) -> &'static str {
        match self {
            Collection::Devices => "devices",
            Collection::Groups => "groups",
            Collection::Credentials => "credentials",
            Collection::Meta => "meta",
            Collection::DeviceKinds => "device_kinds",
            Collection::Schedules => "schedules",
            Collection::ApiKeys => "api_keys",
        }
    }
}

/// Um registro: nome único dentro da coleção e o conteúdo em JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub name: String,
    pub data: Value,
}

impl Record {
    pub fn new(name: impl Into<String>, data: Value) -> Self {
        Self {
            name: name.into(),
            data,
        }
    }
}

/// Uma execução no histórico. `data` tem tudo (passos, saídas, variáveis);
/// os outros campos repetem o que serve para filtrar e ordenar.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRow {
    pub id: String,
    /// Início em milissegundos desde 1970 (UTC).
    pub started_at: i64,
    pub device: String,
    pub script: String,
    /// `running`, `ok` ou `failed`.
    pub status: String,
    /// Origem: `manual`, `schedule` ou `api`.
    pub trigger: String,
    pub data: Value,
}

/// Filtro do histórico. Campos `None` não filtram; `limit` 0 = sem limite.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunFilter {
    pub device: Option<String>,
    pub script: Option<String>,
    pub status: Option<String>,
    pub trigger: Option<String>,
    /// Começou a partir deste instante (ms).
    pub since: Option<i64>,
    /// Começou antes deste instante (ms).
    pub until: Option<i64>,
    /// Id começando com este texto.
    pub id_prefix: Option<String>,
    pub limit: u32,
    pub offset: u32,
}

/// Erros de persistência.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("já existe um registro `{name}` em {collection}")]
    Duplicate {
        collection: &'static str,
        name: String,
    },

    #[error("banco não suportado: {0}")]
    Unsupported(String),

    #[error("erro no banco: {0}")]
    Backend(String),

    #[error("registro inválido em {collection}/{name}: {reason}")]
    Corrupt {
        collection: &'static str,
        name: String,
        reason: String,
    },
}

/// Atalho para `Result<T, StoreError>`.
pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// Interface comum a todos os bancos.
#[async_trait]
pub trait Store: Send + Sync {
    /// Nome do banco (`sqlite`, `postgres`, `mysql`, `mongodb`).
    fn backend(&self) -> &'static str;

    async fn get(&self, collection: Collection, name: &str) -> Result<Option<Record>>;

    /// Todos os registros da coleção, ordenados por nome.
    async fn list(&self, collection: Collection) -> Result<Vec<Record>>;

    /// Cria o registro. Falha com [`StoreError::Duplicate`] se o nome já
    /// existir.
    async fn insert(&self, collection: Collection, record: &Record) -> Result<()>;

    /// Substitui o conteúdo de um registro existente. Devolve `false` se
    /// ele não existir.
    async fn update(&self, collection: Collection, record: &Record) -> Result<bool>;

    /// Remove o registro. Devolve `false` se ele não existir.
    async fn delete(&self, collection: Collection, name: &str) -> Result<bool>;

    /// Grava uma execução nova no histórico.
    async fn insert_run(&self, run: &RunRow) -> Result<()>;

    /// Atualiza uma execução (status, fim, passos). `false` se não existir.
    async fn update_run(&self, run: &RunRow) -> Result<bool>;

    async fn get_run(&self, id: &str) -> Result<Option<RunRow>>;

    /// Execuções que passam no filtro, da mais recente para a mais antiga.
    async fn list_runs(&self, filter: &RunFilter) -> Result<Vec<RunRow>>;

    /// Quantas execuções passam no filtro (ignora `limit` e `offset`).
    async fn count_runs(&self, filter: &RunFilter) -> Result<u64>;

    /// Apaga as execuções que começaram antes de `before` (ms). Devolve
    /// quantas foram apagadas.
    async fn delete_runs_before(&self, before: i64) -> Result<u64>;
}

/// Uma conexão compartilhada: inventário, histórico, agendamentos e chaves
/// podem usar o mesmo pool (`Box::new(shared.clone())`), em vez de abrir
/// um por componente.
#[async_trait]
impl Store for std::sync::Arc<dyn Store> {
    fn backend(&self) -> &'static str {
        (**self).backend()
    }

    async fn get(&self, collection: Collection, name: &str) -> Result<Option<Record>> {
        (**self).get(collection, name).await
    }

    async fn list(&self, collection: Collection) -> Result<Vec<Record>> {
        (**self).list(collection).await
    }

    async fn insert(&self, collection: Collection, record: &Record) -> Result<()> {
        (**self).insert(collection, record).await
    }

    async fn update(&self, collection: Collection, record: &Record) -> Result<bool> {
        (**self).update(collection, record).await
    }

    async fn delete(&self, collection: Collection, name: &str) -> Result<bool> {
        (**self).delete(collection, name).await
    }

    async fn insert_run(&self, run: &RunRow) -> Result<()> {
        (**self).insert_run(run).await
    }

    async fn update_run(&self, run: &RunRow) -> Result<bool> {
        (**self).update_run(run).await
    }

    async fn get_run(&self, id: &str) -> Result<Option<RunRow>> {
        (**self).get_run(id).await
    }

    async fn list_runs(&self, filter: &RunFilter) -> Result<Vec<RunRow>> {
        (**self).list_runs(filter).await
    }

    async fn count_runs(&self, filter: &RunFilter) -> Result<u64> {
        (**self).count_runs(filter).await
    }

    async fn delete_runs_before(&self, before: i64) -> Result<u64> {
        (**self).delete_runs_before(before).await
    }
}

/// Abre o banco uma vez para vários componentes (veja o `impl Store for
/// Arc<dyn Store>`).
pub async fn connect_shared(url: &str) -> Result<std::sync::Arc<dyn Store>> {
    Ok(std::sync::Arc::from(connect(url).await?))
}

/// Bancos compilados neste binário.
pub fn backends() -> Vec<&'static str> {
    let mut out = Vec::new();
    if cfg!(feature = "sqlite") {
        out.push("sqlite");
    }
    if cfg!(feature = "postgres") {
        out.push("postgres");
    }
    if cfg!(feature = "mysql") {
        out.push("mysql");
    }
    if cfg!(feature = "mongodb") {
        out.push("mongodb");
    }
    out
}

/// Abre (e cria, se preciso) o banco indicado pela URL. Um caminho sem
/// esquema é tratado como arquivo SQLite.
pub async fn connect(url: &str) -> Result<Box<dyn Store>> {
    let scheme = url
        .split_once("://")
        .map(|(scheme, _)| scheme)
        .or_else(|| url.strip_prefix("sqlite:").map(|_| "sqlite"))
        .unwrap_or("sqlite");
    // Uma letra só é unidade do Windows (`C:\...`), não esquema.
    let scheme = if scheme.len() == 1 { "sqlite" } else { scheme };
    match scheme {
        "sqlite" => {
            #[cfg(feature = "sqlite")]
            return Ok(Box::new(sqlite::SqliteStore::connect(url).await?));
        }
        "postgres" | "postgresql" => {
            #[cfg(feature = "postgres")]
            return Ok(Box::new(postgres::PostgresStore::connect(url).await?));
        }
        "mysql" | "mariadb" => {
            #[cfg(feature = "mysql")]
            return Ok(Box::new(mysql::MysqlStore::connect(url).await?));
        }
        "mongodb" | "mongodb+srv" => {
            #[cfg(feature = "mongodb")]
            return Ok(Box::new(mongo::MongoStore::connect(url).await?));
        }
        other => {
            return Err(StoreError::Unsupported(format!(
                "esquema `{other}://` desconhecido (use sqlite, postgres, mysql ou mongodb)"
            )));
        }
    }
    #[allow(unreachable_code)]
    Err(StoreError::Unsupported(format!(
        "suporte a `{scheme}` não foi compilado neste binário (disponíveis: {})",
        backends().join(", ")
    )))
}

/// Esconde a senha de uma URL de banco para mensagens e logs.
pub fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    match authority.rsplit_once('@') {
        Some((userinfo, host)) => {
            let user = userinfo.split_once(':').map_or(userinfo, |(user, _)| user);
            format!("{scheme}://{user}:***@{host}{path}")
        }
        None => url.to_owned(),
    }
}

/// Erro de banco sem a URL de conexão (que pode ter senha).
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) fn sqlx_error(collection: Collection, name: &str, err: sqlx::Error) -> StoreError {
    if err
        .as_database_error()
        .is_some_and(|db| db.is_unique_violation())
    {
        return StoreError::Duplicate {
            collection: collection.as_str(),
            name: name.to_owned(),
        };
    }
    StoreError::Backend(err.to_string())
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) fn parse_row(collection: Collection, name: String, data: &str) -> Result<Record> {
    let data = serde_json::from_str(data).map_err(|e| StoreError::Corrupt {
        collection: collection.as_str(),
        name: name.clone(),
        reason: e.to_string(),
    })?;
    Ok(Record { name, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_password() {
        assert_eq!(
            redact_url("postgres://noc:s3cr3t@db:5432/pongate"),
            "postgres://noc:***@db:5432/pongate"
        );
        assert_eq!(
            redact_url("mongodb://u:p@a,b/x?authSource=admin"),
            "mongodb://u:***@a,b/x?authSource=admin"
        );
        assert_eq!(redact_url("/var/lib/pongate.db"), "/var/lib/pongate.db");
        assert_eq!(redact_url("mysql://db/pongate"), "mysql://db/pongate");
    }

    #[tokio::test]
    async fn unknown_scheme() {
        let err = connect("redis://x").await.err().unwrap();
        assert!(err.to_string().contains("redis"), "{err}");
    }
}
