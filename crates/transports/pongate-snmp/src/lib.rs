//! Transporte SNMP do pongate: v1 e v2c sobre UDP, com BER próprio (sem
//! dependências nativas).
//!
//! A comunidade vem de uma credencial `snmp_community` (do equipamento,
//! do grupo ou indicada só para o protocolo `snmp`). O corpo do bloco tem
//! um OID por linha; no `set`, cada linha é `OID TIPO VALOR`.
//!
//! | Atributo | Padrão | Efeito |
//! | --- | --- | --- |
//! | `op` | `get` | `get`, `get-next`, `walk`, `bulk-walk` ou `set` |
//! | `version` | `2c` | `1` ou `2c` |
//! | `timeout` | 5 s | espera por resposta a cada tentativa (`500ms`, `5s` ...) |
//! | `retries` | 2 | novas tentativas quando não chega resposta |
//! | `max_repetitions` | 10 | linhas por pedido no `bulk-walk` |
//! | `max_rows` | 10000 | limite de linhas de um `walk` |
//!
//! A saída fica em `x.raw` (uma linha `OID = TIPO: valor` por varbind) e em
//! `x.structured`:
//!
//! ```json
//! {
//!   "varbinds": [{ "oid": "1.3.6.1.2.1.1.5.0", "type": "STRING", "value": "R1" }],
//!   "values": { "1.3.6.1.2.1.1.5.0": "R1" },
//!   "value": "R1"
//! }
//! ```
//!
//! `value` só aparece quando há um varbind. No `walk`, cada varbind também
//! tem `index` (o resto do OID depois do OID pedido) e `by_index` junta os
//! valores por índice.

pub mod ber;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use pongate_core::{
    BlockRequest, Credential, CredentialKind, Error, Output, Result, Secret, Target, Transport,
    Vars,
};
use serde_json::{Map, Value as Json, json};
use tokio::net::UdpSocket;

use ber::{Message, Oid, Pdu, PduType, Value, Version};

/// Atributos que o `<snmp>` entende.
const ATTRS: &[&str] = &[
    "op",
    "version",
    "timeout",
    "retries",
    "max_repetitions",
    "max_rows",
    "as",
    "on_error",
];

/// Configuração do transporte SNMP.
#[derive(Debug, Clone)]
pub struct SnmpConfig {
    /// Espera por resposta em cada tentativa.
    pub timeout: Duration,
    /// Novas tentativas quando a resposta não chega (UDP perde pacote).
    pub retries: u32,
    pub max_repetitions: u32,
    pub max_rows: usize,
}

impl Default for SnmpConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            retries: 2,
            max_repetitions: 10,
            max_rows: 10_000,
        }
    }
}

struct Session {
    socket: UdpSocket,
    community: Secret,
    addr: SocketAddr,
}

/// Transporte `<snmp>`.
pub struct SnmpTransport {
    config: SnmpConfig,
    session: Option<Session>,
    next_id: i32,
}

/// Opções de um bloco já validadas.
struct Options {
    version: Version,
    timeout: Duration,
    retries: u32,
    max_repetitions: u32,
    max_rows: usize,
}

impl SnmpTransport {
    pub fn new(config: SnmpConfig) -> Self {
        // Começa num ponto qualquer para não repetir ids entre execuções.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.subsec_nanos());
        Self {
            config,
            session: None,
            next_id: (seed % 1_000_000) as i32 + 1,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.session.is_some()
    }

    fn options(&self, request: &BlockRequest) -> Result<Options> {
        let number = |name: &str, default: u64, max: u64| -> Result<u64> {
            match request.attrs.get(name) {
                None => Ok(default),
                Some(v) => v
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .filter(|n| *n <= max)
                    .ok_or_else(|| Error::Other(format!("{name}=\"{v}\" inválido (0 a {max})"))),
            }
        };
        let version = match request.attrs.get("version").map(|v| v.trim()) {
            None | Some("2c" | "2") => Version::V2c,
            Some("1") => Version::V1,
            Some("3") => {
                return Err(Error::Unsupported(
                    "SNMPv3 ainda não é suportado (use version=\"1\" ou \"2c\")".to_owned(),
                ));
            }
            Some(other) => {
                return Err(Error::Other(format!(
                    "version=\"{other}\" inválida (use 1 ou 2c)"
                )));
            }
        };
        Ok(Options {
            version,
            timeout: request.timeout(self.config.timeout)?,
            retries: number("retries", u64::from(self.config.retries), 10)? as u32,
            max_repetitions: number(
                "max_repetitions",
                u64::from(self.config.max_repetitions),
                1000,
            )?
            .max(1) as u32,
            max_rows: number("max_rows", self.config.max_rows as u64, 10_000_000)? as usize,
        })
    }

    fn request_id(&mut self) -> i32 {
        let id = self.next_id;
        self.next_id = if id >= i32::MAX - 1 { 1 } else { id + 1 };
        id
    }

    /// Manda um PDU e espera a resposta com o mesmo request-id.
    async fn send(
        &mut self,
        kind: PduType,
        varbinds: Vec<(Oid, Value)>,
        options: &Options,
        bulk: (i64, i64),
    ) -> Result<Pdu> {
        let request_id = self.request_id();
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| Error::Other("sessão SNMP não aberta".to_owned()))?;
        let (error_status, error_index) = if kind == PduType::GetBulk {
            bulk
        } else {
            (0, 0)
        };
        let packet = Message {
            version: options.version,
            community: session.community.expose().as_bytes().to_vec(),
            pdu: Pdu {
                kind,
                request_id,
                error_status,
                error_index,
                varbinds,
            },
        }
        .encode();

        let mut buf = vec![0u8; 65_535];
        let connect_error = |e: std::io::Error| Error::Connect {
            target: session.addr.to_string(),
            reason: e.to_string(),
        };
        for attempt in 0..=options.retries {
            session.socket.send(&packet).await.map_err(connect_error)?;
            let deadline = Instant::now() + options.timeout;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let n = match tokio::time::timeout(left, session.socket.recv(&mut buf)).await {
                    Err(_) => break,
                    Ok(Ok(n)) => n,
                    Ok(Err(e)) => return Err(connect_error(e)),
                };
                match Message::decode(&buf[..n]) {
                    Ok(reply)
                        if reply.pdu.request_id == request_id
                            && reply.pdu.kind == PduType::Response =>
                    {
                        return Ok(reply.pdu);
                    }
                    Ok(_) => tracing::debug!("resposta SNMP de outro pedido ignorada"),
                    Err(e) => tracing::debug!(%e, "pacote SNMP ignorado"),
                }
            }
            if attempt < options.retries {
                tracing::debug!(attempt = attempt + 1, "sem resposta SNMP, tentando de novo");
            }
        }
        // Comunidade errada costuma dar silêncio, não erro.
        Err(Error::Timeout(options.timeout * (options.retries + 1)))
    }

    /// Erro do agente (`error-status` diferente de zero).
    fn check(pdu: &Pdu) -> Result<()> {
        if pdu.error_status == 0 {
            return Ok(());
        }
        let name = ber::error_status_name(pdu.error_status);
        let oid = usize::try_from(pdu.error_index)
            .ok()
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| pdu.varbinds.get(i))
            .map(|(oid, _)| format!(" no OID {oid}"))
            .unwrap_or_default();
        Err(Error::Device(format!("{name}{oid}")))
    }

    async fn walk(
        &mut self,
        base: &Oid,
        bulk: bool,
        options: &Options,
    ) -> Result<Vec<(Oid, Value)>> {
        let mut rows = Vec::new();
        let mut current = base.clone();
        'outer: loop {
            let pdu = if bulk {
                self.send(
                    PduType::GetBulk,
                    vec![(current.clone(), Value::Null)],
                    options,
                    (0, i64::from(options.max_repetitions)),
                )
                .await?
            } else {
                self.send(
                    PduType::GetNext,
                    vec![(current.clone(), Value::Null)],
                    options,
                    (0, 0),
                )
                .await?
            };
            // No v1, noSuchName no get-next = fim da MIB.
            if options.version == Version::V1 && pdu.error_status == 2 {
                break;
            }
            Self::check(&pdu)?;
            if pdu.varbinds.is_empty() {
                break;
            }
            for (oid, value) in pdu.varbinds {
                if value == Value::EndOfMibView || !oid.starts_with(base) {
                    break 'outer;
                }
                if oid <= current {
                    return Err(Error::Device(format!(
                        "o agente devolveu OIDs fora de ordem ({oid} depois de {current})"
                    )));
                }
                current = oid.clone();
                rows.push((oid, value));
                if rows.len() >= options.max_rows {
                    tracing::warn!(base = %base, max = options.max_rows, "walk cortado em max_rows");
                    break 'outer;
                }
            }
        }
        // OID de um objeto escalar (ex.: sysName.0): o walk não acha nada
        // abaixo dele, então busca ele mesmo.
        if rows.is_empty() {
            let pdu = self
                .send(
                    PduType::Get,
                    vec![(base.clone(), Value::Null)],
                    options,
                    (0, 0),
                )
                .await?;
            if pdu.error_status == 0 {
                rows.extend(pdu.varbinds.into_iter().filter(|(_, v)| !v.is_exception()));
            }
        }
        Ok(rows)
    }
}

fn parse_oids(body: &str) -> Result<Vec<Oid>> {
    let oids = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.parse::<Oid>().map_err(Error::Other))
        .collect::<Result<Vec<_>>>()?;
    if oids.is_empty() {
        return Err(Error::Other(
            "<snmp> precisa de pelo menos um OID no corpo (um por linha)".to_owned(),
        ));
    }
    Ok(oids)
}

/// Uma linha do `set`: `OID TIPO VALOR`.
fn parse_set_line(line: &str) -> Result<(Oid, Value)> {
    let bad = |why: &str| Error::Other(format!("linha do set {line:?}: {why}"));
    let mut parts = line.splitn(3, char::is_whitespace);
    let oid: Oid = parts
        .next()
        .unwrap_or_default()
        .parse()
        .map_err(|e: String| bad(&e))?;
    let kind = parts.next().unwrap_or_default().trim();
    let raw = parts.next().unwrap_or_default().trim();
    let text = raw
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(raw);
    let number = |max: u64| {
        text.parse::<u64>()
            .ok()
            .filter(|n| *n <= max)
            .ok_or_else(|| bad("número inválido"))
    };
    let u32_max = u64::from(u32::MAX);
    let value = match kind {
        "i" => Value::Integer(text.parse().map_err(|_| bad("inteiro inválido"))?),
        "u" => Value::Gauge32(number(u32_max)? as u32),
        "c" => Value::Counter32(number(u32_max)? as u32),
        "t" => Value::TimeTicks(number(u32_max)? as u32),
        "s" => Value::OctetString(text.as_bytes().to_vec()),
        "x" => {
            let hex: String = text
                .chars()
                .filter(|c| !c.is_whitespace() && *c != ':')
                .collect();
            if !hex.len().is_multiple_of(2) {
                return Err(bad("hexadecimal com número ímpar de dígitos"));
            }
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| bad("hexadecimal inválido"))?;
            Value::OctetString(bytes)
        }
        "a" => {
            let ip: std::net::Ipv4Addr = text.parse().map_err(|_| bad("IPv4 inválido"))?;
            Value::IpAddress(ip.octets())
        }
        "o" => Value::ObjectId(text.parse().map_err(|e: String| bad(&e))?),
        _ => {
            return Err(bad(
                "tipo desconhecido (use i, u, c, t, s, x, a ou o, como no net-snmp)",
            ));
        }
    };
    Ok((oid, value))
}

/// Texto imprimível vira `STRING`; o resto, `Hex-STRING`.
fn octets(bytes: &[u8]) -> (&'static str, String) {
    match std::str::from_utf8(bytes) {
        Ok(text)
            if text
                .chars()
                .all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t')) =>
        {
            ("STRING", text.to_owned())
        }
        _ => {
            let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02X}")).collect();
            ("Hex-STRING", hex.join(" "))
        }
    }
}

/// Tipo, valor em JSON e texto para o `raw`.
fn describe(value: &Value) -> (&'static str, Json, String) {
    match value {
        Value::Integer(v) => ("INTEGER", json!(v), v.to_string()),
        Value::OctetString(bytes) => {
            let (kind, text) = octets(bytes);
            let shown = if kind == "STRING" {
                format!("{text:?}")
            } else {
                text.clone()
            };
            (kind, json!(text), shown)
        }
        Value::Null => ("NULL", Json::Null, String::new()),
        Value::ObjectId(oid) => ("OID", json!(oid.to_string()), oid.to_string()),
        Value::IpAddress(ip) => {
            let text = std::net::Ipv4Addr::from(*ip).to_string();
            ("IpAddress", json!(text), text)
        }
        Value::Counter32(v) => ("Counter32", json!(v), v.to_string()),
        Value::Gauge32(v) => ("Gauge32", json!(v), v.to_string()),
        Value::TimeTicks(v) => ("Timeticks", json!(v), timeticks(*v)),
        Value::Opaque(bytes) => {
            let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02X}")).collect();
            let text = hex.join(" ");
            ("Opaque", json!(text), text)
        }
        Value::Counter64(v) => ("Counter64", json!(v), v.to_string()),
        Value::NoSuchObject => ("noSuchObject", Json::Null, "No Such Object".to_owned()),
        Value::NoSuchInstance => ("noSuchInstance", Json::Null, "No Such Instance".to_owned()),
        Value::EndOfMibView => ("endOfMibView", Json::Null, "End of MIB".to_owned()),
    }
}

/// `(8640000) 1 day, 0:00:00.00`, como o net-snmp mostra.
fn timeticks(ticks: u32) -> String {
    let total = u64::from(ticks);
    let (days, rest) = (total / 8_640_000, total % 8_640_000);
    let (hours, rest) = (rest / 360_000, rest % 360_000);
    let (minutes, rest) = (rest / 6_000, rest % 6_000);
    let (seconds, hundredths) = (rest / 100, rest % 100);
    let day_text = match days {
        0 => String::new(),
        1 => "1 day, ".to_owned(),
        n => format!("{n} days, "),
    };
    format!("({ticks}) {day_text}{hours}:{minutes:02}:{seconds:02}.{hundredths:02}")
}

/// Monta `raw` e `structured`. `bases` traz o OID pedido de cada linha no
/// walk, para calcular o índice.
fn build_output(rows: &[(Oid, Value, Option<Oid>)], started: Instant) -> Output {
    let mut lines = Vec::with_capacity(rows.len());
    let mut varbinds = Vec::with_capacity(rows.len());
    let mut values = Map::new();
    let mut by_index = Map::new();
    for (oid, value, base) in rows {
        let (kind, json_value, shown) = describe(value);
        lines.push(if shown.is_empty() {
            format!("{oid} = {kind}")
        } else {
            format!("{oid} = {kind}: {shown}")
        });
        let mut vb = json!({ "oid": oid.to_string(), "type": kind, "value": json_value });
        if let Some(base) = base {
            let index: Vec<String> = oid.0[base.0.len().min(oid.0.len())..]
                .iter()
                .map(u32::to_string)
                .collect();
            let index = index.join(".");
            vb["index"] = json!(index);
            by_index.insert(index, json_value.clone());
        }
        values.insert(oid.to_string(), json_value);
        varbinds.push(vb);
    }
    let mut structured = json!({ "varbinds": varbinds, "values": values });
    if rows.len() == 1
        && let Some(first) = structured["varbinds"][0].get("value").cloned()
    {
        structured["value"] = first;
    }
    if rows.iter().any(|(_, _, base)| base.is_some()) {
        structured["by_index"] = Json::Object(by_index);
    }
    let mut output = Output::ok(lines.join("\n"), started.elapsed());
    output.structured = Some(structured);
    output
}

#[async_trait]
impl Transport for SnmpTransport {
    fn name(&self) -> &str {
        "snmp"
    }

    fn default_port(&self) -> u16 {
        161
    }

    async fn connect(&mut self, target: &Target, credential: &Credential) -> Result<()> {
        let community = match &credential.kind {
            CredentialKind::SnmpCommunity { community } => community.clone(),
            CredentialKind::SnmpV3 { .. } => {
                return Err(Error::Unsupported(
                    "SNMPv3 ainda não é suportado; use uma credencial snmp_community".to_owned(),
                ));
            }
            _ => {
                return Err(Error::Unsupported(format!(
                    "a credencial `{}` não é SNMP; cadastre uma snmp_community e associe ao \
                     protocolo snmp (--credential-for snmp=NOME)",
                    credential.name
                )));
            }
        };
        let label = format!("{}:{}", target.host, target.port);
        let addr = tokio::net::lookup_host((target.host.as_str(), target.port))
            .await
            .map_err(|e| Error::Connect {
                target: label.clone(),
                reason: e.to_string(),
            })?
            .next()
            .ok_or_else(|| Error::Connect {
                target: label.clone(),
                reason: "endereço não encontrado".to_owned(),
            })?;
        let local: SocketAddr = if addr.is_ipv6() {
            (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
        } else {
            (std::net::Ipv4Addr::UNSPECIFIED, 0).into()
        };
        let connect_error = |e: std::io::Error| Error::Connect {
            target: label.clone(),
            reason: e.to_string(),
        };
        let socket = UdpSocket::bind(local).await.map_err(connect_error)?;
        socket.connect(addr).await.map_err(connect_error)?;
        self.session = Some(Session {
            socket,
            community,
            addr,
        });
        Ok(())
    }

    async fn execute(&mut self, request: &BlockRequest, _vars: &Vars) -> Result<Output> {
        if let Some(unknown) = request.attrs.keys().find(|k| !ATTRS.contains(&k.as_str())) {
            return Err(Error::Other(format!(
                "<snmp> não conhece o atributo `{unknown}` (use {})",
                ATTRS.join(", ")
            )));
        }
        let options = self.options(request)?;
        let op = request.attrs.get("op").map_or("get", |v| v.trim());
        let started = Instant::now();

        let rows: Vec<(Oid, Value, Option<Oid>)> = match op {
            "get" | "get-next" => {
                let kind = if op == "get" {
                    PduType::Get
                } else {
                    PduType::GetNext
                };
                let varbinds = parse_oids(&request.body)?
                    .into_iter()
                    .map(|oid| (oid, Value::Null))
                    .collect();
                let pdu = self.send(kind, varbinds, &options, (0, 0)).await?;
                Self::check(&pdu)?;
                pdu.varbinds
                    .into_iter()
                    .map(|(o, v)| (o, v, None))
                    .collect()
            }
            "walk" | "bulk-walk" => {
                let bulk = op == "bulk-walk";
                if bulk && options.version == Version::V1 {
                    return Err(Error::Other(
                        "bulk-walk precisa de SNMP v2c (o v1 não tem get-bulk)".to_owned(),
                    ));
                }
                let mut rows = Vec::new();
                for base in parse_oids(&request.body)? {
                    let found = self.walk(&base, bulk, &options).await?;
                    rows.extend(found.into_iter().map(|(o, v)| (o, v, Some(base.clone()))));
                }
                rows
            }
            "set" => {
                let varbinds = request
                    .body
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(parse_set_line)
                    .collect::<Result<Vec<_>>>()?;
                if varbinds.is_empty() {
                    return Err(Error::Other(
                        "<snmp op=\"set\"> precisa de linhas `OID TIPO VALOR`".to_owned(),
                    ));
                }
                let pdu = self.send(PduType::Set, varbinds, &options, (0, 0)).await?;
                Self::check(&pdu)?;
                pdu.varbinds
                    .into_iter()
                    .map(|(o, v)| (o, v, None))
                    .collect()
            }
            other => {
                return Err(Error::Other(format!(
                    "op=\"{other}\" desconhecida (use get, get-next, walk, bulk-walk ou set)"
                )));
            }
        };
        Ok(build_output(&rows, started))
    }

    async fn close(&mut self) -> Result<()> {
        self.session = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_lines() {
        let (oid, value) = parse_set_line("1.3.6.1.2.1.1.5.0 s \"novo nome\"").unwrap();
        assert_eq!(oid.to_string(), "1.3.6.1.2.1.1.5.0");
        assert_eq!(value, Value::OctetString(b"novo nome".to_vec()));
        assert_eq!(
            parse_set_line("1.3.6.1.2.1.2.2.1.7.1 i 2").unwrap().1,
            Value::Integer(2)
        );
        assert_eq!(
            parse_set_line("1.3.6.1.4.1.1.0 x 0A:ff").unwrap().1,
            Value::OctetString(vec![0x0a, 0xff])
        );
        assert_eq!(
            parse_set_line("1.3.6.1.4.1.1.0 a 10.0.0.1").unwrap().1,
            Value::IpAddress([10, 0, 0, 1])
        );
        assert!(parse_set_line("1.3.6.1.4.1.1.0 z 1").is_err());
        assert!(parse_set_line("1.3.6.1.4.1.1.0 u -1").is_err());
        assert!(parse_set_line("1.3.6.1.4.1.1.0 x abc").is_err());
    }

    #[test]
    fn describes_values() {
        assert_eq!(timeticks(8_640_000), "(8640000) 1 day, 0:00:00.00");
        assert_eq!(timeticks(12_345), "(12345) 0:02:03.45");
        assert_eq!(describe(&Value::OctetString(vec![0, 0x1a])).0, "Hex-STRING");
        assert_eq!(
            describe(&Value::OctetString(vec![0, 0x1a])).1,
            json!("00 1A")
        );
        assert_eq!(describe(&Value::OctetString(b"R1".to_vec())).2, "\"R1\"");
    }

    #[test]
    fn output_shape() {
        let base: Oid = "1.3.6.1.2.1.2.2.1.2".parse().unwrap();
        let rows = vec![
            (
                "1.3.6.1.2.1.2.2.1.2.1".parse().unwrap(),
                Value::OctetString(b"Gi1".to_vec()),
                Some(base.clone()),
            ),
            (
                "1.3.6.1.2.1.2.2.1.2.2".parse().unwrap(),
                Value::OctetString(b"Gi2".to_vec()),
                Some(base),
            ),
        ];
        let out = build_output(&rows, Instant::now());
        assert_eq!(
            out.raw,
            "1.3.6.1.2.1.2.2.1.2.1 = STRING: \"Gi1\"\n1.3.6.1.2.1.2.2.1.2.2 = STRING: \"Gi2\""
        );
        let s = out.structured.unwrap();
        assert_eq!(s["by_index"], json!({ "1": "Gi1", "2": "Gi2" }));
        assert_eq!(s["varbinds"][1]["index"], json!("2"));
        assert!(s.get("value").is_none());
    }
}
