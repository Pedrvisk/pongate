//! MySQL e MariaDB.

use async_trait::async_trait;
use sqlx::mysql::{MySqlPool, MySqlPoolOptions};
use sqlx::{AssertSqlSafe, Row};

use crate::runs_sql::{Bind, COLUMNS, order_limit, parse_run, where_clause};
use crate::{
    Collection, Record, Result, RunFilter, RunRow, Store, StoreError, parse_row, sqlx_error,
};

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
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS pongate_runs (
                id VARCHAR(64) CHARACTER SET ascii NOT NULL PRIMARY KEY,
                started_at BIGINT NOT NULL,
                device VARCHAR(191) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
                script VARCHAR(191) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
                status VARCHAR(16) NOT NULL,
                trigger_kind VARCHAR(16) NOT NULL,
                data LONGTEXT NOT NULL,
                INDEX pongate_runs_started (started_at),
                INDEX pongate_runs_device (device, started_at)
            ) DEFAULT CHARSET = utf8mb4",
        )
        .execute(&pool)
        .await
        .map_err(|e| StoreError::Backend(e.to_string()))?;
        migrate_run_collation(&pool).await?;
        Ok(Self { pool })
    }
}

/// Até a v0.12.0, `device` e `script` usavam a collation padrão do MySQL,
/// que não diferencia maiúsculas (`--device R1` achava `r1`, ao contrário
/// dos outros bancos). Converte tabelas antigas para `utf8mb4_bin`.
async fn migrate_run_collation(pool: &sqlx::MySqlPool) -> Result<()> {
    let backend = |e: sqlx::Error| StoreError::Backend(e.to_string());
    let old: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM information_schema.COLUMNS \
         WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'pongate_runs' \
         AND COLUMN_NAME IN ('device', 'script') \
         AND COLLATION_NAME <> 'utf8mb4_bin'",
    )
    .fetch_one(pool)
    .await
    .map_err(backend)?;
    if old > 0 {
        sqlx::query(
            "ALTER TABLE pongate_runs \
             MODIFY device VARCHAR(191) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL, \
             MODIFY script VARCHAR(191) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL",
        )
        .execute(pool)
        .await
        .map_err(backend)?;
    }
    Ok(())
}

/// Colunas lidas do histórico. Com `utf8mb4_bin` o sqlx vê `device` e
/// `script` como binário; o CAST devolve texto.
const RUN_COLUMNS: &str = "id, started_at, CAST(device AS CHAR CHARACTER SET utf8mb4) AS device, \
     CAST(script AS CHAR CHARACTER SET utf8mb4) AS script, status, trigger_kind, data";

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
        // O MySQL conta só as linhas que mudaram.
        if done.rows_affected() > 0 {
            return Ok(true);
        }
        Ok(self.get_run(&run.id).await?.is_some())
    }

    async fn get_run(&self, id: &str) -> Result<Option<RunRow>> {
        let sql = format!("SELECT {RUN_COLUMNS} FROM pongate_runs WHERE id = {}", "?");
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
            "SELECT {RUN_COLUMNS} FROM pongate_runs{clause}{}",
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

fn decode_run(row: &sqlx::mysql::MySqlRow) -> Result<RunRow> {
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
