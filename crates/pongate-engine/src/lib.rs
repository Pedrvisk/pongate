//! Executor dos scripts `.pg`.
//!
//! Percorre o AST do `pongate-script` num equipamento, interpola as
//! variáveis com o `pongate-template`, abre uma sessão por protocolo (sob
//! demanda, reaproveitada no script inteiro) e guarda a saída de cada bloco
//! na variável dada em `as`.
//!
//! Nesta versão o engine roda um equipamento por vez e entende `<vars>`,
//! `<ssh>`, `<telnet>`, `<netconf>`, `<snmp>`, `<set/>`, `<wait>` e
//! `<log>`, além das tags com transporte registrado por
//! [`Engine::register_transport`]. `<if>`, `<for>` e `<rhai>` chegam nas
//! próximas fases do roadmap; scripts que usam esses recursos são recusados
//! antes de qualquer conexão.

mod error;
mod value;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pongate_core::{
    BlockRequest, Credential, Device, Output, OutputStatus, Target, Transport, Vars,
};
use pongate_drivers::Drivers;
use pongate_script::{Block, BlockKind, Node, Script, SetNode, WaitNode};
use pongate_template::{Context, Escape, Templates};
use serde_json::Value;

pub use error::EngineError;
use value::{lookup, output_value, parse_scalar};

/// Nomes de variável que o engine controla.
const RESERVED: &[&str] = &["device", "vars", "env", "run"];

/// Configuração do engine.
#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    #[cfg(feature = "ssh")]
    pub ssh: pongate_ssh::SshConfig,
    #[cfg(feature = "telnet")]
    pub telnet: pongate_telnet::TelnetConfig,
    #[cfg(feature = "netconf")]
    pub netconf: pongate_netconf::NetconfConfig,
    #[cfg(feature = "snmp")]
    pub snmp: pongate_snmp::SnmpConfig,
}

/// O que rodar e onde.
#[derive(Debug, Clone)]
pub struct RunInput {
    pub device: Device,
    /// Credencial geral, usada pelos protocolos sem credencial própria.
    pub credential: Credential,
    /// Credencial própria de um protocolo (ex.: `snmp` com a comunidade).
    pub credentials: BTreeMap<String, Credential>,
    /// Variáveis passadas de fora (CLI, API). Têm prioridade sobre as do
    /// bloco `<vars>`.
    pub vars: Vars,
}

/// Acontecimentos de uma execução, na ordem, para mostrar ao vivo.
#[derive(Debug, Clone)]
pub enum Event {
    BlockStarted {
        line: usize,
        tag: String,
        var: Option<String>,
        /// Corpo já com as variáveis aplicadas (comandos, XML, OIDs).
        body: String,
        /// Atributos já com as variáveis aplicadas.
        attrs: BTreeMap<String, String>,
    },
    BlockFinished {
        line: usize,
        tag: String,
        var: Option<String>,
        output: Output,
    },
    BlockFailed {
        line: usize,
        tag: String,
        error: String,
        /// O que acontece em seguida: `retry`, `continue` ou `fail`.
        next: &'static str,
    },
    VarSet {
        line: usize,
        name: String,
        value: Value,
    },
    Log {
        line: usize,
        message: String,
    },
    /// Andamento de um `<wait>`: pausa, tentativa sem sucesso, condição
    /// atendida.
    Wait {
        line: usize,
        message: String,
    },
}

/// Resultado de um bloco executado.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BlockResult {
    pub line: usize,
    pub tag: String,
    pub var: Option<String>,
    pub output: Output,
}

/// Resumo de uma execução bem-sucedida (blocos com `on_error="continue"`
/// podem ter falhado).
#[derive(Debug, Clone, serde::Serialize)]
pub struct RunReport {
    pub device: String,
    pub blocks: Vec<BlockResult>,
    pub vars: Vars,
}

impl RunReport {
    /// `true` quando nenhum bloco falhou.
    pub fn all_ok(&self) -> bool {
        self.blocks
            .iter()
            .all(|b| b.output.status != OutputStatus::Failed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnError {
    Fail,
    Continue,
    Retry(u32),
}

impl OnError {
    fn parse(block: &Block) -> Result<Self, EngineError> {
        let Some(value) = block.attrs.get("on_error") else {
            return Ok(Self::Fail);
        };
        let value = value.trim();
        let parsed = match value {
            "fail" => Some(Self::Fail),
            "continue" => Some(Self::Continue),
            _ => value
                .strip_prefix("retry(")
                .and_then(|v| v.strip_suffix(')'))
                .and_then(|n| n.trim().parse::<u32>().ok())
                .filter(|n| (1..=20).contains(n))
                .map(Self::Retry),
        };
        parsed.ok_or_else(|| EngineError::Attr {
            line: block.line,
            message: format!(
                "on_error=\"{value}\" inválido (use fail, continue ou retry(N) com N de 1 a 20)"
            ),
        })
    }
}

/// Cria uma sessão nova de um transporte registrado com
/// [`Engine::register_transport`]. É chamada a cada conexão (inclusive nas
/// reconexões depois de uma queda).
pub type TransportFactory = Arc<dyn Fn() -> Box<dyn Transport> + Send + Sync>;

/// Executor de scripts.
pub struct Engine {
    /// Transportes registrados por fora (adapters, testes). Vencem os
    /// embutidos com a mesma tag.
    custom: BTreeMap<String, TransportFactory>,
    #[cfg_attr(not(any(feature = "ssh", feature = "telnet")), allow(dead_code))]
    drivers: Arc<Drivers>,
    #[cfg_attr(not(any(feature = "ssh", feature = "telnet")), allow(dead_code))]
    config: EngineConfig,
    templates: Templates,
}

impl Engine {
    pub fn new(drivers: Arc<Drivers>, config: EngineConfig) -> Self {
        Self {
            custom: BTreeMap::new(),
            drivers,
            config,
            templates: Templates::new(),
        }
    }

    /// Registra um transporte para a tag `tag` (`<tag>...</tag>` no
    /// script). Serve para transportes de adapter e para trocar um embutido
    /// (por exemplo, um falso nos testes).
    pub fn register_transport(&mut self, tag: impl Into<String>, factory: TransportFactory) {
        self.custom.insert(tag.into(), factory);
    }

    /// Valores marcados com `{{ x | secret }}` nos scripts que este engine
    /// já rodou, para mascarar no histórico.
    pub fn secrets(&self) -> Vec<String> {
        self.templates.secrets()
    }

    /// Confere se o script só usa o que este engine sabe executar, sem
    /// abrir conexão nenhuma.
    pub fn check(&self, script: &Script) -> Result<(), EngineError> {
        check_nodes(&script.nodes, &|kind| {
            self.custom.contains_key(kind.tag()) || supported(kind)
        })
    }

    /// Roda o script no equipamento. `on_event` recebe cada acontecimento
    /// na hora em que ele ocorre.
    pub async fn run<F>(
        &self,
        script: &Script,
        input: &RunInput,
        mut on_event: F,
    ) -> Result<RunReport, EngineError>
    where
        F: FnMut(Event) + Send,
    {
        self.check(script)?;

        let vars = initial_vars(input);
        let mut run = Run {
            engine: self,
            input,
            ctx: Context::from_vars(&vars),
            vars,
            script_vars: serde_json::Map::new(),
            sessions: BTreeMap::new(),
            blocks: Vec::new(),
            waiting: 0,
        };
        let result = run.nodes(&script.nodes, &mut on_event).await;
        run.close_all().await;
        result?;

        Ok(RunReport {
            device: input.device.name.clone(),
            blocks: run.blocks,
            vars: run.vars,
        })
    }

    fn transport(&self, kind: &BlockKind) -> Option<Box<dyn Transport>> {
        if let Some(factory) = self.custom.get(kind.tag()) {
            return Some(factory());
        }
        match kind {
            #[cfg(feature = "ssh")]
            BlockKind::Ssh => Some(Box::new(pongate_ssh::SshTransport::new(
                self.config.ssh.clone(),
                Arc::clone(&self.drivers),
            ))),
            #[cfg(feature = "snmp")]
            BlockKind::Snmp => Some(Box::new(pongate_snmp::SnmpTransport::new(
                self.config.snmp.clone(),
            ))),
            #[cfg(feature = "netconf")]
            BlockKind::Netconf => Some(Box::new(pongate_netconf::NetconfTransport::new(
                self.config.netconf.clone(),
            ))),
            #[cfg(feature = "telnet")]
            BlockKind::Telnet => Some(Box::new(pongate_telnet::TelnetTransport::new(
                self.config.telnet.clone(),
                Arc::clone(&self.drivers),
            ))),
            _ => None,
        }
    }
}

#[allow(clippy::match_like_matches_macro)] // um braço por protocolo fica mais legível
fn supported(kind: &BlockKind) -> bool {
    // Novos protocolos entram aqui conforme forem implementados.
    match kind {
        BlockKind::Ssh => cfg!(feature = "ssh"),
        BlockKind::Telnet => cfg!(feature = "telnet"),
        BlockKind::Netconf => cfg!(feature = "netconf"),
        BlockKind::Snmp => cfg!(feature = "snmp"),
        _ => false,
    }
}

fn check_nodes(nodes: &[Node], known: &dyn Fn(&BlockKind) -> bool) -> Result<(), EngineError> {
    let unsupported = |line: usize, what: String| Err(EngineError::Unsupported { line, what });
    for node in nodes {
        match node {
            Node::Block(block) => {
                if !known(&block.kind) {
                    return unsupported(block.line, format!("o bloco <{}>", block.kind.tag()));
                }
                for attr in ["device", "group", "parse"] {
                    if block.attrs.contains_key(attr) {
                        return unsupported(block.line, format!("o atributo `{attr}`"));
                    }
                }
                OnError::parse(block)?;
                if let Some(var) = block.output_var() {
                    check_var_name(block.line, var)?;
                }
            }
            Node::Set(set) => {
                check_var_name(set.line, &set.var)?;
                let has_from = set.attrs.contains_key("from");
                let has_value = set.attrs.contains_key("value");
                if has_from == has_value {
                    return Err(EngineError::Attr {
                        line: set.line,
                        message: "<set/> precisa de `from` (com `regex` opcional) ou de `value`"
                            .to_owned(),
                    });
                }
                if let Some(pattern) = set.attrs.get("regex") {
                    regex::Regex::new(pattern).map_err(|e| EngineError::Attr {
                        line: set.line,
                        message: format!("regex inválida: {e}"),
                    })?;
                }
            }
            Node::Vars { line, vars } => {
                for (name, _) in vars {
                    check_var_name(*line, name)?;
                }
            }
            Node::Log { .. } => {}
            Node::Wait(wait) => {
                check_wait(wait)?;
                check_nodes(&wait.body, known)?;
            }
            Node::If(n) => return unsupported(n.line, "<if>".to_owned()),
            Node::For(n) => return unsupported(n.line, "<for>".to_owned()),
            Node::Rhai { line, .. } => return unsupported(*line, "<rhai>".to_owned()),
        }
    }
    Ok(())
}

/// Atributos aceitos pelo `<wait>`.
const WAIT_ATTRS: &[&str] = &[
    "seconds", "until", "regex", "from", "timeout", "interval", "as", "on_error",
];
const WAIT_DEFAULT_TIMEOUT: f64 = 300.0;
const WAIT_DEFAULT_INTERVAL: f64 = 5.0;
/// Limite de qualquer tempo do `<wait>`: 24 horas.
const WAIT_MAX_SECONDS: f64 = 86_400.0;

fn check_wait(wait: &WaitNode) -> Result<(), EngineError> {
    let attr_error = |message: String| EngineError::Attr {
        line: wait.line,
        message,
    };
    for name in wait.attrs.keys() {
        if !WAIT_ATTRS.contains(&name.as_str()) {
            return Err(attr_error(format!(
                "<wait> não conhece o atributo `{name}` (use {})",
                WAIT_ATTRS.join(", ")
            )));
        }
    }
    // Valores com template só podem ser conferidos na hora de rodar.
    let fixed = |name: &str| wait.attrs.get(name).filter(|v| !v.contains("{{"));
    for name in ["seconds", "timeout", "interval"] {
        if let Some(value) = fixed(name) {
            parse_seconds(wait.line, name, value)?;
        }
    }
    if let Some(pattern) = fixed("regex") {
        regex::Regex::new(pattern).map_err(|e| attr_error(format!("regex inválida: {e}")))?;
    }
    match wait.attrs.get("on_error").map(|v| v.trim()) {
        None | Some("fail" | "continue") => {}
        Some(other) => {
            return Err(attr_error(format!(
                "on_error=\"{other}\" inválido no <wait> (use fail ou continue)"
            )));
        }
    }
    if let Some(var) = wait.attrs.get("as") {
        check_var_name(wait.line, var)?;
    }
    Ok(())
}

/// Segundos (aceita fração, ex.: `0.5`) entre 0 e 24 h.
fn parse_seconds(line: usize, name: &str, value: &str) -> Result<f64, EngineError> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && (0.0..=WAIT_MAX_SECONDS).contains(s))
        .ok_or_else(|| EngineError::Attr {
            line,
            message: format!("{name}=\"{value}\" inválido (segundos de 0 a 86400)"),
        })
}

/// Texto de uma variável para comparar: a própria string ou o `raw` de uma
/// saída de bloco.
fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Object(map) => match map.get("raw") {
            Some(Value::String(raw)) => raw.clone(),
            _ => value.to_string(),
        },
        other => other.to_string(),
    }
}

/// O que o `<wait>` procura na saída.
enum WaitMatch {
    /// Qualquer resposta sem erro serve.
    Any,
    Text(String),
    Regex(regex::Regex),
}

impl WaitMatch {
    fn matches(&self, text: &str) -> bool {
        match self {
            WaitMatch::Any => true,
            WaitMatch::Text(needle) => text.contains(needle.as_str()),
            WaitMatch::Regex(re) => re.is_match(text),
        }
    }
}

fn check_var_name(line: usize, name: &str) -> Result<(), EngineError> {
    if RESERVED.contains(&name) {
        return Err(EngineError::Attr {
            line,
            message: format!("`{name}` é um nome reservado"),
        });
    }
    Ok(())
}

fn initial_vars(input: &RunInput) -> Vars {
    let mut vars = Vars::new();
    vars.insert(
        "device".to_owned(),
        serde_json::to_value(&input.device).unwrap_or(Value::Null),
    );
    vars.insert("vars".to_owned(), Value::Object(input.vars.clone()));
    for (k, v) in &input.vars {
        vars.insert(k.clone(), v.clone());
    }
    vars
}

/// `5s`, `0.5s`, `2min 5s`.
fn human_secs(seconds: f64) -> String {
    if seconds >= 60.0 {
        let total = seconds.round() as u64;
        let (min, sec) = (total / 60, total % 60);
        if sec == 0 {
            format!("{min}min")
        } else {
            format!("{min}min {sec}s")
        }
    } else if seconds.fract() == 0.0 {
        format!("{seconds:.0}s")
    } else {
        format!("{seconds:.1}s")
    }
}

struct Run<'a> {
    engine: &'a Engine,
    input: &'a RunInput,
    vars: Vars,
    /// As mesmas variáveis de `vars`, já no formato do template. Sempre
    /// mudar as duas juntas, por [`Run::set_var`].
    ctx: Context,
    script_vars: Vars,
    sessions: BTreeMap<String, Box<dyn Transport>>,
    blocks: Vec<BlockResult>,
    /// Quantos `<wait>` estão abertos: lá dentro uma falha de bloco não
    /// para o script, vira nova tentativa.
    waiting: usize,
}

impl Run<'_> {
    async fn nodes<F>(&mut self, nodes: &[Node], on_event: &mut F) -> Result<(), EngineError>
    where
        F: FnMut(Event) + Send,
    {
        for node in nodes {
            match node {
                Node::Vars { line, vars } => self.define_vars(*line, vars, on_event)?,
                Node::Block(block) => self.block(block, on_event).await?,
                Node::Set(set) => self.set(set, on_event)?,
                Node::Wait(wait) => Box::pin(self.wait(wait, on_event)).await?,
                Node::Log { line, message } => {
                    let message = self.render(*line, message)?;
                    tracing::info!(line, %message, "log");
                    on_event(Event::Log {
                        line: *line,
                        message,
                    });
                }
                // Recusados em `check` antes de começar.
                Node::If(_) | Node::For(_) | Node::Rhai { .. } => {}
            }
        }
        Ok(())
    }

    fn set_var(&mut self, name: &str, value: Value) {
        self.ctx.set(name, &value);
        self.vars.insert(name.to_owned(), value);
    }

    fn render(&self, line: usize, source: &str) -> Result<String, EngineError> {
        self.engine
            .templates
            .render_context(source, &self.ctx)
            .map_err(|source| EngineError::Template { line, source })
    }

    fn assign<F>(&mut self, line: usize, name: &str, value: Value, on_event: &mut F)
    where
        F: FnMut(Event) + Send,
    {
        self.set_var(name, value.clone());
        on_event(Event::VarSet {
            line,
            name: name.to_owned(),
            value,
        });
    }

    fn define_vars<F>(
        &mut self,
        line: usize,
        vars: &[(String, String)],
        on_event: &mut F,
    ) -> Result<(), EngineError>
    where
        F: FnMut(Event) + Send,
    {
        for (name, raw) in vars {
            // Variável passada de fora vence o valor padrão do script.
            if self.input.vars.contains_key(name) {
                continue;
            }
            let value = parse_scalar(&self.render(line, raw)?);
            self.script_vars.insert(name.clone(), value.clone());
            let mut all = self.input.vars.clone();
            all.extend(self.script_vars.clone());
            self.set_var("vars", Value::Object(all));
            self.assign(line, name, value, on_event);
        }
        Ok(())
    }

    fn set<F>(&mut self, set: &SetNode, on_event: &mut F) -> Result<(), EngineError>
    where
        F: FnMut(Event) + Send,
    {
        let value = if let Some(template) = set.attrs.get("value") {
            parse_scalar(&self.render(set.line, template)?)
        } else {
            let from = set
                .attrs
                .get("from")
                .map(String::as_str)
                .unwrap_or_default();
            let source = lookup(&self.vars, from).ok_or_else(|| EngineError::Attr {
                line: set.line,
                message: format!("variável `{from}` não existe"),
            })?;
            let text = value_text(source);
            match set.attrs.get("regex") {
                None => Value::String(text),
                Some(pattern) => {
                    let re = regex::Regex::new(pattern).map_err(|e| EngineError::Attr {
                        line: set.line,
                        message: format!("regex inválida: {e}"),
                    })?;
                    match re.captures(&text) {
                        Some(caps) => {
                            // Com grupo, vale o grupo 1 (nulo se ele não
                            // participou do casamento); sem grupo, o trecho
                            // inteiro.
                            let m = if re.captures_len() > 1 {
                                caps.get(1)
                            } else {
                                caps.get(0)
                            };
                            m.map_or(Value::Null, |m| Value::String(m.as_str().to_owned()))
                        }
                        None => {
                            tracing::warn!(line = set.line, var = %set.var, "regex não casou; variável fica nula");
                            Value::Null
                        }
                    }
                }
            }
        };
        self.assign(set.line, &set.var, value, on_event);
        Ok(())
    }

    /// Atributo de tempo do `<wait>`, já com o template aplicado.
    fn wait_seconds(
        &self,
        wait: &WaitNode,
        name: &str,
        default: Option<f64>,
    ) -> Result<Option<f64>, EngineError> {
        match wait.attrs.get(name) {
            Some(raw) => {
                let value = self.render(wait.line, raw)?;
                parse_seconds(wait.line, name, &value).map(Some)
            }
            None => Ok(default),
        }
    }

    async fn wait<F>(&mut self, wait: &WaitNode, on_event: &mut F) -> Result<(), EngineError>
    where
        F: FnMut(Event) + Send,
    {
        let line = wait.line;
        if let Some(seconds) = self.wait_seconds(wait, "seconds", None)?
            && seconds > 0.0
        {
            on_event(Event::Wait {
                line,
                message: format!("aguardando {}", human_secs(seconds)),
            });
            tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
        }
        if wait.body.is_empty() {
            return Ok(());
        }

        let timeout = self
            .wait_seconds(wait, "timeout", Some(WAIT_DEFAULT_TIMEOUT))?
            .unwrap_or(WAIT_DEFAULT_TIMEOUT);
        let interval = self
            .wait_seconds(wait, "interval", Some(WAIT_DEFAULT_INTERVAL))?
            .unwrap_or(WAIT_DEFAULT_INTERVAL);
        let matcher = if let Some(text) = wait.attrs.get("until") {
            WaitMatch::Text(self.render(line, text)?)
        } else if let Some(pattern) = wait.attrs.get("regex") {
            let pattern = self.render(line, pattern)?;
            WaitMatch::Regex(regex::Regex::new(&pattern).map_err(|e| EngineError::Attr {
                line,
                message: format!("regex inválida: {e}"),
            })?)
        } else {
            WaitMatch::Any
        };
        let continue_on_timeout = wait.attrs.get("on_error").map(|v| v.trim()) == Some("continue");
        let var = wait.attrs.get("as").cloned();

        let started = Instant::now();
        let deadline = started + Duration::from_secs_f64(timeout);
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            let first_block = self.blocks.len();
            self.waiting += 1;
            let round = self.nodes(&wait.body, on_event).await;
            self.waiting -= 1;

            let (matched, reason, text) = match round {
                Ok(()) => {
                    let text = match wait.attrs.get("from") {
                        Some(name) => lookup(&self.vars, name).map(value_text),
                        None => self.blocks[first_block..]
                            .last()
                            .map(|b| b.output.raw.clone()),
                    };
                    // Bloco com on_error="continue" que falhou não estraga a
                    // volta (o autor aceitou a falha), mas, se for o último,
                    // a saída dele é vazia e só serve para o `<wait>` sem
                    // padrão.
                    let last_failed = !wait.attrs.contains_key("from")
                        && self.blocks[first_block..]
                            .last()
                            .is_some_and(|b| b.output.status == OutputStatus::Failed);
                    let text = text.unwrap_or_default();
                    if last_failed {
                        (false, "o último bloco falhou".to_owned(), text)
                    } else if matcher.matches(&text) {
                        (true, String::new(), text)
                    } else {
                        let reason = match &matcher {
                            WaitMatch::Text(t) => format!("a saída ainda não contém {t:?}"),
                            WaitMatch::Regex(re) => {
                                format!("a saída ainda não casa com /{}/", re.as_str())
                            }
                            WaitMatch::Any => String::new(),
                        };
                        (false, reason, text)
                    }
                }
                Err(EngineError::Block { source, .. }) => {
                    (false, source.to_string(), String::new())
                }
                Err(other) => return Err(other),
            };

            let elapsed = started.elapsed();
            let summary = |matched: bool| {
                serde_json::json!({
                    "matched": matched,
                    "attempts": attempt,
                    "duration_ms": u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
                    "raw": text,
                })
            };
            if matched {
                on_event(Event::Wait {
                    line,
                    message: format!(
                        "ok na tentativa {attempt} ({})",
                        human_secs(elapsed.as_secs_f64())
                    ),
                });
                if let Some(name) = &var {
                    self.assign(line, name, summary(true), on_event);
                }
                return Ok(());
            }

            let pause = Duration::from_secs_f64(interval);
            if Instant::now() + pause > deadline {
                on_event(Event::Wait {
                    line,
                    message: format!(
                        "tempo esgotado após {attempt} tentativa(s): {reason}{}",
                        if continue_on_timeout {
                            " (seguindo, on_error=continue)"
                        } else {
                            ""
                        }
                    ),
                });
                if continue_on_timeout {
                    if let Some(name) = &var {
                        self.assign(line, name, summary(false), on_event);
                    }
                    return Ok(());
                }
                return Err(EngineError::WaitTimeout {
                    line,
                    timeout_secs: timeout,
                    attempts: attempt,
                    reason,
                });
            }
            on_event(Event::Wait {
                line,
                message: format!(
                    "tentativa {attempt}: {reason}; de novo em {}",
                    human_secs(interval)
                ),
            });
            tokio::time::sleep(pause).await;
        }
    }

    async fn block<F>(&mut self, block: &Block, on_event: &mut F) -> Result<(), EngineError>
    where
        F: FnMut(Event) + Send,
    {
        let tag = block.kind.tag().to_owned();
        let var = block.output_var().map(str::to_owned);
        let on_error = OnError::parse(block)?;

        // Valor com quebra de linha não vira comando a mais na CLI, e no
        // NETCONF o valor é escapado para não mudar o XML.
        let escape = match block.kind {
            BlockKind::Netconf => Escape::Xml,
            _ => Escape::Cli,
        };
        let body = self
            .engine
            .templates
            .render_escaped(&block.body, &self.ctx, escape)
            .map_err(|source| EngineError::Template {
                line: block.line,
                source,
            })?;
        let mut attrs = BTreeMap::new();
        for (k, v) in &block.attrs {
            attrs.insert(k.clone(), self.render(block.line, v)?);
        }
        let request = BlockRequest { body, attrs };

        on_event(Event::BlockStarted {
            line: block.line,
            tag: tag.clone(),
            var: var.clone(),
            body: request.body.clone(),
            attrs: request.attrs.clone(),
        });

        let attempts = match on_error {
            OnError::Retry(n) => n + 1,
            _ => 1,
        };
        let mut attempt = 1;
        let output = loop {
            match self.execute(block, &request).await {
                Ok(output) => break output,
                Err(err) => {
                    let message = err.to_string();
                    let next = if attempt < attempts {
                        "retry"
                    } else if on_error == OnError::Continue {
                        "continue"
                    } else if self.waiting > 0 {
                        "wait"
                    } else {
                        "fail"
                    };
                    on_event(Event::BlockFailed {
                        line: block.line,
                        tag: tag.clone(),
                        error: message.clone(),
                        next,
                    });
                    match next {
                        "retry" => {
                            attempt += 1;
                            continue;
                        }
                        "continue" => {
                            let mut output = Output::ok(String::new(), Duration::ZERO);
                            output.status = OutputStatus::Failed;
                            output.structured = Some(serde_json::json!({ "error": message }));
                            break output;
                        }
                        // "fail" e "wait": quem decide é o chamador.
                        _ => {
                            return Err(EngineError::Block {
                                line: block.line,
                                tag,
                                source: err,
                            });
                        }
                    }
                }
            }
        };

        if let Some(name) = &var {
            self.set_var(name, output_value(&output));
        }
        on_event(Event::BlockFinished {
            line: block.line,
            tag: tag.clone(),
            var: var.clone(),
            output: output.clone(),
        });
        self.blocks.push(BlockResult {
            line: block.line,
            tag,
            var,
            output,
        });
        Ok(())
    }

    /// Executa um bloco, conectando se ainda não há sessão para o protocolo.
    async fn execute(
        &mut self,
        block: &Block,
        request: &BlockRequest,
    ) -> Result<Output, pongate_core::Error> {
        let tag = block.kind.tag().to_owned();
        if !self.sessions.contains_key(&tag) {
            let mut transport = self
                .engine
                .transport(&block.kind)
                .ok_or_else(|| pongate_core::Error::Unsupported(tag.clone()))?;
            let port = self.input.device.port(&tag, transport.default_port());
            let target = Target::from_device(&self.input.device, port);
            let credential = self
                .input
                .credentials
                .get(&tag)
                .unwrap_or(&self.input.credential);
            transport.connect(&target, credential).await?;
            self.sessions.insert(tag.clone(), transport);
        }
        let Some(transport) = self.sessions.get_mut(&tag) else {
            return Err(pongate_core::Error::Other("sessão perdida".to_owned()));
        };
        let result = transport.execute(request, &self.vars).await;
        if let Err(err) = &result {
            // Erro do equipamento mantém a sessão; os outros (timeout, queda)
            // forçam reconectar na próxima tentativa.
            if !matches!(err, pongate_core::Error::Device(_))
                && let Some(mut t) = self.sessions.remove(&tag)
            {
                let _ = t.close().await;
            }
        }
        result
    }

    async fn close_all(&mut self) {
        for (name, mut transport) in std::mem::take(&mut self.sessions) {
            if let Err(err) = transport.close().await {
                tracing::warn!(protocol = %name, %err, "erro ao fechar a sessão");
            }
        }
    }
}
