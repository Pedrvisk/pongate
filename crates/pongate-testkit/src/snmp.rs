use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pongate_snmp::ber::{Message, Oid, Pdu, PduType, Value, Version};
use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

/// Opções do agente SNMP falso.
#[derive(Debug, Clone)]
pub struct SnmpAgentOptions {
    /// Comunidade só de leitura.
    pub read_community: String,
    /// Comunidade de leitura e escrita.
    pub write_community: String,
    pub hostname: String,
    /// Nomes das interfaces (`ifDescr`), com índices 1, 2, 3 ...
    pub interfaces: Vec<String>,
    /// Ignora os primeiros N pedidos (simula perda de pacote UDP).
    pub drop_first: usize,
}

impl Default for SnmpAgentOptions {
    fn default() -> Self {
        Self {
            read_community: "public".to_owned(),
            write_community: "private".to_owned(),
            hostname: "R1".to_owned(),
            interfaces: vec![
                "GigabitEthernet1".to_owned(),
                "GigabitEthernet2".to_owned(),
                "GigabitEthernet3".to_owned(),
            ],
            drop_first: 0,
        }
    }
}

fn oid(text: &str) -> Oid {
    text.parse()
        .unwrap_or_else(|e| panic!("OID do testkit inválido: {e}"))
}

fn with_index(base: &str, index: u32) -> Oid {
    let mut oid = oid(base);
    oid.0.push(index);
    oid
}

/// Objetos que aceitam `set`.
const WRITABLE: &[&str] = &[
    "1.3.6.1.2.1.1.4.0",
    "1.3.6.1.2.1.1.5.0",
    "1.3.6.1.2.1.1.6.0",
];
const IF_ADMIN_STATUS: &str = "1.3.6.1.2.1.2.2.1.7";

fn mib(opts: &SnmpAgentOptions) -> BTreeMap<Oid, Value> {
    let mut mib = BTreeMap::new();
    let text = |s: &str| Value::OctetString(s.as_bytes().to_vec());
    mib.insert(
        oid("1.3.6.1.2.1.1.1.0"),
        text("Cisco IOS XE Software, Version 16.12.04"),
    );
    mib.insert(
        oid("1.3.6.1.2.1.1.2.0"),
        Value::ObjectId(oid("1.3.6.1.4.1.9.1.2066")),
    );
    mib.insert(oid("1.3.6.1.2.1.1.3.0"), Value::TimeTicks(8_640_000));
    mib.insert(oid("1.3.6.1.2.1.1.4.0"), text("noc@example.com"));
    mib.insert(oid("1.3.6.1.2.1.1.5.0"), text(&opts.hostname));
    mib.insert(oid("1.3.6.1.2.1.1.6.0"), text("Sao Paulo"));
    mib.insert(
        oid("1.3.6.1.2.1.2.1.0"),
        Value::Integer(opts.interfaces.len() as i64),
    );
    for (i, name) in opts.interfaces.iter().enumerate() {
        let index = i as u32 + 1;
        mib.insert(
            with_index("1.3.6.1.2.1.2.2.1.1", index),
            Value::Integer(i64::from(index)),
        );
        mib.insert(with_index("1.3.6.1.2.1.2.2.1.2", index), text(name));
        mib.insert(
            with_index("1.3.6.1.2.1.2.2.1.6", index),
            Value::OctetString(vec![0x00, 0x1a, 0x2b, 0x3c, 0x4d, index as u8]),
        );
        mib.insert(with_index(IF_ADMIN_STATUS, index), Value::Integer(1));
        mib.insert(
            with_index("1.3.6.1.2.1.2.2.1.8", index),
            Value::Integer(if index == 1 { 1 } else { 2 }),
        );
        mib.insert(
            with_index("1.3.6.1.2.1.2.2.1.10", index),
            Value::Counter32(1_000 * index),
        );
        mib.insert(
            with_index("1.3.6.1.2.1.31.1.1.1.6", index),
            Value::Counter64(u64::from(u32::MAX) + u64::from(index)),
        );
    }
    mib.insert(
        oid("1.3.6.1.2.1.4.20.1.1.10.0.0.1"),
        Value::IpAddress([10, 0, 0, 1]),
    );
    mib
}

/// Agente SNMP v1/v2c em `127.0.0.1` numa porta UDP livre, com uma MIB-2
/// pequena (system, ifTable, ifHCInOctets, ipAdEntAddr). Para quando é
/// descartado.
pub struct FakeSnmpAgent {
    pub port: u16,
    mib: Arc<Mutex<BTreeMap<Oid, Value>>>,
    requests: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl FakeSnmpAgent {
    pub async fn start(opts: SnmpAgentOptions) -> std::io::Result<Self> {
        let socket = UdpSocket::bind(("127.0.0.1", 0)).await?;
        let port = socket.local_addr()?.port();
        let mib = Arc::new(Mutex::new(mib(&opts)));
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let (shared_mib, shared_requests) = (Arc::clone(&mib), Arc::clone(&requests));
        let dropped = AtomicUsize::new(0);
        let task = tokio::spawn(async move {
            let mut buf = vec![0u8; 65_535];
            while let Ok((n, peer)) = socket.recv_from(&mut buf).await {
                let Ok(request) = Message::decode(&buf[..n]) else {
                    continue;
                };
                if dropped.fetch_add(1, Ordering::Relaxed) < opts.drop_first {
                    continue;
                }
                let reply = {
                    let (Ok(mut mib), Ok(mut log)) = (shared_mib.lock(), shared_requests.lock())
                    else {
                        continue;
                    };
                    answer(&opts, &mut mib, &mut log, request)
                };
                if let Some(reply) = reply {
                    let _ = socket.send_to(&reply.encode(), peer).await;
                }
            }
        });
        Ok(Self {
            port,
            mib,
            requests,
            task,
        })
    }

    /// Valor atual de um OID (para conferir um `set`).
    pub fn get(&self, oid_text: &str) -> Option<Value> {
        self.mib.lock().ok()?.get(&oid(oid_text)).cloned()
    }

    /// Pedidos recebidos, na ordem: `get`, `get-next`, `get-bulk`, `set`.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

impl Drop for FakeSnmpAgent {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn answer(
    opts: &SnmpAgentOptions,
    mib: &mut BTreeMap<Oid, Value>,
    log: &mut Vec<String>,
    request: Message,
) -> Option<Message> {
    let community = String::from_utf8_lossy(&request.community).into_owned();
    let can_write = community == opts.write_community;
    // Comunidade errada: agentes de verdade ficam em silêncio.
    if !can_write && community != opts.read_community {
        return None;
    }
    let v1 = request.version == Version::V1;
    let pdu = request.pdu;
    log.push(
        match pdu.kind {
            PduType::Get => "get",
            PduType::GetNext => "get-next",
            PduType::GetBulk => "get-bulk",
            PduType::Set => "set",
            _ => return None,
        }
        .to_owned(),
    );
    let mut error = (0i64, 0i64);
    let mut varbinds = Vec::new();
    let next_of = |mib: &BTreeMap<Oid, Value>, from: &Oid| {
        mib.range((Bound::Excluded(from.clone()), Bound::Unbounded))
            .next()
            .map(|(o, v)| (o.clone(), v.clone()))
    };

    match pdu.kind {
        PduType::Get => {
            for (i, (oid, _)) in pdu.varbinds.iter().enumerate() {
                match mib.get(oid) {
                    Some(value) => varbinds.push((oid.clone(), value.clone())),
                    None if v1 => {
                        error = (2, i as i64 + 1);
                        break;
                    }
                    None => {
                        let parent_exists = mib.keys().any(|k| {
                            k.0.len() == oid.0.len()
                                && k.0[..k.0.len() - 1] == oid.0[..oid.0.len() - 1]
                        });
                        let marker = if parent_exists {
                            Value::NoSuchInstance
                        } else {
                            Value::NoSuchObject
                        };
                        varbinds.push((oid.clone(), marker));
                    }
                }
            }
        }
        PduType::GetNext => {
            for (i, (oid, _)) in pdu.varbinds.iter().enumerate() {
                match next_of(mib, oid) {
                    Some(found) => varbinds.push(found),
                    None if v1 => {
                        error = (2, i as i64 + 1);
                        break;
                    }
                    None => varbinds.push((oid.clone(), Value::EndOfMibView)),
                }
            }
        }
        PduType::GetBulk => {
            let non_repeaters = usize::try_from(pdu.error_status.max(0)).unwrap_or(0);
            let max_repetitions = usize::try_from(pdu.error_index.max(0)).unwrap_or(0);
            for (oid, _) in pdu.varbinds.iter().take(non_repeaters) {
                varbinds.push(next_of(mib, oid).unwrap_or((oid.clone(), Value::EndOfMibView)));
            }
            let mut cursors: Vec<Oid> = pdu
                .varbinds
                .iter()
                .skip(non_repeaters)
                .map(|(o, _)| o.clone())
                .collect();
            for _ in 0..max_repetitions {
                if cursors.is_empty() {
                    break;
                }
                for cursor in &mut cursors {
                    match next_of(mib, cursor) {
                        Some((oid, value)) => {
                            *cursor = oid.clone();
                            varbinds.push((oid, value));
                        }
                        None => varbinds.push((cursor.clone(), Value::EndOfMibView)),
                    }
                }
            }
        }
        PduType::Set => {
            if !can_write {
                error = (if v1 { 2 } else { 6 }, 1);
            } else {
                // Valida tudo antes de gravar (set é atômico).
                for (i, (oid, value)) in pdu.varbinds.iter().enumerate() {
                    let index = i as i64 + 1;
                    let admin =
                        oid.starts_with(&self::oid(IF_ADMIN_STATUS)) && mib.contains_key(oid);
                    let writable = WRITABLE.iter().any(|w| self::oid(w) == *oid) || admin;
                    if !writable {
                        error = (if v1 { 2 } else { 17 }, index);
                        break;
                    }
                    let type_ok = match (admin, value) {
                        (true, Value::Integer(1 | 2)) => true,
                        (true, Value::Integer(_)) => {
                            error = (if v1 { 3 } else { 10 }, index);
                            break;
                        }
                        (false, Value::OctetString(_)) => true,
                        _ => false,
                    };
                    if !type_ok {
                        error = (if v1 { 3 } else { 7 }, index);
                        break;
                    }
                }
                if error.0 == 0 {
                    for (oid, value) in &pdu.varbinds {
                        mib.insert(oid.clone(), value.clone());
                    }
                }
            }
            varbinds = pdu.varbinds.clone();
        }
        _ => return None,
    }

    if error.0 != 0 {
        varbinds = pdu.varbinds.clone();
    }
    Some(Message {
        version: request.version,
        community: request.community,
        pdu: Pdu {
            kind: PduType::Response,
            request_id: pdu.request_id,
            error_status: error.0,
            error_index: error.1,
            varbinds,
        },
    })
}
