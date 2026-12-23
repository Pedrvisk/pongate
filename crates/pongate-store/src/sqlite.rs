//! SQLite (padrão): um arquivo local, sem servidor.

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};
use sqlx::{AssertSqlSafe, Row};

use crate::runs_sql::{Bind, COLUMNS, order_limit, parse_run, where_clause};
use crate::{
    Collection, Record, Result, RunFilter, RunRow, Store, StoreError, parse_row, sqlx_error,
};

/// O banco guarda hashes das chaves da API e o histórico (com configs dos
/// equipamentos): só o dono lê. Cria o arquivo com 0600 e, se ele já
/// existe com permissão aberta para grupo ou outros, fecha para 0600. O
/// SQLite cria o `-wal` e o `-shm` com a mesma permissão do banco.
#[cfg(unix)]
fn private_file(path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let fail = |e: std::io::Error| {
        StoreError::Backend(format!("failed to prepare {}: {e}", path.display()))
    };
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let meta = std::fs::metadata(path).map_err(fail)?;
            let mode = meta.permissions().mode();
            if mode & 0o077 != 0 && meta.is_file() {
                // Melhor esforço: num arquivo de outro dono (ou pasta só de
                // leitura) não dá para mudar, e o banco abre mesmo assim.
                match std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
                    Ok(()) => tracing::info!(
                        "restricted permissions on {} to 0600 (previously {:o})",
                        path.display(),
                        mode & 0o777
                    ),
                    Err(e) => tracing::warn!(
                        "database {} has permissions {:o}; failed to restrict them to 0600: {e}",
                        path.display(),
                        mode & 0o777
                    ),
                }
            }
            Ok(())
        }
        Err(e) => Err(fail(e)),
    }
}

/// No Windows o arquivo herda a ACL da pasta (o perfil do usuário).
#[cfg(not(unix))]
fn private_file(_path: &std::path::Path) -> Result<()> {
    Ok(())
}

pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let in_memory = url.contains(":memory:");
        let options = if in_memory {
            SqliteConnectOptions::from_str(url).map_err(|e| StoreError::Backend(e.to_string()))?
        } else {
            let path = url
                .strip_prefix("sqlite://")
                .or_else(|| url.strip_prefix("sqlite:"))
                .unwrap_or(url);
            let path = std::path::Path::new(path);
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir).map_err(|e| {
                    StoreError::Backend(format!("failed to create {}: {e}", dir.display()))
                })?;
            }
            private_file(path)?;
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
        };
        let options = options.busy_timeout(Duration::from_secs(5));
        // Banco em memória existe só enquanto a conexão vive: uma conexão
        // fixa, que nunca expira.
        let pool = if in_memory {
            SqlitePoolOptions::new()
                .max_connections(1)
                .min_connections(1)
                .idle_timeout(None)
                .max_lifetime(None)
        } else {
            SqlitePoolOptions::new().max_connections(4)
        }
        .connect_with(options)
        .await
        .map_err(|e| StoreError::Backend(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS pongate_records (
                collection TEXT NOT NULL,
                name TEXT NOT NULL,
                data TEXT NOT NULL,
                PRIMARY KEY (collection, name)
            )",
        )
        .execute(&pool)
        .await
        .map_err(|e| StoreError::Backend(e.to_string()))?;
        for statement in [
            "CREATE TABLE IF NOT EXISTS pongate_runs (
                id TEXT PRIMARY KEY,
                started_at INTEGER NOT NULL,
                device TEXT NOT NULL,
                script TEXT NOT NULL,
                status TEXT NOT NULL,
                trigger_kind TEXT NOT NULL,
                data TEXT NOT NULL
            )",
            "CREATE INDEX IF NOT EXISTS pongate_runs_started ON pongate_runs (started_at)",
            "CREATE INDEX IF NOT EXISTS pongate_runs_device ON pongate_runs (device, started_at)",
        ] {
            sqlx::query(statement)
                .execute(&pool)
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
        }
        Ok(Self { pool })
    }
}

#[async_trait]
impl Store for SqliteStore {
    fn backend(&self) -> &'static str {
        "sqlite"
    }

    async fn get(&self, collection: Collection, name: &str) -> Result<Option<Record>> {
        let row = sqlx::query("SELECT data FROM pongate_records WHERE collection = ? AND name = ?")
            .bind(collection.as_str())
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| sqlx_error(collection, name, e))?;
        row.map(|row| {
            let data: String = row
                .try_get("data")
                .map_err(|e| sqlx_error(collection, name, e))?;
            parse_row(collection, name.to_owned(), &data)
        })
        .transpose()
    }

    async fn list(&self, collection: Collection) -> Result<Vec<Record>> {
        let rows = sqlx::query("SELECT name, data FROM pongate_records WHERE collection = ?")
            .bind(collection.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(|e| sqlx_error(collection, "", e))?;
        let mut out = rows
            .into_iter()
            .map(|row| {
                let name: String = row
                    .try_get("name")
                    .map_err(|e| sqlx_error(collection, "", e))?;
                let data: String = row
                    .try_get("data")
                    .map_err(|e| sqlx_error(collection, &name, e))?;
                parse_row(collection, name, &data)
            })
            .collect::<Result<Vec<_>>>()?;
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn insert(&self, collection: Collection, record: &Record) -> Result<()> {
        sqlx::query("INSERT INTO pongate_records (collection, name, data) VALUES (?, ?, ?)")
            .bind(collection.as_str())
            .bind(&record.name)
            .bind(record.data.to_string())
            .execute(&self.pool)
            .await
            .map_err(|e| sqlx_error(collection, &record.name, e))?;
        Ok(())
    }

    async fn update(&self, collection: Collection, record: &Record) -> Result<bool> {
        let done =
            sqlx::query("UPDATE pongate_records SET data = ? WHERE collection = ? AND name = ?")
                .bind(record.data.to_string())
                .bind(collection.as_str())
                .bind(&record.name)
                .execute(&self.pool)
                .await
                .map_err(|e| sqlx_error(collection, &record.name, e))?;
        Ok(done.rows_affected() > 0)
    }

    async fn delete(&self, collection: Collection, name: &str) -> Result<bool> {
        let done = sqlx::query("DELETE FROM pongate_records WHERE collection = ? AND name = ?")
            .bind(collection.as_str())
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(|e| sqlx_error(collection, name, e))?;
        Ok(done.rows_affected() > 0)
    }

    async fn insert_run(&self, run: &RunRow) -> Result<()> {
        // SQL montado só com constantes do código: os valores vão em bind.
        sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO pongate_runs ({COLUMNS}) VALUES ({})",
            "?, ?, ?, ?, ?, ?, ?"
        )))
        .bind(&run.id)
        .bind(run.started_at)
        .bind(&run.device)
        .bind(&run.script)
        .bind(&run.status)
        .bind(&run.trigger)
        .bind(run.data.to_string())
        .execute(&self.pool)
        .await
        .map_err(|e| run_error(&run.id, e))?;
        Ok(())
    }

    async fn update_run(&self, run: &RunRow) -> Result<bool> {
        let sql = format!(
            "UPDATE pongate_runs SET started_at = {}, device = {}, script = {}, status = {}, \
             trigger_kind = {}, data = {} WHERE id = {}",
            "?", "?", "?", "?", "?", "?", "?"
        );
        let done = sqlx::query(AssertSqlSafe(sql))
            .bind(run.started_at)
            .bind(&run.device)
            .bind(&run.script)
            .bind(&run.status)
            .bind(&run.trigger)
            .bind(run.data.to_string())
            .bind(&run.id)
            .execute(&self.pool)
            .await
            .map_err(|e| run_error(&run.id, e))?;
        Ok(done.rows_affected() > 0)
    }

    async fn get_run(&self, id: &str) -> Result<Option<RunRow>> {
        let sql = format!("SELECT {COLUMNS} FROM pongate_runs WHERE id = {}", "?");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| run_error(id, e))?;
        row.map(|row| decode_run(&row)).transpose()
    }

    async fn list_runs(&self, filter: &RunFilter) -> Result<Vec<RunRow>> {
        let (clause, binds) = where_clause(filter, 1, question);
        let sql = format!(
            "SELECT {COLUMNS} FROM pongate_runs{clause}{}",
            order_limit(filter)
        );
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for bind in binds {
            query = match bind {
                Bind::Text(v) => query.bind(v),
                Bind::Int(v) => query.bind(v),
            };
        }
        let rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(|e| run_error("", e))?;
        rows.iter().map(decode_run).collect()
    }

    async fn count_runs(&self, filter: &RunFilter) -> Result<u64> {
        let (clause, binds) = where_clause(filter, 1, question);
        let sql = format!("SELECT COUNT(*) AS total FROM pongate_runs{clause}");
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for bind in binds {
            query = match bind {
                Bind::Text(v) => query.bind(v),
                Bind::Int(v) => query.bind(v),
            };
        }
        let row = query
            .fetch_one(&self.pool)
            .await
            .map_err(|e| run_error("", e))?;
        let total: i64 = row.try_get("total").map_err(|e| run_error("", e))?;
        Ok(u64::try_from(total).unwrap_or(0))
    }

    async fn delete_runs_before(&self, before: i64) -> Result<u64> {
        let sql = format!("DELETE FROM pongate_runs WHERE started_at < {}", "?");
        let done = sqlx::query(AssertSqlSafe(sql))
            .bind(before)
            .execute(&self.pool)
            .await
            .map_err(|e| run_error("", e))?;
        Ok(done.rows_affected())
    }
}

fn decode_run(row: &sqlx::sqlite::SqliteRow) -> Result<RunRow> {
    let get = |name: &str| -> Result<String> {
        row.try_get::<String, _>(name).map_err(|e| run_error("", e))
    };
    let started_at: i64 = row.try_get("started_at").map_err(|e| run_error("", e))?;
    let id = get("id")?;
    parse_run(
        id,
        started_at,
        get("device")?,
        get("script")?,
        get("status")?,
        get("trigger_kind")?,
        &get("data")?,
    )
}

fn question(_: usize) -> String {
    "?".to_owned()
}

fn run_error(id: &str, err: sqlx::Error) -> StoreError {
    if err
        .as_database_error()
        .is_some_and(|db| db.is_unique_violation())
    {
        return StoreError::Duplicate {
            collection: "runs",
            name: id.to_owned(),
        };
    }
    StoreError::Backend(err.to_string())
}
