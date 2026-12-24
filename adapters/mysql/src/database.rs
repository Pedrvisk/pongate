use pongate_adapter_sdk::v1::{ReplyOutput, Request};
use std::time::Duration;

use futures_util::TryStreamExt;
use serde_json::{Map, Value, json};
use sqlx::mysql::{MySqlConnectOptions, MySqlPool, MySqlPoolOptions, MySqlRow};
use sqlx::{Column, ConnectOptions, Row, TypeInfo};
use url::Url;

use super::{MAX_FRAME, Result};

const SQL_ERROR: &str = "MySQL operation failed";

// Each worker keeps one session and destination. Stateful SQL requires worker affinity.
pub(super) struct Connection {
    session: u64,
    url: String,
    login: Login,
    pool: MySqlPool,
}

fn db_allows(rule: &str, host: &str, port: u16) -> bool {
    let Some((rule_host, rule_port)) = rule.rsplit_once(':') else {
        return false;
    };
    let port_ok = rule_port == "*" || rule_port.parse::<u16>().ok() == Some(port);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let rule_host = rule_host.to_ascii_lowercase();
    let host_ok = match rule_host.strip_prefix("*.") {
        Some(suffix) => host.ends_with(&format!(".{suffix}")),
        None => host == rule_host,
    };
    port_ok && host_ok
}

fn checked_options(url: &str, rules: &[String]) -> Result<(MySqlConnectOptions, bool)> {
    let invalid = "invalid database URL";
    let rest = url
        .strip_prefix("mysql://")
        .or_else(|| url.strip_prefix("mariadb://"))
        .ok_or(invalid)?;
    let url: Url = format!("mysql://{rest}").parse().map_err(|_| invalid)?;
    let host = match url.host().ok_or(invalid)? {
        url::Host::Ipv6(_) => url.host_str().ok_or(invalid)?.trim_matches(['[', ']']),
        _ => url.host_str().ok_or(invalid)?,
    };
    if host.is_empty() {
        return Err(invalid);
    }
    if !rules
        .iter()
        .any(|rule| db_allows(rule, host, url.port().unwrap_or(3306)))
    {
        return Err("database not allowed for the adapter");
    }
    if url.query_pairs().any(|(key, _)| {
        matches!(
            key.as_ref(),
            "socket" | "ssl-ca" | "sslca" | "ssl-cert" | "sslcert" | "ssl-key" | "sslkey"
        )
    }) {
        return Err("unsupported local connection option");
    }
    let options: MySqlConnectOptions = url.as_str().parse().map_err(|_| invalid)?;
    let has_login = !url.username().is_empty() || url.password().is_some();
    Ok((options.disable_statement_logging(), has_login))
}

#[derive(PartialEq, Eq)]
struct Login {
    username: Option<String>,
    password: Option<String>,
}

fn setting<'a>(request: &'a Request<'_>, name: &str) -> Option<&'a str> {
    request
        .attrs
        .get(name)
        .map(String::as_str)
        .or_else(|| request.config.get(name).map(String::as_str))
        .filter(|value| !value.trim().is_empty())
}

fn attr<'a>(request: &'a Request<'_>, name: &str) -> Option<&'a str> {
    request.attrs.get(name).map(String::as_str)
}

fn resolved_login(
    request: &Request<'_>,
    url_has_login: bool,
    credential: Option<pongate_adapter_sdk::v1::Credential>,
) -> Result<Login> {
    let username = attr(request, "user").or_else(|| attr(request, "username"));
    let password = attr(request, "password");
    if setting(request, "credential").is_some()
        || (!url_has_login && username.is_none() && password.is_none() && credential.is_some())
    {
        let credential = credential.ok_or("credential not allowed or not found in the vault")?;
        return Ok(Login {
            username: credential.username,
            password: Some(credential.password),
        });
    }
    Ok(Login {
        username: username.map(str::to_owned),
        password: password.map(str::to_owned),
    })
}

fn params(request: &Request<'_>) -> Result<Vec<Value>> {
    if let Some(list) = attr(request, "params") {
        return serde_json::from_str(list).map_err(|_| "params tem que ser uma lista JSON");
    }
    let mut numbered: Vec<_> = request
        .attrs
        .iter()
        .filter_map(|(key, value)| Some((key.strip_prefix('p')?.parse::<u32>().ok()?, value)))
        .collect();
    numbered.sort_unstable_by_key(|(index, _)| *index);
    numbered
        .into_iter()
        .enumerate()
        .map(|(index, (number, value))| {
            if number as usize != index + 1 {
                return Err("p1, p2, ... parameters must be consecutive");
            }
            Ok(param(value))
        })
        .collect()
}

fn param(text: &str) -> Value {
    if text.is_empty() {
        return Value::Null;
    }
    let digits = text.trim_start_matches('-');
    let leading_zero = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.");
    if !leading_zero && !text.starts_with('+') && !text.contains(['e', 'E']) {
        if let Ok(number) = text.parse::<i64>() {
            return json!(number);
        }
        if let Ok(number) = text.parse::<f64>()
            && number.is_finite()
        {
            return json!(number);
        }
    }
    json!(text)
}

fn timeout(text: Option<&str>) -> Duration {
    let Some(text) = text.map(str::trim) else {
        return Duration::from_secs(30);
    };
    let (number, scale) = if let Some(number) = text.strip_suffix("ms") {
        (number, 1.0)
    } else if let Some(number) = text.strip_suffix('s') {
        (number, 1000.0)
    } else if let Some(number) = text.strip_suffix('m') {
        (number, 60_000.0)
    } else {
        (text, 1000.0)
    };
    number
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .map_or(Duration::from_secs(30), |n| {
            Duration::from_millis((n * scale).clamp(1.0, f64::from(u32::MAX)) as u64)
        })
}

fn is_query(op: Option<&str>, statement: &str) -> Result<bool> {
    match op {
        Some("query") => Ok(true),
        Some("exec") => Ok(false),
        Some(_) => Err("unknown op (use query or exec)"),
        None => Ok(matches!(
            statement
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase()
                .as_str(),
            "SELECT" | "SHOW" | "WITH" | "DESCRIBE" | "DESC" | "EXPLAIN" | "(SELECT"
        )),
    }
}

pub(super) async fn execute(
    mut request: Request<'_>,
    connection: &mut Option<Connection>,
) -> Result<ReplyOutput> {
    let credential = request.credential.take();
    let statement = request.body.trim();
    if statement.is_empty() {
        return Err("the tag body must contain SQL");
    }
    let url = setting(&request, "url").ok_or("missing url attribute or adapter configuration")?;
    let (mut options, url_has_login) = checked_options(url, &request.db)?;
    let login = resolved_login(&request, url_has_login, credential)?;
    let is_query = is_query(attr(&request, "op"), statement)?;
    let limit = setting(&request, "limit")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1000)
        .min(100_000) as usize;
    let values = params(&request)?;
    let timeout = timeout(attr(&request, "timeout"));
    let work = async {
        if connection
            .as_ref()
            .is_none_or(|c| c.session != request.session || c.url != url || c.login != login)
        {
            if let Some(user) = &login.username {
                options = options.username(user);
            }
            if let Some(password) = &login.password {
                options = options.password(password);
            }
            let pool = MySqlPoolOptions::new()
                .max_connections(1)
                .connect_lazy_with(options);
            *connection = Some(Connection {
                session: request.session,
                url: url.to_owned(),
                login,
                pool,
            });
        }
        let pool = &connection.as_ref().ok_or(SQL_ERROR)?.pool;
        let mut query = sqlx::query(sqlx::AssertSqlSafe(statement));
        for value in values {
            query = match value {
                Value::Null => query.bind(None::<String>),
                Value::Bool(value) => query.bind(value),
                Value::String(value) => query.bind(value),
                Value::Number(value) => match (value.as_i64(), value.as_u64(), value.as_f64()) {
                    (Some(value), _, _) => query.bind(value),
                    (None, Some(value), _) => query.bind(value),
                    (_, _, Some(value)) => query.bind(value),
                    _ => query.bind(value.to_string()),
                },
                other => query.bind(other.to_string()),
            };
        }
        if !is_query {
            let result = query.execute(pool).await.map_err(|_| SQL_ERROR)?;
            let affected = result.rows_affected();
            let id = result.last_insert_id();
            return Ok(ReplyOutput {
                raw: format!("{affected} row(s) affected"),
                parsed: Some(
                    json!({"affected": affected, "last_insert_id": (id > 0).then_some(id)}),
                ),
            });
        }
        let mut stream = query.fetch(pool);
        let mut columns = Vec::new();
        let mut rows = Vec::new();
        let mut raw = String::new();
        let mut bytes = 0;
        let mut truncated = false;
        while let Some(row) = stream.try_next().await.map_err(|_| SQL_ERROR)? {
            if columns.is_empty() {
                columns = row
                    .columns()
                    .iter()
                    .map(|column| column.name().to_owned())
                    .collect();
                raw = columns.join(" | ");
                bytes = 256 + json!(columns).to_string().len() + json!(raw).to_string().len();
            }
            if rows.len() == limit {
                truncated = true;
                break;
            }
            let values: Vec<_> = row
                .columns()
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    decode(&row, index, column.type_info().name()).unwrap_or(Value::Null)
                })
                .collect();
            let mut line = String::from("\n");
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    line.push_str(" | ");
                }
                match value {
                    Value::Null => line.push_str("NULL"),
                    Value::String(text) => line.push_str(text),
                    value => line.push_str(&value.to_string()),
                }
            }
            let object = Value::Object(columns.iter().cloned().zip(values).collect::<Map<_, _>>());
            // Count keys and JSON escapes. The first row also appears in `first`.
            bytes += 1
                + json!(line).to_string().len()
                + object.to_string().len() * if rows.is_empty() { 2 } else { 1 };
            if bytes > MAX_FRAME {
                truncated = true;
                break;
            }
            raw.push_str(&line);
            rows.push(object);
        }
        Ok(ReplyOutput {
            raw,
            parsed: Some(json!({
                "columns": columns, "rows": rows, "count": rows.len(), "truncated": truncated, "first": rows.first(),
            })),
        })
    };
    let result = tokio::time::timeout(timeout, work)
        .await
        .unwrap_or(Err("MySQL operation timed out"));
    if result.is_err() {
        *connection = None;
    }
    result
}

fn decode(row: &MySqlRow, index: usize, ty: &str) -> Option<Value> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
    macro_rules! get {
        ($ty:ty, $map:expr) => {
            row.try_get::<Option<$ty>, _>(index).ok()?.map($map)
        };
    }
    match ty {
        "NULL" => None,
        ty if ty.contains("INT") && ty.contains("UNSIGNED") => get!(u64, Value::from),
        ty if ty.contains("INT") || matches!(ty, "YEAR" | "BOOLEAN") => get!(i64, Value::from),
        "FLOAT" | "DOUBLE" => get!(f64, Value::from),
        "DECIMAL" => row
            .try_get_unchecked::<Option<String>, _>(index)
            .ok()?
            .map(Value::from),
        "DATETIME" => get!(NaiveDateTime, |v| Value::from(v.to_string())),
        "TIMESTAMP" => get!(DateTime<Utc>, |v| Value::from(v.to_rfc3339())),
        "DATE" => get!(NaiveDate, |v| Value::from(v.to_string())),
        "TIME" => get!(NaiveTime, |v| Value::from(v.to_string())),
        "JSON" => get!(Value, std::convert::identity),
        _ => match row.try_get::<Option<String>, _>(index) {
            Ok(value) => value.map(Value::from),
            Err(_) => row
                .try_get_unchecked::<Option<Vec<u8>>, _>(index)
                .ok()?
                .map(|bytes| Value::from(String::from_utf8_lossy(&bytes).into_owned())),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_login_only_fills_missing_credentials() {
        let mut request: Request<'_> = serde_json::from_value(json!({
            "version":1, "session":1, "tag":"mysql", "body":"SELECT 1",
            "target":{"host":"db", "port":3306, "platform":"test"},
            "attrs":{}, "vars":{}, "config":{}, "db":["db:3306"],
            "credential":{"username":"vault", "password":"secret"}
        }))
        .unwrap();
        let resolve = |req: &Request<'_>, url| {
            let (_, has_login) = checked_options(url, &req.db).unwrap();
            resolved_login(req, has_login, req.credential.clone()).unwrap()
        };
        let login = resolve(&request, "mysql://db/test");
        assert_eq!(login.username.as_deref(), Some("vault"));
        assert_eq!(login.password.as_deref(), Some("secret"));
        for url in ["mysql://user@db/test", "mariadb://user:p@db/test"] {
            let login = resolve(&request, url);
            assert!(login.username.is_none() && login.password.is_none());
        }
        request
            .attrs
            .to_mut()
            .insert("password".into(), "inline".into());
        let login = resolve(&request, "mysql://db/test");
        assert!(login.username.is_none());
        assert_eq!(login.password.as_deref(), Some("inline"));
    }

    #[test]
    fn grants_match_host_and_prevent_local_transport() {
        let rules = ["*.example.test:3306".into(), "::1:*".into()];
        assert!(checked_options("mariadb://user:p@DB.Example.Test./inv", &rules).is_ok());
        assert!(checked_options("mysql://[::1]:3307/db", &rules).is_ok());
        assert!(checked_options("mysql://example.test/db", &rules).is_err());
        assert!(checked_options("mysql://db.example.test:3307/db", &rules).is_err());
        assert!(
            checked_options("mysql://db.example.test/db?%73ocket=/tmp/socket", &rules).is_err()
        );
        assert!(checked_options("mysql://db.example.test/db?ssl-ca=ca.pem", &rules).is_err());
        assert!(checked_options("mysql:///db", &["localhost:*".into()]).is_err());
    }

    #[test]
    fn tag_values_match_wasm_conventions() {
        assert_eq!(param("007"), json!("007"));
        assert_eq!(param("1e3"), json!("1e3"));
        assert_eq!(param(""), Value::Null);
        assert_eq!(param("42"), json!(42));
        assert_eq!(is_query(None, "  SHOW TABLES"), Ok(true));
        assert_eq!(is_query(Some("exec"), "SELECT 1"), Ok(false));
        assert_eq!(timeout(Some("500ms")), Duration::from_millis(500));
        assert_eq!(timeout(Some("1m")), Duration::from_secs(60));
    }
}
