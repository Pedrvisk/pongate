//! Partes do histórico de execuções comuns aos bancos SQL.

use serde_json::Value;

use crate::{RunFilter, RunRow, StoreError};

/// Valor a ligar num parâmetro da consulta.
pub(crate) enum Bind {
    Text(String),
    Int(i64),
}

/// `WHERE ...` do filtro e os valores, na ordem. `placeholder(n)` devolve
/// o marcador do n-ésimo parâmetro (`?` ou `$n`), começando em `first`.
pub(crate) fn where_clause(
    filter: &RunFilter,
    first: usize,
    placeholder: fn(usize) -> String,
) -> (String, Vec<Bind>) {
    let mut parts = Vec::new();
    let mut binds = Vec::new();
    let mut push = |sql: &str, bind: Bind| {
        let marker = placeholder(first + binds.len());
        parts.push(sql.replace('?', &marker));
        binds.push(bind);
    };
    if let Some(v) = &filter.device {
        push("device = ?", Bind::Text(v.clone()));
    }
    if let Some(v) = &filter.script {
        push("script = ?", Bind::Text(v.clone()));
    }
    if let Some(v) = &filter.status {
        push("status = ?", Bind::Text(v.clone()));
    }
    if let Some(v) = &filter.trigger {
        push("trigger_kind = ?", Bind::Text(v.clone()));
    }
    if let Some(v) = filter.since {
        push("started_at >= ?", Bind::Int(v));
    }
    if let Some(v) = filter.until {
        push("started_at < ?", Bind::Int(v));
    }
    if let Some(prefix) = &filter.id_prefix {
        // Ids só têm [0-9a-z-], então não há curinga do LIKE para escapar;
        // mesmo assim, tira `%` e `_` por garantia.
        let clean: String = prefix
            .chars()
            .filter(|c| *c != '%' && *c != '_' && *c != '\\')
            .collect();
        push("id LIKE ?", Bind::Text(format!("{clean}%")));
    }
    let sql = if parts.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", parts.join(" AND "))
    };
    (sql, binds)
}

/// `ORDER BY ... LIMIT ... OFFSET ...` (números, sem parâmetro).
pub(crate) fn order_limit(filter: &RunFilter) -> String {
    let mut sql = " ORDER BY started_at DESC, id DESC".to_owned();
    if filter.limit > 0 {
        sql.push_str(&format!(" LIMIT {}", filter.limit));
        if filter.offset > 0 {
            sql.push_str(&format!(" OFFSET {}", filter.offset));
        }
    } else if filter.offset > 0 {
        // SQLite e MySQL exigem LIMIT antes de OFFSET.
        sql.push_str(&format!(" LIMIT {} OFFSET {}", i64::MAX, filter.offset));
    }
    sql
}

pub(crate) fn parse_run(
    id: String,
    started_at: i64,
    device: String,
    script: String,
    status: String,
    trigger: String,
    data: &str,
) -> Result<RunRow, StoreError> {
    let data: Value = serde_json::from_str(data).map_err(|e| StoreError::Corrupt {
        collection: "runs",
        name: id.clone(),
        reason: e.to_string(),
    })?;
    Ok(RunRow {
        id,
        started_at,
        device,
        script,
        status,
        trigger,
        data,
    })
}

pub(crate) const COLUMNS: &str = "id, started_at, device, script, status, trigger_kind, data";
