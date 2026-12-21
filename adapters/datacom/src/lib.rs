//! Adapter Datacom (DmOS) do pongate.
//!
//! O adapter não fala com o equipamento: quem roda os comandos são os
//! blocos `<ssh>`/`<telnet>` (com o driver `datacom_dmos` que o adapter
//! traz) e `<netconf>`. A tag `<datacom>` transforma o texto dessas saídas
//! em JSON para usar no resto do script:
//!
//! ```xml
//! <ssh as="onus">show interface gpon 1/1/1 onu</ssh>
//! <datacom op="onus" from="onus" as="pon"/>
//! <log>{{ pon.structured.down }} ONU(s) fora</log>
//! ```
//!
//! O texto vem do corpo da tag ou da variável de `from` (a saída `raw` de
//! um bloco anterior). Campos `Password` nunca saem no resultado.

use serde_json::{Map, Value, json};

wit_bindgen::generate!({
    path: "../../crates/pongate-adapter-host/wit/adapter.wit",
    world: "adapter",
});

struct Datacom;

fn attr<'a>(request: &'a BlockRequest, name: &str) -> Option<&'a str> {
    request
        .attrs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// Texto a tratar: a variável de `from` (`raw` se for saída de bloco) ou o
/// corpo da tag.
fn input(request: &BlockRequest) -> Result<String, BlockError> {
    let Some(path) = attr(request, "from") else {
        return Ok(request.body.clone());
    };
    let vars: Value = serde_json::from_str(&request.vars)
        .map_err(|e| BlockError::Other(format!("variáveis inválidas: {e}")))?;
    let mut value = &vars;
    for part in path.split('.') {
        value = value
            .get(part)
            .ok_or_else(|| BlockError::Other(format!("variável `{path}` não existe")))?;
    }
    Ok(match value {
        Value::String(s) => s.clone(),
        Value::Object(map) => match map.get("raw") {
            Some(Value::String(raw)) => raw.clone(),
            _ => value.to_string(),
        },
        other => other.to_string(),
    })
}

/// `Rx Power [dBm]` -> `rx_power_dbm`; `Oper State` -> `oper_state`.
fn key(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_end_matches('_').to_owned()
}

/// `N/A` e vazio viram nulo; números viram número (menos os que começam
/// com zero, como um serial `0012`).
fn value(text: &str) -> Value {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("n/a") || text == "-" {
        return Value::Null;
    }
    let digits = text.trim_start_matches('-');
    let leading_zero = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.");
    if !leading_zero
        && let Ok(n) = text.parse::<f64>()
        && n.is_finite()
    {
        if n.fract() == 0.0 && !text.contains('.') && n.abs() < 9.0e15 {
            return json!(n as i64);
        }
        return json!(n);
    }
    Value::String(text.to_owned())
}

fn is_password(key: &str) -> bool {
    key.contains("password") || key.contains("senha")
}

/// Linha só de traços e espaços, com ao menos um traço.
fn is_rule(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.chars().all(|c| c == '-' || c == ' ' || c == '+')
}

/// Tabela com cabeçalho e linha de traços (`---  ------`): as colunas são
/// as faixas de traços. Linhas antes do cabeçalho e linhas vazias saem.
fn table(text: &str) -> Vec<Map<String, Value>> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let Some(rule_at) = lines.iter().position(|l| is_rule(l)) else {
        return Vec::new();
    };
    let Some(header) = rule_at.checked_sub(1).map(|i| lines[i]) else {
        return Vec::new();
    };
    // Faixas [início, fim) de cada coluna; a última vai até o fim da linha.
    let rule = lines[rule_at];
    let mut spans = Vec::new();
    let mut start = None;
    for (i, ch) in rule.char_indices() {
        match (ch == '-', start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                spans.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        spans.push((s, rule.len()));
    }
    let cut = |line: &str, i: usize| -> String {
        let (from, to) = spans[i];
        // Começa no fim da coluna anterior: texto alinhado à direita.
        let from = if i == 0 { 0 } else { spans[i - 1].1.min(from) };
        let to = if i + 1 == spans.len() { line.len() } else { to };
        line.get(from.min(line.len())..to.min(line.len()))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let names: Vec<String> = (0..spans.len()).map(|i| key(&cut(header, i))).collect();
    let mut rows = Vec::new();
    for line in &lines[rule_at + 1..] {
        if line.trim().is_empty() || is_rule(line) {
            continue;
        }
        let mut row = Map::new();
        for (i, name) in names.iter().enumerate() {
            if name.is_empty() || is_password(name) {
                continue;
            }
            row.insert(name.clone(), value(&cut(line, i)));
        }
        rows.push(row);
    }
    rows
}

/// Linhas `Chave : valor`.
fn key_values(text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let k = key(k);
        if k.is_empty() || is_password(&k) {
            continue;
        }
        out.insert(k, value(v));
    }
    out
}

fn output(raw: String, structured: Value) -> BlockOutput {
    BlockOutput {
        raw,
        structured: Some(structured.to_string()),
    }
}

fn is_up(row: &Map<String, Value>) -> bool {
    row.get("oper_state")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("up"))
}

fn run(op: &str, text: &str) -> Result<BlockOutput, BlockError> {
    match op {
        "table" => {
            let rows = table(text);
            Ok(output(format!("{} linha(s)", rows.len()), json!(rows)))
        }
        "kv" | "onu" => {
            let map = key_values(text);
            if map.is_empty() {
                return Err(BlockError::Other("nenhuma linha `chave : valor`".into()));
            }
            let raw = map
                .get("serial_number")
                .and_then(Value::as_str)
                .map(|s| format!("ONU {s}"))
                .unwrap_or_else(|| format!("{} campo(s)", map.len()));
            Ok(output(raw, Value::Object(map)))
        }
        "onus" => {
            let rows = table(text);
            let up = rows.iter().filter(|r| is_up(r)).count();
            let down = rows.len() - up;
            let down_list: Vec<&Map<String, Value>> = rows.iter().filter(|r| !is_up(r)).collect();
            Ok(output(
                format!("{} ONU(s): {up} up, {down} fora", rows.len()),
                json!({
                    "total": rows.len(),
                    "up": up,
                    "down": down,
                    "onus": rows,
                    "down_onus": down_list,
                }),
            ))
        }
        "rssi" => {
            let found = text.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                key(k).starts_with("rssi").then(|| value(v))
            });
            match found {
                Some(v) => Ok(output(
                    v.as_f64().map(|n| format!("{n} dBm")).unwrap_or_default(),
                    json!({ "rssi_dbm": v }),
                )),
                None => Err(BlockError::Device("sem leitura de RSSI na saída".into())),
            }
        }
        "alarms" => {
            let rows = table(text);
            let critical = rows
                .iter()
                .filter(|r| {
                    r.get("severity")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case("critical"))
                })
                .count();
            Ok(output(
                format!("{} alarme(s), {critical} crítico(s)", rows.len()),
                json!({ "total": rows.len(), "critical": critical, "alarms": rows }),
            ))
        }
        other => Err(BlockError::Other(format!(
            "op `{other}` desconhecida (use onus, onu, rssi, alarms, table ou kv)"
        ))),
    }
}

impl Guest for Datacom {
    fn execute(request: BlockRequest) -> Result<BlockOutput, BlockError> {
        let op = attr(&request, "op").unwrap_or("table").to_owned();
        let text = input(&request)?;
        run(&op, &text)
    }
}

export!(Datacom);

#[cfg(test)]
mod tests {
    use super::*;

    const ONUS: &str =
        " ID  Serial Number  Oper State  Last Down Reason  Rx Power [dBm]  Tx Power [dBm]  Name
---  -------------  ----------  ----------------  --------------  --------------  ------------
  0  DACM00001A01   Up          N/A               -19.52          2.10            cliente-joao
  1  DACM00001A02   Down        Dying gasp        N/A             N/A             cliente maria
";

    #[test]
    fn parses_table_by_rule_widths() {
        let rows = table(ONUS);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], json!(0));
        assert_eq!(rows[0]["rx_power_dbm"], json!(-19.52));
        assert_eq!(rows[1]["name"], json!("cliente maria"));
        assert_eq!(rows[1]["rx_power_dbm"], Value::Null);
        assert_eq!(rows[1]["last_down_reason"], json!("Dying gasp"));
    }

    #[test]
    fn key_values_drop_passwords() {
        let map = key_values("Serial Number : DACM1\nPassword : 123\nDistance : 1 [km]\n");
        assert_eq!(map["serial_number"], json!("DACM1"));
        assert_eq!(map["distance"], json!("1 [km]"));
        assert!(!map.contains_key("password"));
    }

    #[test]
    fn values() {
        assert_eq!(value("0012"), json!("0012"));
        assert_eq!(value("-3"), json!(-3));
        assert_eq!(value("0.5"), json!(0.5));
        assert_eq!(value("N/A"), Value::Null);
    }
}
