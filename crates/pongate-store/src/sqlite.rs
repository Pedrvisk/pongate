//! SQLite (padrão): um arquivo local, sem servidor.

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

use crate::{Collection, Record, Result, Store, StoreError, parse_row, sqlx_error};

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
                    StoreError::Backend(format!("não consegui criar {}: {e}", dir.display()))
                })?;
            }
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
}
