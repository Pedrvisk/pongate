//! Transporte de mentira, programável, para testar o engine sem rede.
//!
//! Cada bloco recebe a resposta que a função `reply` decidir: texto, dados
//! estruturados, erro do equipamento, tempo esgotado, queda da conexão ou
//! uma pausa antes de responder. Tudo que acontece fica num [`MockLog`]
//! compartilhado, e o próprio transporte confere as regras do contrato
//! (não executar sem conexão, não conectar duas vezes, fechar só o que
//! abriu); quebrar uma regra vira uma linha em `violations`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pongate_core::{BlockRequest, Credential, Error, Output, Result, Target, Transport, Vars};

/// O que o transporte faz com um bloco.
#[derive(Debug, Clone)]
pub enum Reply {
    /// Responde com este texto.
    Ok(String),
    /// Texto e dados estruturados (como NETCONF e SNMP).
    Structured(String, serde_json::Value),
    /// Erro do equipamento (`% Invalid input`): a sessão continua boa.
    Device(String),
    /// Tempo esgotado: o engine deve descartar a sessão.
    Timeout,
    /// A conexão caiu no meio do bloco.
    Drop,
    /// Espera e depois faz o que vier dentro.
    After(Duration, Box<Reply>),
}

impl Reply {
    pub fn ok(text: impl Into<String>) -> Self {
        Reply::Ok(text.into())
    }
}

/// Um bloco recebido.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub protocol: String,
    /// Número da conexão (1 = primeira) em que o bloco chegou.
    pub connection: u32,
    /// Quantos blocos este protocolo já recebeu antes deste (0 = primeiro).
    pub index: usize,
    pub body: String,
    pub attrs: BTreeMap<String, String>,
    /// Só a variável `device` das que o engine passou (copiar todas a cada
    /// bloco pesa com saídas grandes). Vazio nas cópias do log.
    pub vars: Vars,
}

/// Acontecimentos, na ordem.
#[derive(Debug, Clone, PartialEq)]
pub enum MockEvent {
    Connect {
        protocol: String,
        connection: u32,
        host: String,
        port: u16,
        credential: String,
    },
    ConnectFailed {
        protocol: String,
    },
    Execute(Call),
    Close {
        protocol: String,
        connection: u32,
    },
}

/// Registro compartilhado entre o teste e as sessões.
#[derive(Debug, Default)]
pub struct MockLog {
    pub events: Vec<MockEvent>,
    /// Regras do contrato do `Transport` que o engine quebrou.
    pub violations: Vec<String>,
    /// Conexões abertas e ainda não fechadas, por protocolo.
    pub open: BTreeMap<String, u32>,
}

impl MockLog {
    pub fn calls(&self) -> Vec<&Call> {
        self.events
            .iter()
            .filter_map(|e| match e {
                MockEvent::Execute(c) => Some(c),
                _ => None,
            })
            .collect()
    }

    pub fn bodies(&self) -> Vec<String> {
        self.calls().iter().map(|c| c.body.clone()).collect()
    }

    pub fn connects(&self, protocol: &str) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e, MockEvent::Connect { protocol: p, .. } if p == protocol))
            .count()
    }

    pub fn closes(&self, protocol: &str) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e, MockEvent::Close { protocol: p, .. } if p == protocol))
            .count()
    }

    /// Tudo que foi aberto foi fechado e nenhuma regra foi quebrada.
    pub fn assert_clean(&self) {
        assert!(self.violations.is_empty(), "{:#?}", self.violations);
        assert!(
            self.open.values().all(|n| *n == 0),
            "sessions still open at the end: {:?}",
            self.open
        );
    }
}

type ReplyFn = dyn Fn(&Call) -> Reply + Send + Sync;
type ConnectFn = dyn Fn(u32) -> Result<()> + Send + Sync;

/// Configuração de um protocolo de mentira. Clone barato: todas as sessões
/// criadas por [`MockProtocol::session`] compartilham o log e o contador.
#[derive(Clone)]
pub struct MockProtocol {
    name: String,
    port: u16,
    reply: Arc<ReplyFn>,
    connect: Arc<ConnectFn>,
    log: Arc<Mutex<MockLog>>,
    counters: Arc<Mutex<(u32, usize)>>,
}

impl MockProtocol {
    /// Protocolo `name` que responde com `reply`.
    pub fn new(
        name: impl Into<String>,
        log: Arc<Mutex<MockLog>>,
        reply: impl Fn(&Call) -> Reply + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            port: 2000,
            reply: Arc::new(reply),
            connect: Arc::new(|_| Ok(())),
            log,
            counters: Arc::new(Mutex::new((0, 0))),
        }
    }

    /// Porta padrão do protocolo.
    pub fn port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// Decide se a conexão número N (começando em 1) dá certo.
    pub fn on_connect(mut self, f: impl Fn(u32) -> Result<()> + Send + Sync + 'static) -> Self {
        self.connect = Arc::new(f);
        self
    }

    /// Sessão nova (o que a fábrica do engine devolve).
    pub fn session(&self) -> Box<dyn Transport> {
        Box::new(MockSession {
            proto: self.clone(),
            connection: None,
        })
    }
}

struct MockSession {
    proto: MockProtocol,
    /// Conexão atual; `None` = desconectado.
    connection: Option<u32>,
}

impl MockSession {
    fn log(&self) -> std::sync::MutexGuard<'_, MockLog> {
        match self.proto.log.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn drop_connection(&mut self) {
        if let Some(n) = self.connection.take() {
            let name = self.proto.name.clone();
            let mut log = self.log();
            *log.open.entry(name.clone()).or_default() -= 1;
            // A queda conta como fechamento: o engine ainda chama close(),
            // que não pode falhar nem fechar de novo.
            log.events.push(MockEvent::Close {
                protocol: name,
                connection: n,
            });
        }
    }
}

#[async_trait]
impl Transport for MockSession {
    fn name(&self) -> &str {
        &self.proto.name
    }

    fn default_port(&self) -> u16 {
        self.proto.port
    }

    async fn connect(&mut self, target: &Target, credential: &Credential) -> Result<()> {
        let name = self.proto.name.clone();
        if self.connection.is_some() {
            self.log()
                .violations
                .push(format!("{name}: connect called with an active session"));
        }
        let number = {
            let mut c = match self.proto.counters.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            c.0 += 1;
            c.0
        };
        if let Err(err) = (self.proto.connect)(number) {
            self.log()
                .events
                .push(MockEvent::ConnectFailed { protocol: name });
            return Err(err);
        }
        self.connection = Some(number);
        let mut log = self.log();
        *log.open.entry(name.clone()).or_default() += 1;
        log.events.push(MockEvent::Connect {
            protocol: name,
            connection: number,
            host: target.host.clone(),
            port: target.port,
            credential: credential.name.clone(),
        });
        Ok(())
    }

    async fn execute(&mut self, request: &BlockRequest, vars: &Vars) -> Result<Output> {
        let name = self.proto.name.clone();
        let Some(connection) = self.connection else {
            self.log().violations.push(format!(
                "{name}: execute called without a connection: {:?}",
                request.body
            ));
            return Err(Error::Other("not connected".to_owned()));
        };
        let index = {
            let mut c = match self.proto.counters.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            c.1 += 1;
            c.1 - 1
        };
        let call = Call {
            protocol: name,
            connection,
            index,
            body: request.body.clone(),
            attrs: request.attrs.clone(),
            vars: vars
                .iter()
                .filter(|(k, _)| k.as_str() == "device")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        // No log as variáveis ficam de fora: com saídas grandes, guardar uma
        // cópia por bloco gasta memória à toa. A função `reply` recebe tudo.
        self.log().events.push(MockEvent::Execute(Call {
            vars: Vars::new(),
            ..call.clone()
        }));
        let started = std::time::Instant::now();
        let mut reply = (self.proto.reply)(&call);
        loop {
            match reply {
                Reply::After(wait, next) => {
                    tokio::time::sleep(wait).await;
                    reply = *next;
                }
                Reply::Ok(text) => return Ok(Output::ok(text, started.elapsed())),
                Reply::Structured(text, data) => {
                    let mut out = Output::ok(text, started.elapsed());
                    out.structured = Some(data);
                    return Ok(out);
                }
                Reply::Device(msg) => return Err(Error::Device(msg)),
                Reply::Timeout => return Err(Error::Timeout(Duration::from_secs(1))),
                Reply::Drop => {
                    self.drop_connection();
                    return Err(Error::Other("device closed the connection".to_owned()));
                }
            }
        }
    }

    async fn close(&mut self) -> Result<()> {
        self.drop_connection();
        Ok(())
    }
}
