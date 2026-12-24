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

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::process::ExitCode;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const VERSION: u8 = 1;
const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
struct Request {
    version: u8,
    tag: String,
    body: String,
    attrs: BTreeMap<String, String>,
    vars: Map<String, Value>,
}

#[derive(Serialize)]
struct Output {
    raw: String,
    parsed: Value,
}

#[derive(Serialize)]
struct Reply {
    version: u8,
    #[serde(flatten)]
    result: ReplyBody,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ReplyBody {
    Output(Output),
    Error(&'static str),
}

/// Texto a tratar: a variável de `from` (`raw` se for saída de bloco) ou o
/// corpo da tag.
fn input(request: &Request) -> Result<String, &'static str> {
    let Some(path) = request.attrs.get("from") else {
        return Ok(request.body.clone());
    };
    let mut parts = path.split('.');
    let mut value = request.vars.get(parts.next().unwrap_or_default());
    for part in parts {
        value = value.and_then(|value| value.get(part));
    }
    let value = value.ok_or("variável de origem não existe")?;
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

fn output(raw: String, parsed: Value) -> Output {
    Output { raw, parsed }
}

fn is_up(row: &Map<String, Value>) -> bool {
    row.get("oper_state")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("up"))
}

fn run(op: &str, text: &str) -> Result<Output, &'static str> {
    match op {
        "table" => {
            let rows = table(text);
            Ok(output(format!("{} linha(s)", rows.len()), json!(rows)))
        }
        "kv" | "onu" => {
            let map = key_values(text);
            if map.is_empty() {
                return Err("nenhuma linha `chave : valor`");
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
                None => Err("sem leitura de RSSI na saída"),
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
        _ => Err("op desconhecida (use onus, onu, rssi, alarms, table ou kv)"),
    }
}

fn execute(request: Request) -> Result<Output, &'static str> {
    let op = request.attrs.get("op").map_or("table", String::as_str);
    run(op, &input(&request)?)
}

fn read_frame(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    if input.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut header[1..])?;
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut payload = vec![0; length];
    input.read_exact(&mut payload)?;
    Ok(Some(payload))
}

fn write_reply(output: &mut impl Write, result: Result<Output, &'static str>) -> io::Result<()> {
    let encode = |result| {
        serde_json::to_vec(&Reply {
            version: VERSION,
            result,
        })
    };
    let payload = encode(match result {
        Ok(output) => ReplyBody::Output(output),
        Err(error) => ReplyBody::Error(error),
    })?;
    let payload = if payload.len() > MAX_FRAME {
        encode(ReplyBody::Error("Datacom response exceeds 16 MiB"))?
    } else {
        payload
    };
    output.write_all(&(payload.len() as u32).to_be_bytes())?;
    output.write_all(&payload)?;
    output.flush()
}

fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    while let Some(payload) = read_frame(&mut input)? {
        let reply = match serde_json::from_slice::<Request>(&payload) {
            Ok(request) if request.version == VERSION && request.tag == "datacom" => {
                execute(request)
            }
            Ok(_) => Err("unsupported version or tag"),
            Err(_) => Err("invalid request"),
        };
        write_reply(&mut output, reply)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    if serve(io::stdin().lock(), io::stdout().lock()).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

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
    fn serves_multiple_host_requests_with_structured_replies() {
        let mut request = json!({
            "version": 1, "session": 42, "tag": "datacom",
            "target": { "host": "olt.example", "port": 22, "platform": "datacom_dmos" },
            "body": "RSSI : -19.52", "attrs": { "op": "rssi" },
            "vars": {}, "config": {}, "db": [], "credential": null
        });
        let mut input = Vec::new();
        let mut push = |payload: &[u8]| {
            input.extend((payload.len() as u32).to_be_bytes());
            input.extend(payload);
        };
        push(&serde_json::to_vec(&request).unwrap());
        push(br#"{"version":"private input"}"#);
        request["attrs"] = json!({ "op": "private input" });
        push(&serde_json::to_vec(&request).unwrap());
        request["version"] = json!(2);
        push(&serde_json::to_vec(&request).unwrap());
        request["version"] = json!(1);
        request["attrs"] = json!({ "op": "onu", "from": "previous.onu" });
        request["vars"] = json!({ "previous": { "onu": {
            "raw": "Serial Number : DACM1\nPassword : private input"
        } } });
        push(&serde_json::to_vec(&request).unwrap());

        let mut output = Vec::new();
        serve(input.as_slice(), &mut output).unwrap();
        let mut output = output.as_slice();
        for expected in [
            json!({ "version": 1, "output": { "raw": "-19.52 dBm", "parsed": { "rssi_dbm": -19.52 } } }),
            json!({ "version": 1, "error": "invalid request" }),
            json!({ "version": 1, "error": "op desconhecida (use onus, onu, rssi, alarms, table ou kv)" }),
            json!({ "version": 1, "error": "unsupported version or tag" }),
            json!({ "version": 1, "output": { "raw": "ONU DACM1", "parsed": { "serial_number": "DACM1" } } }),
        ] {
            let payload = read_frame(&mut output).unwrap().unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&payload).unwrap(), expected);
        }
        assert!(read_frame(&mut output).unwrap().is_none());
    }

    #[test]
    fn rejects_incomplete_and_oversized_frames() {
        for mut input in [&[0, 0][..], &[0, 0, 0, 2, b'x']] {
            assert_eq!(
                read_frame(&mut input).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        }
        let header = ((MAX_FRAME + 1) as u32).to_be_bytes();
        assert_eq!(
            read_frame(&mut header.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut reply = Vec::new();
        write_reply(&mut reply, Ok(output("x".repeat(MAX_FRAME), Value::Null))).unwrap();
        let payload = read_frame(&mut reply.as_slice()).unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&payload).unwrap(),
            json!({ "version": 1, "error": "Datacom response exceeds 16 MiB" })
        );
    }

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
