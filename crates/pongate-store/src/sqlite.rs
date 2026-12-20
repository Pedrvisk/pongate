//! SQLite (padrão): um arquivo local, sem servidor.
//!
//! Usa `rusqlite` (SQLite embutido no binário) com uma conexão protegida por
//! mutex; cada operação roda em `spawn_blocking` para não travar o runtime.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};

use crate::{Collection, Record, Result, Store, StoreError, parse_row};

pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

fn backend(err: impl std::fmt::Display) -> StoreError {
    StoreError::Backend(err.to_string())
}

fn sql_error(collection: Collection, name: &str, err: rusqlite::Error) -> StoreError {
    match &err {
        rusqlite::Error::SqliteFailure(e, _) if e.code == ErrorCode::ConstraintViolation => {
            StoreError::Duplicate {
                collection: collection.as_str(),
                name: name.to_owned(),
            }
        }
        _ => backend(err),
    }
}

impl SqliteStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let url = url.to_owned();
        let conn = tokio::task::spawn_blocking(move || open(&url))
            .await
            .map_err(backend)??;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Roda `f` com a conexão numa thread de bloqueio.
    async fn with<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| StoreError::Backend("conexão SQLite envenenada".to_owned()))?;
            f(&guard)
        })
        .await
        .map_err(backend)?
    }
}

fn open(url: &str) -> Result<Connection> {
    let path = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .unwrap_or(url);
    let conn = if path == ":memory:" || path.is_empty() {
        Connection::open_in_memory().map_err(backend)?
    } else {
        let path = Path::new(path);
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| {
                StoreError::Backend(format!("não consegui criar {}: {e}", dir.display()))
            })?;
        }
        let conn = Connection::open(path).map_err(backend)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(backend)?;
        conn
    };
    conn.busy_timeout(Duration::from_secs(5)).map_err(backend)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS pongate_records (
            collection TEXT NOT NULL,
            name TEXT NOT NULL,
            data TEXT NOT NULL,
            PRIMARY KEY (collection, name)
        )",
    )
    .map_err(backend)?;
    Ok(conn)
}

#[async_trait]
impl Store for SqliteStore {
    fn backend(&self) -> &'static str {
        "sqlite"
    }

    async fn get(&self, collection: Collection, name: &str) -> Result<Option<Record>> {
        let name = name.to_owned();
        self.with(move |conn| {
            let data: Option<String> = conn
                .query_row(
                    "SELECT data FROM pongate_records WHERE collection = ?1 AND name = ?2",
                    params![collection.as_str(), name],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| sql_error(collection, &name, e))?;
            data.map(|data| parse_row(collection, name.clone(), &data))
                .transpose()
        })
        .await
    }

    async fn list(&self, collection: Collection) -> Result<Vec<Record>> {
        self.with(move |conn| {
            let mut stmt = conn
                .prepare("SELECT name, data FROM pongate_records WHERE collection = ?1")
                .map_err(backend)?;
            let rows = stmt
                .query_map(params![collection.as_str()], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(backend)?;
            let mut out = Vec::new();
            for row in rows {
                let (name, data) = row.map_err(backend)?;
                out.push(parse_row(collection, name, &data)?);
            }
            out.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(out)
        })
        .await
    }

    async fn insert(&self, collection: Collection, record: &Record) -> Result<()> {
        let name = record.name.clone();
        let data = record.data.to_string();
        self.with(move |conn| {
            conn.execute(
                "INSERT INTO pongate_records (collection, name, data) VALUES (?1, ?2, ?3)",
                params![collection.as_str(), name, data],
            )
            .map_err(|e| sql_error(collection, &name, e))?;
            Ok(())
        })
        .await
    }

    async fn update(&self, collection: Collection, record: &Record) -> Result<bool> {
        let name = record.name.clone();
        let data = record.data.to_string();
        self.with(move |conn| {
            let changed = conn
                .execute(
                    "UPDATE pongate_records SET data = ?1 WHERE collection = ?2 AND name = ?3",
                    params![data, collection.as_str(), name],
                )
                .map_err(|e| sql_error(collection, &name, e))?;
            Ok(changed > 0)
        })
        .await
    }

    async fn delete(&self, collection: Collection, name: &str) -> Result<bool> {
        let name = name.to_owned();
        self.with(move |conn| {
            let changed = conn
                .execute(
                    "DELETE FROM pongate_records WHERE collection = ?1 AND name = ?2",
                    params![collection.as_str(), name],
                )
                .map_err(|e| sql_error(collection, &name, e))?;
            Ok(changed > 0)
        })
        .await
    }
}
