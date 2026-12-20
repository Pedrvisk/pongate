//! Executor dos scripts `.pg`.
//!
//! Percorre o AST do `pongate-script` num equipamento, interpola as
//! variáveis com o `pongate-template`, abre uma sessão por protocolo (sob
//! demanda, reaproveitada no script inteiro) e guarda a saída de cada bloco
//! na variável dada em `as`.
//!
//! Nesta versão o engine roda um equipamento por vez e entende `<vars>`,
//! `<ssh>`, `<set/>` e `<log>`. `<if>`, `<for>`, `<rhai>` e os outros
//! protocolos chegam nas próximas fases do roadmap; scripts que usam esses
//! recursos são recusados antes de qualquer conexão.

mod error;
mod value;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use pongate_core::{
    BlockRequest, Credential, Device, Output, OutputStatus, Target, Transport, Vars,
};
use pongate_drivers::Drivers;
use pongate_script::{Block, BlockKind, Node, Script, SetNode};
use pongate_template::Templates;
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
}

/// O que rodar e onde.
#[derive(Debug, Clone)]
pub struct RunInput {
    pub device: Device,
    pub credential: Credential,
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

/// Executor de scripts.
pub struct Engine {
    #[cfg_attr(not(feature = "ssh"), allow(dead_code))]
    drivers: Arc<Drivers>,
    #[cfg_attr(not(feature = "ssh"), allow(dead_code))]
    config: EngineConfig,
    templates: Templates,
}

impl Engine {
    pub fn new(drivers: Arc<Drivers>, config: EngineConfig) -> Self {
        Self {
            drivers,
            config,
            templates: Templates::new(),
        }
    }

    /// Confere se o script só usa o que este engine sabe executar, sem
    /// abrir conexão nenhuma.
    pub fn check(&self, script: &Script) -> Result<(), EngineError> {
        check_nodes(&script.nodes)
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

        let mut run = Run {
            engine: self,
            input,
            vars: initial_vars(input),
            script_vars: serde_json::Map::new(),
            sessions: BTreeMap::new(),
            blocks: Vec::new(),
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
        match kind {
            #[cfg(feature = "ssh")]
            BlockKind::Ssh => Some(Box::new(pongate_ssh::SshTransport::new(
                self.config.ssh.clone(),
                Arc::clone(&self.drivers),
            ))),
            _ => None,
        }
    }
}

fn supported(kind: &BlockKind) -> bool {
    // Novos protocolos entram aqui conforme forem implementados.
    matches!(kind, BlockKind::Ssh if cfg!(feature = "ssh"))
}

fn check_nodes(nodes: &[Node]) -> Result<(), EngineError> {
    let unsupported = |line: usize, what: String| Err(EngineError::Unsupported { line, what });
    for node in nodes {
        match node {
            Node::Block(block) => {
                if !supported(&block.kind) {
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
            Node::If(n) => return unsupported(n.line, "<if>".to_owned()),
            Node::For(n) => return unsupported(n.line, "<for>".to_owned()),
            Node::Rhai { line, .. } => return unsupported(*line, "<rhai>".to_owned()),
        }
    }
    Ok(())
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

struct Run<'a> {
    engine: &'a Engine,
    input: &'a RunInput,
    vars: Vars,
    script_vars: Vars,
    sessions: BTreeMap<String, Box<dyn Transport>>,
    blocks: Vec<BlockResult>,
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

    fn render(&self, line: usize, source: &str) -> Result<String, EngineError> {
        self.engine
            .templates
            .render(source, &self.vars)
            .map_err(|source| EngineError::Template { line, source })
    }

    fn assign<F>(&mut self, line: usize, name: &str, value: Value, on_event: &mut F)
    where
        F: FnMut(Event) + Send,
    {
        self.vars.insert(name.to_owned(), value.clone());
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
            self.vars.insert("vars".to_owned(), Value::Object(all));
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
            let text = match source {
                Value::String(s) => s.clone(),
                Value::Object(map) => match map.get("raw") {
                    Some(Value::String(raw)) => raw.clone(),
                    _ => source.to_string(),
                },
                other => other.to_string(),
            };
            match set.attrs.get("regex") {
                None => Value::String(text),
                Some(pattern) => {
                    let re = regex::Regex::new(pattern).map_err(|e| EngineError::Attr {
                        line: set.line,
                        message: format!("regex inválida: {e}"),
                    })?;
                    match re.captures(&text) {
                        Some(caps) => {
                            let m = caps.get(1).or_else(|| caps.get(0));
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

    async fn block<F>(&mut self, block: &Block, on_event: &mut F) -> Result<(), EngineError>
    where
        F: FnMut(Event) + Send,
    {
        let tag = block.kind.tag().to_owned();
        let var = block.output_var().map(str::to_owned);
        let on_error = OnError::parse(block)?;

        let body = self.render(block.line, &block.body)?;
        let mut attrs = BTreeMap::new();
        for (k, v) in &block.attrs {
            attrs.insert(k.clone(), self.render(block.line, v)?);
        }
        let request = BlockRequest { body, attrs };

        on_event(Event::BlockStarted {
            line: block.line,
            tag: tag.clone(),
            var: var.clone(),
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
            self.vars.insert(name.clone(), output_value(&output));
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
            transport.connect(&target, &self.input.credential).await?;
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
