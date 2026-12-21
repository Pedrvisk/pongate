//! Adapter MySQL/MariaDB do pongate.
//!
//! ```xml
//! <mysql url="mysql://10.0.0.5:3306/inventario" credential="db_inv"
//!        p1="{{ device.name }}" as="r">
//!   SELECT porta, cliente FROM onus WHERE olt = ?
//! </mysql>
//!
//! <mysql op="exec" p1="{{ device.name }}" p2="{{ pon.structured.down }}">
//!   INSERT INTO coletas (olt, onus_fora) VALUES (?, ?)
//! </mysql>
//! ```
//!
//! Quem conecta é o pongate (função `sql` do host), só nos bancos
//! liberados. Os valores vão como parâmetros (`p1`, `p2` ... ou `params`
//! em JSON), ligados aos `?`: nunca são colados no texto do SQL.

use pongate::adapter::host;
use pongate::adapter::sql::{self, SqlRequest};
use serde_json::{Map, Value, json};

wit_bindgen::generate!({
    path: "../../crates/pongate-adapter-host/wit/adapter.wit",
    world: "adapter",
});

struct Mysql;

fn attr<'a>(request: &'a BlockRequest, name: &str) -> Option<&'a str> {
    request
        .attrs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// Atributo ou, sem ele, a configuração do adapter.
fn setting(request: &BlockRequest, name: &str) -> Option<String> {
    attr(request, name)
        .map(str::to_owned)
        .or_else(|| host::config(name))
        .filter(|v| !v.trim().is_empty())
}

/// `p1`, `p2` ... em ordem numérica, ou a lista JSON de `params`.
fn params(request: &BlockRequest) -> Result<String, BlockError> {
    if let Some(list) = attr(request, "params") {
        return match serde_json::from_str::<Value>(list) {
            Ok(Value::Array(_)) => Ok(list.to_owned()),
            _ => Err(BlockError::Other(
                "params tem que ser uma lista JSON, ex.: [\"olt-1\", 3]".into(),
            )),
        };
    }
    let mut numbered: Vec<(u32, &str)> = request
        .attrs
        .iter()
        .filter_map(|(k, v)| {
            let n = k.strip_prefix('p')?.parse::<u32>().ok()?;
            Some((n, v.as_str()))
        })
        .collect();
    numbered.sort_by_key(|(n, _)| *n);
    for (i, (n, _)) in numbered.iter().enumerate() {
        if *n as usize != i + 1 {
            return Err(BlockError::Other(format!(
                "parâmetros p1, p2 ... sem buraco (falta p{})",
                i + 1
            )));
        }
    }
    let values: Vec<Value> = numbered.into_iter().map(|(_, v)| param(v)).collect();
    Ok(Value::Array(values).to_string())
}

/// Texto do atributo como parâmetro: número fica número (sem perder zero
/// à esquerda), vazio vira NULL, o resto vai como texto.
fn param(text: &str) -> Value {
    if text.is_empty() {
        return Value::Null;
    }
    let digits = text.trim_start_matches('-');
    let leading_zero = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.");
    if !leading_zero && !text.starts_with('+') && !text.contains(['e', 'E']) {
        if let Ok(i) = text.parse::<i64>() {
            return json!(i);
        }
        if let Ok(f) = text.parse::<f64>()
            && f.is_finite()
        {
            return json!(f);
        }
    }
    Value::String(text.to_owned())
}

/// `500ms`, `30s`, `2m` ou segundos.
fn timeout_ms(text: Option<&str>) -> u32 {
    let Some(text) = text.map(str::trim) else {
        return 0;
    };
    let (number, scale) = if let Some(n) = text.strip_suffix("ms") {
        (n, 1.0)
    } else if let Some(n) = text.strip_suffix('s') {
        (n, 1000.0)
    } else if let Some(n) = text.strip_suffix('m') {
        (n, 60_000.0)
    } else {
        (text, 1000.0)
    };
    number
        .trim()
        .parse::<f64>()
        .map(|n| (n * scale).clamp(1.0, f64::from(u32::MAX)) as u32)
        .unwrap_or(0)
}

/// Consulta (devolve linhas) ou comando (muda dados), pela primeira
/// palavra quando `op` não diz.
fn is_query(op: Option<&str>, statement: &str) -> Result<bool, BlockError> {
    match op {
        Some("query") => Ok(true),
        Some("exec") => Ok(false),
        Some(other) => Err(BlockError::Other(format!(
            "op `{other}` desconhecida (use query ou exec)"
        ))),
        None => {
            let first = statement
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            Ok(matches!(
                first.as_str(),
                "SELECT" | "SHOW" | "WITH" | "DESCRIBE" | "DESC" | "EXPLAIN" | "(SELECT"
            ))
        }
    }
}

/// Texto simples para o log: cabeçalho e linhas separadas por ` | `.
fn text_table(columns: &[String], rows: &[Value]) -> String {
    let cell = |v: &Value| match v {
        Value::Null => "NULL".to_owned(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let mut out = columns.join(" | ");
    for row in rows {
        if let Value::Array(values) = row {
            out.push('\n');
            out.push_str(&values.iter().map(cell).collect::<Vec<_>>().join(" | "));
        }
    }
    out
}

impl Guest for Mysql {
    fn execute(request: BlockRequest) -> Result<BlockOutput, BlockError> {
        let statement = request.body.trim().to_owned();
        if statement.is_empty() {
            return Err(BlockError::Other("o corpo da tag é o comando SQL".into()));
        }
        let url = setting(&request, "url").ok_or_else(|| {
            BlockError::Other("falta url (atributo ou pongate adapter config mysql url=...)".into())
        })?;
        let query = is_query(attr(&request, "op"), &statement)?;
        let limit = setting(&request, "limit")
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(1000);
        let wit = SqlRequest {
            url,
            credential: setting(&request, "credential"),
            username: attr(&request, "user")
                .or_else(|| attr(&request, "username"))
                .map(str::to_owned),
            password: attr(&request, "password").map(str::to_owned),
            statement,
            params: params(&request)?,
            max_rows: limit,
            timeout_ms: timeout_ms(attr(&request, "timeout")),
        };
        let result = if query {
            sql::query(&wit)
        } else {
            sql::execute(&wit)
        }
        .map_err(BlockError::Device)?;

        if !query {
            return Ok(BlockOutput {
                raw: format!("{} linha(s) afetada(s)", result.affected),
                structured: Some(
                    json!({
                        "affected": result.affected,
                        "last_insert_id": result.last_insert_id,
                    })
                    .to_string(),
                ),
            });
        }
        let rows: Vec<Value> = serde_json::from_str(&result.rows)
            .map_err(|e| BlockError::Other(format!("linhas inválidas: {e}")))?;
        let objects: Vec<Value> = rows
            .iter()
            .map(|row| {
                let mut map = Map::new();
                if let Value::Array(values) = row {
                    for (name, value) in result.columns.iter().zip(values) {
                        map.insert(name.clone(), value.clone());
                    }
                }
                Value::Object(map)
            })
            .collect();
        Ok(BlockOutput {
            raw: text_table(&result.columns, &rows),
            structured: Some(
                json!({
                    "columns": result.columns,
                    "rows": objects,
                    "count": objects.len(),
                    "truncated": result.truncated,
                    "first": objects.first(),
                })
                .to_string(),
            ),
        })
    }
}

export!(Mysql);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_keep_types() {
        assert_eq!(param("42"), json!(42));
        assert_eq!(param("-1.5"), json!(-1.5));
        assert_eq!(param("007"), json!("007"));
        assert_eq!(param("1e3"), json!("1e3"));
        assert_eq!(param(""), Value::Null);
        assert_eq!(param("olt-1"), json!("olt-1"));
    }

    #[test]
    fn query_or_exec() {
        assert!(is_query(None, "select 1").unwrap());
        assert!(is_query(None, "  SHOW TABLES").unwrap());
        assert!(!is_query(None, "INSERT INTO t VALUES (1)").unwrap());
        assert!(!is_query(Some("exec"), "SELECT 1").unwrap());
        assert!(is_query(Some("x"), "SELECT 1").is_err());
    }

    #[test]
    fn timeouts() {
        assert_eq!(timeout_ms(None), 0);
        assert_eq!(timeout_ms(Some("500ms")), 500);
        assert_eq!(timeout_ms(Some("2s")), 2000);
        assert_eq!(timeout_ms(Some("1m")), 60_000);
        assert_eq!(timeout_ms(Some("3")), 3000);
    }

    #[test]
    fn table_text() {
        let t = text_table(
            &["a".into(), "b".into()],
            &[json!([1, null]), json!(["x", 2.5])],
        );
        assert_eq!(t, "a | b\n1 | NULL\nx | 2.5");
    }
}
