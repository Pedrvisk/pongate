use std::collections::BTreeMap;
use std::str::FromStr;
use std::time::Duration;

use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow};
use sqlx::{Column, ConnectOptions, Row, TypeInfo};

use crate::manifest::net_allows;
use crate::runtime::{
    Loaded,
    bindings_sql::{SqlRequest, SqlResult},
};

const DEFAULT_ROWS: u32 = 1000;
const MAX_ROWS: u32 = 100_000;
const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct SqlConnections {
    open: BTreeMap<String, MySqlConnection>,
}

fn host_port(url: &str) -> Result<(String, u16), String> {
    let rest = url
        .strip_prefix("mysql://")
        .or_else(|| url.strip_prefix("mariadb://"))
        .ok_or("database URL must start with mysql:// or mariadb://")?;
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = if let Some(v6) = host_port.strip_prefix('[') {
        let (host, after) = v6.split_once(']').ok_or("missing `]` after IPv6 address")?;
        (host.to_owned(), after.strip_prefix(':'))
    } else {
        match host_port.rsplit_once(':') {
            Some((h, p)) => (h.to_owned(), Some(p)),
            None => (host_port.to_owned(), None),
        }
    };
    if host.is_empty() {
        return Err("URL do banco sem host".into());
    }
    let port = match port {
        Some(p) => p
            .parse::<u16>()
            .map_err(|_| format!("invalid port `{p}`"))?,
        None => 3306,
    };
    Ok((host, port))
}

impl SqlConnections {
    pub(crate) fn run(
        &mut self,
        adapter: &Loaded,
        request: SqlRequest,
        execute: bool,
    ) -> Result<SqlResult, String> {
        let (host, port) = host_port(&request.url)?;
        if !adapter.db.iter().any(|rule| net_allows(rule, &host, port)) {
            return Err(format!(
                "database {host}:{port} not allowed for adapter {} (pongate adapter allow {} --db {host}:{port})",
                adapter.name, adapter.name
            ));
        }
        let url = request.url.replacen("mariadb://", "mysql://", 1);
        let mut options = MySqlConnectOptions::from_str(&url)
            .map_err(|e| format!("invalid database URL: {e}"))?
            .disable_statement_logging();
        let mut login = String::new();
        if let Some(name) = &request.credential {
            let secret = adapter.secret(name).ok_or_else(|| {
                format!(
                    "credential `{name}` not allowed or not found in the vault (pongate adapter allow {} --secret {name})",
                    adapter.name
                )
            })?;
            if let Some(user) = &secret.username {
                options = options.username(user);
                login.push_str(user);
            }
            options = options.password(&secret.password);
            login.push_str(&format!("@cred:{name}"));
        } else {
            if let Some(user) = &request.username {
                options = options.username(user);
                login.push_str(user);
            }
            if let Some(password) = &request.password {
                options = options.password(password);
                login.push_str(&format!(":{}", password.len()));
            }
        }
        let key = format!("{url}#{login}");
        let timeout = match request.timeout_ms {
            0 => DEFAULT_TIMEOUT,
            ms => Duration::from_millis(u64::from(ms)),
        };
        let max_rows = match request.max_rows {
            0 => DEFAULT_ROWS,
            n => n.min(MAX_ROWS),
        } as usize;
        let params: Vec<Value> = if request.params.trim().is_empty() {
            Vec::new()
        } else {
            match serde_json::from_str(&request.params) {
                Ok(Value::Array(items)) => items,
                _ => return Err("params must be a JSON array".into()),
            }
        };
        let statement = request.statement.clone();
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| "sql called outside the Pongate runtime".to_owned())?;
        let conn = &mut self.open;
        handle
            .block_on(async move {
                let work = async {
                    if !conn.contains_key(&key) {
                        let c = options.connect().await.map_err(|e| e.to_string())?;
                        conn.insert(key.clone(), c);
                    }
                    let Some(c) = conn.get_mut(&key) else {
                        return Err("connection lost".to_owned());
                    };
                    let mut query = sqlx::query(sqlx::AssertSqlSafe(statement.clone()));
                    for p in &params {
                        query = match p {
                            Value::Null => query.bind(None::<String>),
                            Value::Bool(b) => query.bind(*b),
                            Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
                                (Some(i), _, _) => query.bind(i),
                                (None, Some(u), _) => query.bind(u),
                                (_, _, Some(f)) => query.bind(f),
                                _ => query.bind(n.to_string()),
                            },
                            Value::String(s) => query.bind(s.clone()),
                            other => query.bind(other.to_string()),
                        };
                    }
                    if execute {
                        let done = query.execute(&mut *c).await.map_err(|e| e.to_string())?;
                        let id = done.last_insert_id();
                        return Ok(SqlResult {
                            columns: Vec::new(),
                            rows: "[]".to_owned(),
                            affected: done.rows_affected(),
                            last_insert_id: (id > 0).then_some(id),
                            truncated: false,
                        });
                    }
                    let mut stream = query.fetch(&mut *c);
                    let mut columns = Vec::new();
                    let mut rows = Vec::new();
                    let mut bytes = 0usize;
                    let mut truncated = false;
                    while let Some(row) = stream.try_next().await.map_err(|e| e.to_string())? {
                        if columns.is_empty() {
                            columns = row.columns().iter().map(|c| c.name().to_owned()).collect();
                        }
                        if rows.len() == max_rows {
                            truncated = true;
                            break;
                        }
                        let values = row_values(&row);
                        bytes += values.iter().map(|v| v.to_string().len()).sum::<usize>();
                        if bytes > MAX_RESULT_BYTES {
                            truncated = true;
                            break;
                        }
                        rows.push(Value::Array(values));
                    }
                    Ok(SqlResult {
                        columns,
                        rows: Value::Array(rows).to_string(),
                        affected: 0,
                        last_insert_id: None,
                        truncated,
                    })
                };
                match tokio::time::timeout(timeout, work).await {
                    Ok(result) => result,
                    Err(_) => Err(format!(
                        "database did not respond within {} s",
                        timeout.as_secs_f64()
                    )),
                }
            })
            .inspect_err(|_| {
                self.open.clear();
            })
    }
}

fn row_values(row: &MySqlRow) -> Vec<Value> {
    (0..row.columns().len())
        .map(|i| {
            let ty = row.column(i).type_info().name().to_ascii_uppercase();
            decode(row, i, &ty).unwrap_or(Value::Null)
        })
        .collect()
}

fn decode(row: &MySqlRow, i: usize, ty: &str) -> Option<Value> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
    let json = |v: Option<Value>| Some(v.unwrap_or(Value::Null));
    if ty == "NULL" {
        return Some(Value::Null);
    }
    if ty.contains("INT") || ty == "YEAR" || ty == "BOOLEAN" {
        if ty.contains("UNSIGNED") {
            return json(row.try_get::<Option<u64>, _>(i).ok()?.map(Value::from));
        }
        return json(row.try_get::<Option<i64>, _>(i).ok()?.map(Value::from));
    }
    if ty == "FLOAT" || ty == "DOUBLE" {
        return json(row.try_get::<Option<f64>, _>(i).ok()?.map(Value::from));
    }
    if ty == "DECIMAL" {
        return json(
            row.try_get_unchecked::<Option<String>, _>(i)
                .ok()?
                .map(Value::from),
        );
    }
    if ty == "DATETIME" {
        return json(
            row.try_get::<Option<NaiveDateTime>, _>(i)
                .ok()?
                .map(|d| Value::from(d.to_string())),
        );
    }
    if ty == "TIMESTAMP" {
        return json(
            row.try_get::<Option<DateTime<Utc>>, _>(i)
                .ok()?
                .map(|d| Value::from(d.to_rfc3339())),
        );
    }
    if ty == "DATE" {
        return json(
            row.try_get::<Option<NaiveDate>, _>(i)
                .ok()?
                .map(|d| Value::from(d.to_string())),
        );
    }
    if ty == "TIME" {
        return json(
            row.try_get::<Option<NaiveTime>, _>(i)
                .ok()?
                .map(|d| Value::from(d.to_string())),
        );
    }
    if ty == "JSON" {
        return json(row.try_get::<Option<Value>, _>(i).ok()?);
    }
    if let Ok(v) = row.try_get::<Option<String>, _>(i) {
        return json(v.map(Value::from));
    }
    row.try_get_unchecked::<Option<Vec<u8>>, _>(i)
        .ok()
        .map(|v| {
            v.map_or(Value::Null, |b| {
                Value::from(String::from_utf8_lossy(&b).into_owned())
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_port_from_url() {
        assert_eq!(
            host_port("mysql://app:s3nha@10.0.0.5:3307/inv").unwrap(),
            ("10.0.0.5".to_owned(), 3307)
        );
        assert_eq!(
            host_port("mysql://db.local/inv").unwrap(),
            ("db.local".to_owned(), 3306)
        );
        assert_eq!(
            host_port("mariadb://u:p@[::1]:3306/x?ssl-mode=required").unwrap(),
            ("::1".to_owned(), 3306)
        );
        assert_eq!(
            host_port("mysql://u:a@b:c@h:1/x").unwrap(),
            ("h".to_owned(), 1)
        );
        assert!(host_port("postgres://h/x").is_err());
        assert!(host_port("mysql:///x").is_err());
    }
}
