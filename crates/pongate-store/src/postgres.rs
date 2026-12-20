//! PostgreSQL.

use async_trait::async_trait;
use sqlx::Row;
use sqlx::postgres::{PgPool, PgPoolOptions};

use crate::{Collection, Record, Result, Store, StoreError, parse_row, sqlx_error};

pub struct PostgresStore {
    pool: PgPool,
}

impl PostgresStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(url)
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
impl Store for PostgresStore {
    fn backend(&self) -> &'static str {
        "postgres"
    }

    async fn get(&self, collection: Collection, name: &str) -> Result<Option<Record>> {
        let row =
            sqlx::query("SELECT data FROM pongate_records WHERE collection = $1 AND name = $2")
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
        let rows = sqlx::query("SELECT name, data FROM pongate_records WHERE collection = $1")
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
        sqlx::query("INSERT INTO pongate_records (collection, name, data) VALUES ($1, $2, $3)")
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
            sqlx::query("UPDATE pongate_records SET data = $1 WHERE collection = $2 AND name = $3")
                .bind(record.data.to_string())
                .bind(collection.as_str())
                .bind(&record.name)
                .execute(&self.pool)
                .await
                .map_err(|e| sqlx_error(collection, &record.name, e))?;
        Ok(done.rows_affected() > 0)
    }

    async fn delete(&self, collection: Collection, name: &str) -> Result<bool> {
        let done = sqlx::query("DELETE FROM pongate_records WHERE collection = $1 AND name = $2")
            .bind(collection.as_str())
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(|e| sqlx_error(collection, name, e))?;
        Ok(done.rows_affected() > 0)
    }
}
