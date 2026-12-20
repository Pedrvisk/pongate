//! Codificação BER (subconjunto do ASN.1 que o SNMP usa) e as mensagens
//! SNMP v1/v2c (RFC 1157, RFC 3416).
//!
//! Público para o agente falso do `pongate-testkit` e para adapters que
//! precisem montar PDUs.

use std::fmt;
use std::str::FromStr;

const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const NULL: u8 = 0x05;
const OBJECT_ID: u8 = 0x06;
const SEQUENCE: u8 = 0x30;
const IP_ADDRESS: u8 = 0x40;
const COUNTER32: u8 = 0x41;
const GAUGE32: u8 = 0x42;
const TIME_TICKS: u8 = 0x43;
const OPAQUE: u8 = 0x44;
const COUNTER64: u8 = 0x46;
const NO_SUCH_OBJECT: u8 = 0x80;
const NO_SUCH_INSTANCE: u8 = 0x81;
const END_OF_MIB_VIEW: u8 = 0x82;

/// Erro ao ler uma mensagem SNMP.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("mensagem SNMP inválida: {0}")]
pub struct BerError(pub String);

fn err<T>(why: impl Into<String>) -> Result<T, BerError> {
    Err(BerError(why.into()))
}

/// OID, ex.: `1.3.6.1.2.1.1.5.0`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid(pub Vec<u32>);

impl Oid {
    /// `true` quando `self` está dentro da subárvore `base`.
    pub fn starts_with(&self, base: &Oid) -> bool {
        self.0.starts_with(&base.0)
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text: Vec<String> = self.0.iter().map(u32::to_string).collect();
        f.write_str(&text.join("."))
    }
}

impl FromStr for Oid {
    type Err = String;

    /// Aceita `1.3.6.1...` com ou sem o ponto inicial.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let s = s.strip_prefix('.').unwrap_or(s);
        let arcs = s
            .split('.')
            .map(|a| a.parse::<u32>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| format!("OID inválido: {s:?} (use números separados por ponto)"))?;
        if arcs.len() < 2 || arcs[0] > 2 || (arcs[0] < 2 && arcs[1] >= 40) {
            return Err(format!("OID inválido: {s:?}"));
        }
        Ok(Oid(arcs))
    }
}

/// Valor de um varbind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Integer(i64),
    OctetString(Vec<u8>),
    Null,
    ObjectId(Oid),
    IpAddress([u8; 4]),
    Counter32(u32),
    Gauge32(u32),
    TimeTicks(u32),
    Opaque(Vec<u8>),
    Counter64(u64),
    /// v2c: o objeto não existe.
    NoSuchObject,
    /// v2c: o objeto existe, mas não essa instância.
    NoSuchInstance,
    /// v2c: fim da MIB no get-next / get-bulk.
    EndOfMibView,
}

impl Value {
    /// `true` para os marcadores de ausência do v2c.
    pub fn is_exception(&self) -> bool {
        matches!(
            self,
            Value::NoSuchObject | Value::NoSuchInstance | Value::EndOfMibView
        )
    }
}

/// Tipo de PDU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PduType {
    Get,
    GetNext,
    Response,
    Set,
    GetBulk,
    Report,
}

impl PduType {
    fn tag(self) -> u8 {
        match self {
            PduType::Get => 0xa0,
            PduType::GetNext => 0xa1,
            PduType::Response => 0xa2,
            PduType::Set => 0xa3,
            PduType::GetBulk => 0xa5,
            PduType::Report => 0xa8,
        }
    }

    fn from_tag(tag: u8) -> Option<Self> {
        Some(match tag {
            0xa0 => PduType::Get,
            0xa1 => PduType::GetNext,
            0xa2 => PduType::Response,
            0xa3 => PduType::Set,
            0xa5 => PduType::GetBulk,
            0xa8 => PduType::Report,
            _ => return None,
        })
    }
}

/// PDU. No `GetBulk`, `error_status` é o `non-repeaters` e `error_index`
/// o `max-repetitions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pdu {
    pub kind: PduType,
    pub request_id: i32,
    pub error_status: i64,
    pub error_index: i64,
    pub varbinds: Vec<(Oid, Value)>,
}

/// Versão do protocolo na mensagem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    V1,
    V2c,
}

/// Mensagem SNMP com comunidade (v1/v2c).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub version: Version,
    pub community: Vec<u8>,
    pub pdu: Pdu,
}

/// Nome do `error-status` (RFC 3416).
pub fn error_status_name(status: i64) -> &'static str {
    match status {
        0 => "noError",
        1 => "tooBig",
        2 => "noSuchName",
        3 => "badValue",
        4 => "readOnly",
        5 => "genErr",
        6 => "noAccess",
        7 => "wrongType",
        8 => "wrongLength",
        9 => "wrongEncoding",
        10 => "wrongValue",
        11 => "noCreation",
        12 => "inconsistentValue",
        13 => "resourceUnavailable",
        14 => "commitFailed",
        15 => "undoFailed",
        16 => "authorizationError",
        17 => "notWritable",
        18 => "inconsistentName",
        _ => "erro desconhecido",
    }
}

// ---------------------------------------------------------------- escrita

fn push_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
}

fn tlv(out: &mut Vec<u8>, tag: u8, content: &[u8]) {
    out.push(tag);
    push_len(out, content.len());
    out.extend_from_slice(content);
}

/// Inteiro com sinal no menor número de bytes (complemento de dois).
fn signed_bytes(value: i64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let mut start = 0;
    while start < 7 {
        let (b, next) = (bytes[start], bytes[start + 1]);
        if (b == 0x00 && next & 0x80 == 0) || (b == 0xff && next & 0x80 != 0) {
            start += 1;
        } else {
            break;
        }
    }
    bytes[start..].to_vec()
}

/// Inteiro sem sinal (Counter, Gauge ...), com `0x00` na frente quando o
/// bit mais alto está ligado.
fn unsigned_bytes(value: u64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let skip = bytes.iter().take_while(|&&b| b == 0).count().min(7);
    let mut out = Vec::with_capacity(9);
    if bytes[skip] & 0x80 != 0 {
        out.push(0);
    }
    out.extend_from_slice(&bytes[skip..]);
    out
}

fn base128(out: &mut Vec<u8>, mut value: u32) {
    let mut tmp = [0u8; 5];
    let mut i = tmp.len();
    loop {
        i -= 1;
        tmp[i] = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            break;
        }
    }
    let last = tmp.len() - 1;
    for (j, byte) in tmp.iter().enumerate().skip(i) {
        out.push(if j == last { *byte } else { byte | 0x80 });
    }
}

fn oid_bytes(oid: &Oid) -> Vec<u8> {
    let arcs = &oid.0;
    let mut out = Vec::with_capacity(arcs.len() + 4);
    let first = arcs.first().copied().unwrap_or(0);
    let second = arcs.get(1).copied().unwrap_or(0);
    base128(&mut out, first.saturating_mul(40).saturating_add(second));
    for &arc in arcs.iter().skip(2) {
        base128(&mut out, arc);
    }
    out
}

fn encode_value(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Integer(v) => tlv(out, INTEGER, &signed_bytes(*v)),
        Value::OctetString(v) => tlv(out, OCTET_STRING, v),
        Value::Null => tlv(out, NULL, &[]),
        Value::ObjectId(oid) => tlv(out, OBJECT_ID, &oid_bytes(oid)),
        Value::IpAddress(ip) => tlv(out, IP_ADDRESS, ip),
        Value::Counter32(v) => tlv(out, COUNTER32, &unsigned_bytes(u64::from(*v))),
        Value::Gauge32(v) => tlv(out, GAUGE32, &unsigned_bytes(u64::from(*v))),
        Value::TimeTicks(v) => tlv(out, TIME_TICKS, &unsigned_bytes(u64::from(*v))),
        Value::Opaque(v) => tlv(out, OPAQUE, v),
        Value::Counter64(v) => tlv(out, COUNTER64, &unsigned_bytes(*v)),
        Value::NoSuchObject => tlv(out, NO_SUCH_OBJECT, &[]),
        Value::NoSuchInstance => tlv(out, NO_SUCH_INSTANCE, &[]),
        Value::EndOfMibView => tlv(out, END_OF_MIB_VIEW, &[]),
    }
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let mut varbinds = Vec::new();
        for (oid, value) in &self.pdu.varbinds {
            let mut vb = Vec::new();
            tlv(&mut vb, OBJECT_ID, &oid_bytes(oid));
            encode_value(&mut vb, value);
            tlv(&mut varbinds, SEQUENCE, &vb);
        }
        let mut pdu = Vec::new();
        tlv(
            &mut pdu,
            INTEGER,
            &signed_bytes(i64::from(self.pdu.request_id)),
        );
        tlv(&mut pdu, INTEGER, &signed_bytes(self.pdu.error_status));
        tlv(&mut pdu, INTEGER, &signed_bytes(self.pdu.error_index));
        tlv(&mut pdu, SEQUENCE, &varbinds);

        let mut body = Vec::new();
        let version = match self.version {
            Version::V1 => 0,
            Version::V2c => 1,
        };
        tlv(&mut body, INTEGER, &signed_bytes(version));
        tlv(&mut body, OCTET_STRING, &self.community);
        tlv(&mut body, self.pdu.kind.tag(), &pdu);

        let mut out = Vec::with_capacity(body.len() + 4);
        tlv(&mut out, SEQUENCE, &body);
        out
    }

    pub fn decode(data: &[u8]) -> Result<Self, BerError> {
        let mut outer = Reader::new(data);
        let mut msg = outer.expect(SEQUENCE)?;
        let version = match msg.integer()? {
            0 => Version::V1,
            1 => Version::V2c,
            3 => return err("SNMPv3 não é suportado nesta versão"),
            other => return err(format!("versão {other} desconhecida")),
        };
        let community = msg.expect(OCTET_STRING)?.rest().to_vec();
        let (tag, content) = msg.any()?;
        let kind = PduType::from_tag(tag).ok_or_else(|| BerError(format!("PDU 0x{tag:02x}")))?;
        let mut pdu = Reader::new(content);
        let request_id = i32::try_from(pdu.integer()?)
            .map_err(|_| BerError("request-id fora do intervalo".to_owned()))?;
        let error_status = pdu.integer()?;
        let error_index = pdu.integer()?;
        let mut list = pdu.expect(SEQUENCE)?;
        let mut varbinds = Vec::new();
        while !list.is_empty() {
            let mut vb = list.expect(SEQUENCE)?;
            let oid = decode_oid(vb.expect(OBJECT_ID)?.rest())?;
            let (tag, content) = vb.any()?;
            varbinds.push((oid, decode_value(tag, content)?));
        }
        Ok(Message {
            version,
            community,
            pdu: Pdu {
                kind,
                request_id,
                error_status,
                error_index,
                varbinds,
            },
        })
    }
}

// ---------------------------------------------------------------- leitura

struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    fn rest(&self) -> &'a [u8] {
        self.data
    }

    fn any(&mut self) -> Result<(u8, &'a [u8]), BerError> {
        let (&tag, rest) = self
            .data
            .split_first()
            .ok_or_else(|| BerError("mensagem cortada".to_owned()))?;
        let (&first, mut rest) = rest
            .split_first()
            .ok_or_else(|| BerError("tamanho ausente".to_owned()))?;
        let len = if first < 0x80 {
            usize::from(first)
        } else {
            let count = usize::from(first & 0x7f);
            if count == 0 || count > 4 || rest.len() < count {
                return err("tamanho inválido");
            }
            let mut len = 0usize;
            for &b in &rest[..count] {
                len = (len << 8) | usize::from(b);
            }
            rest = &rest[count..];
            len
        };
        if rest.len() < len {
            return err("conteúdo menor que o tamanho declarado");
        }
        let (content, after) = rest.split_at(len);
        self.data = after;
        Ok((tag, content))
    }

    fn expect(&mut self, tag: u8) -> Result<Reader<'a>, BerError> {
        let (got, content) = self.any()?;
        if got != tag {
            return err(format!("esperava 0x{tag:02x}, veio 0x{got:02x}"));
        }
        Ok(Reader::new(content))
    }

    fn integer(&mut self) -> Result<i64, BerError> {
        decode_signed(self.expect(INTEGER)?.rest())
    }
}

fn decode_signed(bytes: &[u8]) -> Result<i64, BerError> {
    if bytes.is_empty() || bytes.len() > 8 {
        return err("inteiro com tamanho inválido");
    }
    let mut value: i64 = if bytes[0] & 0x80 != 0 { -1 } else { 0 };
    for &b in bytes {
        value = (value << 8) | i64::from(b);
    }
    Ok(value)
}

fn decode_unsigned(bytes: &[u8], max: u64) -> Result<u64, BerError> {
    let trimmed = match bytes {
        [0, rest @ ..] if !rest.is_empty() => rest,
        other => other,
    };
    if trimmed.is_empty() || trimmed.len() > 8 {
        return err("inteiro sem sinal com tamanho inválido");
    }
    let mut value: u64 = 0;
    for &b in trimmed {
        value = (value << 8) | u64::from(b);
    }
    if value > max {
        return err("inteiro sem sinal fora do intervalo");
    }
    Ok(value)
}

fn decode_oid(bytes: &[u8]) -> Result<Oid, BerError> {
    let mut arcs = Vec::new();
    let mut value: u64 = 0;
    for (i, &b) in bytes.iter().enumerate() {
        value = (value << 7) | u64::from(b & 0x7f);
        if value > u64::from(u32::MAX) {
            return err("OID com número grande demais");
        }
        if b & 0x80 == 0 {
            if arcs.is_empty() {
                let (first, second) = match value {
                    0..=39 => (0, value),
                    40..=79 => (1, value - 40),
                    _ => (2, value - 80),
                };
                arcs.push(first as u32);
                arcs.push(second as u32);
            } else {
                arcs.push(value as u32);
            }
            value = 0;
        } else if i == bytes.len() - 1 {
            return err("OID cortado");
        }
    }
    if arcs.is_empty() {
        return err("OID vazio");
    }
    Ok(Oid(arcs))
}

fn decode_value(tag: u8, content: &[u8]) -> Result<Value, BerError> {
    let u32_max = u64::from(u32::MAX);
    Ok(match tag {
        INTEGER => Value::Integer(decode_signed(content)?),
        OCTET_STRING => Value::OctetString(content.to_vec()),
        NULL => Value::Null,
        OBJECT_ID => Value::ObjectId(decode_oid(content)?),
        IP_ADDRESS => {
            let ip: [u8; 4] = content
                .try_into()
                .map_err(|_| BerError("IpAddress sem 4 bytes".to_owned()))?;
            Value::IpAddress(ip)
        }
        COUNTER32 => Value::Counter32(decode_unsigned(content, u32_max)? as u32),
        GAUGE32 => Value::Gauge32(decode_unsigned(content, u32_max)? as u32),
        TIME_TICKS => Value::TimeTicks(decode_unsigned(content, u32_max)? as u32),
        OPAQUE => Value::Opaque(content.to_vec()),
        COUNTER64 => Value::Counter64(decode_unsigned(content, u64::MAX)?),
        NO_SUCH_OBJECT => Value::NoSuchObject,
        NO_SUCH_INSTANCE => Value::NoSuchInstance,
        END_OF_MIB_VIEW => Value::EndOfMibView,
        other => return err(format!("tipo de valor 0x{other:02x} desconhecido")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(s: &str) -> Oid {
        s.parse().unwrap()
    }

    #[test]
    fn oid_text() {
        assert_eq!(oid(".1.3.6.1.2.1.1.5.0").to_string(), "1.3.6.1.2.1.1.5.0");
        assert!("1.3.x".parse::<Oid>().is_err());
        assert!("5.1".parse::<Oid>().is_err());
        assert!("1".parse::<Oid>().is_err());
        assert!(oid("1.3.6.1.2.1.2").starts_with(&oid("1.3.6.1")));
    }

    #[test]
    fn integers() {
        for v in [
            0i64,
            1,
            127,
            128,
            255,
            256,
            -1,
            -128,
            -129,
            i64::from(i32::MAX),
            i64::MIN,
        ] {
            assert_eq!(decode_signed(&signed_bytes(v)).unwrap(), v, "{v}");
        }
        assert_eq!(signed_bytes(128), vec![0x00, 0x80]);
        assert_eq!(signed_bytes(-128), vec![0x80]);
        assert_eq!(unsigned_bytes(0xffff_ffff), vec![0, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(unsigned_bytes(0), vec![0]);
    }

    #[test]
    fn known_get_request_bytes() {
        // snmpget -v2c -c public 1.3.6.1.2.1.1.5.0, request-id 1
        let msg = Message {
            version: Version::V2c,
            community: b"public".to_vec(),
            pdu: Pdu {
                kind: PduType::Get,
                request_id: 1,
                error_status: 0,
                error_index: 0,
                varbinds: vec![(oid("1.3.6.1.2.1.1.5.0"), Value::Null)],
            },
        };
        let expected: Vec<u8> = vec![
            0x30, 0x26, 0x02, 0x01, 0x01, 0x04, 0x06, b'p', b'u', b'b', b'l', b'i', b'c', 0xa0,
            0x19, 0x02, 0x01, 0x01, 0x02, 0x01, 0x00, 0x02, 0x01, 0x00, 0x30, 0x0e, 0x30, 0x0c,
            0x06, 0x08, 0x2b, 0x06, 0x01, 0x02, 0x01, 0x01, 0x05, 0x00, 0x05, 0x00,
        ];
        assert_eq!(msg.encode(), expected);
        assert_eq!(Message::decode(&expected).unwrap(), msg);
    }

    #[test]
    fn round_trip_all_types() {
        let values = vec![
            Value::Integer(-42),
            Value::OctetString(vec![0; 300]),
            Value::Null,
            Value::ObjectId(oid("1.3.6.1.4.1.9.1.2066")),
            Value::IpAddress([10, 0, 0, 1]),
            Value::Counter32(u32::MAX),
            Value::Gauge32(1_000_000_000),
            Value::TimeTicks(8_640_000),
            Value::Opaque(vec![1, 2]),
            Value::Counter64(u64::MAX),
            Value::NoSuchObject,
            Value::NoSuchInstance,
            Value::EndOfMibView,
        ];
        let msg = Message {
            version: Version::V1,
            community: b"c".to_vec(),
            pdu: Pdu {
                kind: PduType::Response,
                request_id: -7,
                error_status: 2,
                error_index: 1,
                varbinds: values
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (oid(&format!("1.3.6.1.99.{i}.4294967295")), v))
                    .collect(),
            },
        };
        assert_eq!(Message::decode(&msg.encode()).unwrap(), msg);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Message::decode(&[]).is_err());
        assert!(Message::decode(&[0x30, 0x05, 0x02]).is_err());
        assert!(Message::decode(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(decode_oid(&[0x2b, 0x86]).is_err());
        assert!(Message::decode(&[0x30, 0x03, 0x02, 0x01, 0x03]).is_err());
    }
}
