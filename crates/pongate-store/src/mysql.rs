//! MySQL e MariaDB.

use async_trait::async_trait;
use sqlx::Row;
use sqlx::mysql::{MySqlPool, MySqlPoolOptions};

use crate::{Collection, Record, Result, Store, StoreError, parse_row, sqlx_error};

pub struct MysqlStore {
    pool: MySqlPool,
}

impl MysqlStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let pool = MySqlPoolOptions::new()
            .max_connections(8)
            .connect(url)
            .await
            .map_err(|e| StoreError::Backend(e.to_string()))?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS pongate_records (
                collection VARCHAR(32) NOT NULL,
                name VARCHAR(191) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
                data LONGTEXT CHARACTER SET utf8mb4 NOT NULL,
                PRIMARY KEY (collection, name)
            ) DEFAULT CHARSET = utf8mb4",
        )
        .execute(&pool)
        .await
        .map_err(|e| StoreError::Backend(e.to_string()))?;
        Ok(Self { pool })
    }
}

#[async_trait]
impl Store for MysqlStore {
    fn backend(&self) -> &'static str {
        "mysql"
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
        let rows = sqlx::query("SELECT CAST(name AS CHAR CHARACTER SET utf8mb4) AS name, data FROM pongate_records WHERE collection = ?")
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
        // O MySQL conta só as linhas que mudaram: gravar o mesmo conteúdo
        // devolve 0 mesmo com o registro existindo.
        if done.rows_affected() > 0 {
            return Ok(true);
        }
        Ok(self.get(collection, &record.name).await?.is_some())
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
