//! Transporte NETCONF do pongate (RFC 6241), sobre o subsistema SSH
//! `netconf` (RFC 6242).
//!
//! A conexão SSH (chave do host, senha, chave privada) é a mesma do
//! `pongate-ssh`. Depois do `<hello>`, cada bloco `<netconf>` vira um
//! `<rpc>`; a resposta fica em `x.raw` (o `<rpc-reply>` em XML) e em
//! `x.structured` (convertida para JSON: o conteúdo de `<data>` no `get` e
//! no `get-config`, `{"ok": true}` nas operações que só confirmam).
//! Um `<rpc-error>` com severidade `error` faz o bloco falhar.
//!
//! | `op` | Corpo do bloco | Atributos |
//! | --- | --- | --- |
//! | `get` | filtro subtree (opcional) | `filter="xpath"` |
//! | `get-config` | filtro subtree (opcional) | `source` (padrão `running`), `filter` |
//! | `edit-config` | a configuração (com ou sem `<config>`) | `target` (padrão `running`), `default_operation`, `test_option`, `error_option` |
//! | `copy-config` | - | `source`, `target` |
//! | `delete-config` | - | `target` |
//! | `lock` / `unlock` | - | `target` (padrão `running`) |
//! | `commit` | - | `confirmed="true"`, `confirm_timeout` |
//! | `discard-changes` | - | - |
//! | `validate` | - | `source` (padrão `candidate`) |
//! | `capabilities` | - | não manda nada: devolve as capabilities do `<hello>` |
//! | `rpc` (padrão) | a operação em XML, como vai dentro de `<rpc>` | - |
//!
//! `timeout` (`30s`, `2m` ...) vale para qualquer operação.
//!
//! Dentro de um `<transaction>` do script, num equipamento com
//! `:candidate`, o transporte trava `running` e `candidate`, manda os
//! `edit-config` sem `target` para a `candidate`, aplica com
//! `commit confirmed` (quando há `:confirmed-commit`) antes dos passos de
//! verificação e só confirma no fim. Se algo falha, descarta
//! (`discard-changes` ou `cancel-commit`).

mod framing;
mod xml;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use pongate_core::{BlockRequest, Credential, Error, Output, Result, Target, Transport, Vars};
use pongate_ssh::{SshClient, SshConfig};
use serde_json::{Value, json};

use framing::Framer;

const BASE_NS: &str = "urn:ietf:params:xml:ns:netconf:base:1.0";
const CAP_BASE_10: &str = "urn:ietf:params:netconf:base:1.0";
const CAP_BASE_11: &str = "urn:ietf:params:netconf:base:1.1";
const CAP_CANDIDATE: &str = "urn:ietf:params:netconf:capability:candidate:1.0";
const CAP_CONFIRMED_10: &str = "urn:ietf:params:netconf:capability:confirmed-commit:1.0";
const CAP_CONFIRMED_11: &str = "urn:ietf:params:netconf:capability:confirmed-commit:1.1";
/// Operações que a transação faz sozinha.
const TX_OPS: &[&str] = &[
    "commit",
    "discard-changes",
    "cancel-commit",
    "lock",
    "unlock",
];

/// Atributos que o `<netconf>` entende (além dos comuns `as` e `on_error`).
const ATTRS: &[&str] = &[
    "op",
    "source",
    "target",
    "filter",
    "default_operation",
    "test_option",
    "error_option",
    "confirmed",
    "confirm_timeout",
    "timeout",
    "as",
    "on_error",
];

/// Configuração do transporte NETCONF.
#[derive(Debug, Clone)]
pub struct NetconfConfig {
    /// Conexão SSH: tempo para conectar e política de chave do host. O
    /// `command_timeout` não é usado aqui.
    pub ssh: SshConfig,
    /// Tempo padrão para a resposta de cada RPC (o atributo `timeout` do
    /// bloco tem prioridade).
    pub rpc_timeout: Duration,
}

impl Default for NetconfConfig {
    fn default() -> Self {
        Self {
            ssh: SshConfig::default(),
            rpc_timeout: Duration::from_secs(60),
        }
    }
}

type Stream = pongate_ssh::ChannelStream;

struct Session {
    client: SshClient,
    framer: Framer<Stream>,
    session_id: Option<String>,
    capabilities: Vec<String>,
}

/// Transação aberta na sessão.
#[derive(Debug, Clone)]
struct Tx {
    confirm_timeout: u64,
    /// Já mandou o commit (confirmado ou não).
    prepared: bool,
    /// O commit foi `confirmed` e ainda espera a confirmação.
    pending_confirm: bool,
}

/// Transporte `<netconf>`.
pub struct NetconfTransport {
    config: NetconfConfig,
    session: Option<Session>,
    next_id: AtomicU64,
    tx: Option<Tx>,
}

impl NetconfTransport {
    pub fn new(config: NetconfConfig) -> Self {
        Self {
            config,
            session: None,
            next_id: AtomicU64::new(1),
            tx: None,
        }
    }

    /// O equipamento anunciou a capability (ignora parâmetros `?...`).
    fn has_capability(&self, capability: &str) -> bool {
        self.capabilities()
            .iter()
            .any(|c| c.split('?').next() == Some(capability))
    }

    /// Manda uma operação e falha se o equipamento responder com erro.
    async fn call(&mut self, operation: &str) -> Result<String> {
        let timeout = self.config.rpc_timeout;
        let (raw, reply) = match self.rpc(operation, timeout).await {
            Ok(result) => result,
            Err(err) => {
                self.drop_session().await;
                return Err(err);
            }
        };
        let errors = rpc_errors(&reply);
        if errors.is_empty() {
            Ok(raw)
        } else {
            Err(Error::Device(errors.join("; ")))
        }
    }

    /// Solta as travas da transação, sem falhar (a sessão pode ter caído).
    async fn unlock_all(&mut self) {
        for target in ["candidate", "running"] {
            if self.session.is_some()
                && let Err(err) = self
                    .call(&format!("<unlock><target><{target}/></target></unlock>"))
                    .await
            {
                tracing::debug!(%target, %err, "unlock failed");
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        self.session.is_some()
    }

    /// Capabilities anunciadas pelo equipamento no `<hello>`.
    pub fn capabilities(&self) -> &[String] {
        self.session
            .as_ref()
            .map_or(&[], |s| s.capabilities.as_slice())
    }

    async fn open(&self, target: &Target, credential: &Credential) -> Result<Session> {
        let (client, _) = SshClient::connect(&self.config.ssh, target, credential).await?;
        let stream = match client.open_subsystem("netconf").await {
            Ok(stream) => stream,
            Err(err) => {
                client.disconnect().await;
                return Err(err);
            }
        };
        let mut framer = Framer::new(stream);
        let hello = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <hello xmlns=\"{BASE_NS}\"><capabilities>\
             <capability>{CAP_BASE_10}</capability>\
             <capability>{CAP_BASE_11}</capability>\
             </capabilities></hello>"
        );
        let exchanged = async {
            framer.send(&hello).await?;
            framer.recv().await
        }
        .await;
        let server_hello = match exchanged {
            Ok(reply) => reply,
            Err(err) => {
                client.disconnect().await;
                return Err(err);
            }
        };
        let parsed = xml::to_json(&server_hello)
            .map_err(|e| Error::Other(format!("invalid <hello> from device: {e}")))?;
        let hello = &parsed["hello"];
        let capabilities: Vec<String> = match &hello["capabilities"]["capability"] {
            Value::String(one) => vec![one.trim().to_owned()],
            Value::Array(list) => list
                .iter()
                .filter_map(Value::as_str)
                .map(|c| c.trim().to_owned())
                .collect(),
            _ => Vec::new(),
        };
        if capabilities.is_empty() {
            client.disconnect().await;
            return Err(Error::Other(
                "device did not send a NETCONF <hello> with capabilities".to_owned(),
            ));
        }
        if capabilities.iter().any(|c| c == CAP_BASE_11) {
            framer.use_chunked();
        }
        let session_id = hello["session-id"].as_str().map(str::to_owned);
        tracing::debug!(
            target = %client.addr(),
            session_id = session_id.as_deref().unwrap_or("-"),
            chunked = framer.is_chunked(),
            "NETCONF session ready"
        );
        Ok(Session {
            client,
            framer,
            session_id,
            capabilities,
        })
    }

    /// Manda um `<rpc>` e devolve o texto do `<rpc-reply>` e ele em JSON.
    async fn rpc(&mut self, operation: &str, timeout: Duration) -> Result<(String, Value)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed).to_string();
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| Error::Other("NETCONF session is not connected".to_owned()))?;
        let message = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <rpc message-id=\"{id}\" xmlns=\"{BASE_NS}\">{operation}</rpc>"
        );
        let exchange = async {
            session.framer.send(&message).await?;
            loop {
                let reply = session.framer.recv().await?;
                let parsed = xml::to_json(&reply)
                    .map_err(|e| Error::Other(format!("invalid NETCONF response: {e}")))?;
                let Some(body) = parsed.get("rpc-reply") else {
                    // Notificação ou outra mensagem fora de ordem: ignora.
                    tracing::debug!("ignored NETCONF message that was not an <rpc-reply>");
                    continue;
                };
                if let Some(got) = body.get("@message-id").and_then(Value::as_str)
                    && got != id
                {
                    tracing::debug!(%got, expected = %id, "ignored <rpc-reply> with a different message-id");
                    continue;
                }
                return Ok((reply, body.clone()));
            }
        };
        match tokio::time::timeout(timeout, exchange).await {
            Ok(result) => result,
            Err(_) => Err(Error::Timeout(timeout)),
        }
    }

    /// Fecha a sessão sem esperar resposta do equipamento.
    async fn drop_session(&mut self) {
        if let Some(session) = self.session.take() {
            drop(session.framer.into_inner());
            session.client.disconnect().await;
        }
    }
}

/// Nome de datastore (`running`, `candidate`, `startup` ...) ou URL.
fn datastore(
    attrs: &std::collections::BTreeMap<String, String>,
    name: &str,
    default: &str,
) -> Result<String> {
    let value = attrs.get(name).map_or(default, |v| v.trim());
    if value.is_empty()
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(Error::Other(format!(
            "invalid {name}=\"{value}\" (use running, candidate, startup ...)"
        )));
    }
    Ok(format!("<{value}/>"))
}

fn filter(request: &BlockRequest) -> String {
    let body = request.body.trim();
    if let Some(xpath) = request.attrs.get("filter") {
        return format!(
            "<filter type=\"xpath\" select=\"{}\"/>",
            xml::escape(xpath.trim())
        );
    }
    if body.is_empty() {
        String::new()
    } else if body.starts_with("<filter") {
        body.to_owned()
    } else {
        format!("<filter type=\"subtree\">{body}</filter>")
    }
}

fn choice(request: &BlockRequest, name: &str, allowed: &[&str], element: &str) -> Result<String> {
    match request.attrs.get(name).map(|v| v.trim()) {
        None => Ok(String::new()),
        Some(value) if allowed.contains(&value) => Ok(format!("<{element}>{value}</{element}>")),
        Some(value) => Err(Error::Other(format!(
            "invalid {name}=\"{value}\" (use {})",
            allowed.join(", ")
        ))),
    }
}

/// Monta o conteúdo do `<rpc>` a partir do bloco.
fn build_operation(op: &str, request: &BlockRequest) -> Result<String> {
    let attrs = &request.attrs;
    let body = request.body.trim();
    let needs_body = |what: &str| {
        if body.is_empty() {
            Err(Error::Other(format!(
                "<netconf op=\"{op}\"> requires {what} in its body"
            )))
        } else {
            Ok(())
        }
    };
    Ok(match op {
        "rpc" => {
            needs_body("an XML operation")?;
            body.to_owned()
        }
        "get" => format!("<get>{}</get>", filter(request)),
        "get-config" => format!(
            "<get-config><source>{}</source>{}</get-config>",
            datastore(attrs, "source", "running")?,
            filter(request)
        ),
        "edit-config" => {
            needs_body("a configuration")?;
            let config = if body.starts_with("<config") {
                body.to_owned()
            } else {
                format!("<config>{body}</config>")
            };
            format!(
                "<edit-config><target>{}</target>{}{}{}{config}</edit-config>",
                datastore(attrs, "target", "running")?,
                choice(
                    request,
                    "default_operation",
                    &["merge", "replace", "none"],
                    "default-operation"
                )?,
                choice(
                    request,
                    "test_option",
                    &["test-then-set", "set", "test-only"],
                    "test-option"
                )?,
                choice(
                    request,
                    "error_option",
                    &["stop-on-error", "continue-on-error", "rollback-on-error"],
                    "error-option"
                )?,
            )
        }
        "copy-config" => format!(
            "<copy-config><target>{}</target><source>{}</source></copy-config>",
            datastore(attrs, "target", "startup")?,
            datastore(attrs, "source", "running")?
        ),
        "delete-config" => format!(
            "<delete-config><target>{}</target></delete-config>",
            datastore(attrs, "target", "startup")?
        ),
        "lock" | "unlock" => format!(
            "<{op}><target>{}</target></{op}>",
            datastore(attrs, "target", "running")?
        ),
        "commit" => {
            let confirmed = attrs.get("confirmed").map(|v| v.trim()) == Some("true");
            let mut inner = String::new();
            if confirmed {
                inner.push_str("<confirmed/>");
            }
            if let Some(seconds) = attrs.get("confirm_timeout") {
                let seconds: u32 = seconds.trim().parse().map_err(|_| {
                    Error::Other(format!(
                        "invalid confirm_timeout=\"{seconds}\" (expected seconds)"
                    ))
                })?;
                inner.push_str(&format!("<confirm-timeout>{seconds}</confirm-timeout>"));
            }
            if inner.is_empty() {
                "<commit/>".to_owned()
            } else {
                format!("<commit>{inner}</commit>")
            }
        }
        "discard-changes" => "<discard-changes/>".to_owned(),
        "validate" => format!(
            "<validate><source>{}</source></validate>",
            datastore(attrs, "source", "candidate")?
        ),
        other => {
            return Err(Error::Other(format!(
                "unknown op=\"{other}\" (use get, get-config, edit-config, copy-config, \
                 delete-config, lock, unlock, commit, discard-changes, validate, capabilities ou rpc)"
            )));
        }
    })
}

/// Texto de um campo do `<rpc-error>` (pode vir com atributos, ex.:
/// `<error-message xml:lang="en">`).
fn field(error: &Value, name: &str) -> Option<String> {
    match error.get(name)? {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => map.get("#text").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    }
}

/// Erros (severidade `error`) da resposta, já em texto.
fn rpc_errors(reply: &Value) -> Vec<String> {
    let errors = match reply.get("rpc-error") {
        None => return Vec::new(),
        Some(Value::Array(list)) => list.clone(),
        Some(one) => vec![one.clone()],
    };
    errors
        .iter()
        .filter(|e| field(e, "error-severity").as_deref() != Some("warning"))
        .map(|e| {
            let tag = field(e, "error-tag").unwrap_or_else(|| "error".to_owned());
            match (field(e, "error-message"), field(e, "error-path")) {
                (Some(msg), Some(path)) => format!("{tag}: {} ({})", msg.trim(), path.trim()),
                (Some(msg), None) => format!("{tag}: {}", msg.trim()),
                (None, Some(path)) => format!("{tag} ({})", path.trim()),
                (None, None) => tag,
            }
        })
        .collect()
}

/// Conteúdo de `<data>...</data>` de um `<rpc-reply>`, como texto (com ou
/// sem prefixo de namespace). `<data/>` vira texto vazio.
fn data_content(raw: &str) -> Option<&str> {
    let mut search = 0;
    while let Some(found) = raw[search..].find('<') {
        let start = search + found;
        let rest = &raw[start + 1..];
        let name_len = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        let name = &rest[..name_len];
        let local = name.rsplit(':').next().unwrap_or(name);
        let end = rest.find('>')?;
        if local == "data" {
            if rest[..end].ends_with('/') {
                return Some("");
            }
            let content_start = start + 1 + end + 1;
            let close = format!("</{name}>");
            let close_at = raw.rfind(&close)?;
            return raw.get(content_start..close_at);
        }
        search = start + 1 + end;
    }
    None
}

/// O que vai em `x.structured`.
fn structured(reply: &Value) -> Value {
    if let Some(data) = reply.get("data") {
        return match data {
            Value::Null => json!({}),
            other => other.clone(),
        };
    }
    let Value::Object(map) = reply else {
        return json!({});
    };
    let content: serde_json::Map<String, Value> = map
        .iter()
        .filter(|(k, _)| !k.starts_with('@') && k.as_str() != "rpc-error")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if content.len() == 1 && content.contains_key("ok") {
        return json!({ "ok": true });
    }
    Value::Object(content)
}

#[async_trait]
impl Transport for NetconfTransport {
    fn name(&self) -> &str {
        "netconf"
    }

    fn default_port(&self) -> u16 {
        830
    }

    async fn connect(&mut self, target: &Target, credential: &Credential) -> Result<()> {
        if self.session.is_some() {
            self.close().await?;
        }
        let timeout = self.config.ssh.connect_timeout;
        let session = tokio::time::timeout(timeout, self.open(target, credential))
            .await
            .map_err(|_| Error::Timeout(timeout))??;
        self.session = Some(session);
        Ok(())
    }

    async fn execute(&mut self, request: &BlockRequest, _vars: &Vars) -> Result<Output> {
        if let Some(unknown) = request.attrs.keys().find(|k| !ATTRS.contains(&k.as_str())) {
            return Err(Error::Other(format!(
                "<netconf> does not recognize attribute `{unknown}` (use {})",
                ATTRS.join(", ")
            )));
        }
        let op = request.attrs.get("op").map_or("rpc", |v| v.trim());
        let started = Instant::now();

        if op == "capabilities" {
            let session = self
                .session
                .as_ref()
                .ok_or_else(|| Error::Other("NETCONF session is not connected".to_owned()))?;
            let mut output = Output::ok(session.capabilities.join("\n"), started.elapsed());
            output.structured = Some(json!({
                "session_id": session.session_id,
                "capabilities": session.capabilities,
            }));
            return Ok(output);
        }

        let adjusted;
        let request = match &self.tx {
            Some(_) if TX_OPS.contains(&op) => {
                return Err(Error::Other(format!(
                    "<netconf op=\"{op}\"> is not allowed inside <transaction>: commits and locks are automatic"
                )));
            }
            Some(_) if op == "edit-config" && !request.attrs.contains_key("target") => {
                let mut changed = request.clone();
                changed
                    .attrs
                    .insert("target".to_owned(), "candidate".to_owned());
                adjusted = changed;
                &adjusted
            }
            _ => request,
        };
        let operation = build_operation(op, request)?;
        let timeout = request.timeout(self.config.rpc_timeout)?;
        let (raw, reply) = match self.rpc(&operation, timeout).await {
            Ok(result) => result,
            Err(err) => {
                // Sem resposta não dá para confiar no estado da sessão.
                self.drop_session().await;
                return Err(err);
            }
        };
        let errors = rpc_errors(&reply);
        if !errors.is_empty() {
            return Err(Error::Device(errors.join("; ")));
        }
        let mut output = Output::ok(raw.trim().to_owned(), started.elapsed());
        output.structured = Some(structured(&reply));
        Ok(output)
    }

    async fn tx_begin(&mut self, options: &pongate_core::TxOptions) -> Result<bool> {
        if !self.has_capability(CAP_CANDIDATE) {
            return Ok(false);
        }
        self.call("<lock><target><running/></target></lock>")
            .await?;
        if let Err(err) = self
            .call("<lock><target><candidate/></target></lock>")
            .await
        {
            let _ = self
                .call("<unlock><target><running/></target></unlock>")
                .await;
            return Err(err);
        }
        // Começa da configuração em uso, sem sobras de outra sessão.
        if let Err(err) = self.call("<discard-changes/>").await {
            self.unlock_all().await;
            return Err(err);
        }
        self.tx = Some(Tx {
            confirm_timeout: options.confirm_timeout.as_secs().max(1),
            prepared: false,
            pending_confirm: false,
        });
        Ok(true)
    }

    async fn tx_prepare(&mut self) -> Result<()> {
        let Some(tx) = self.tx.clone() else {
            return Ok(());
        };
        let confirmed =
            self.has_capability(CAP_CONFIRMED_10) || self.has_capability(CAP_CONFIRMED_11);
        let operation = if confirmed {
            format!(
                "<commit><confirmed/><confirm-timeout>{}</confirm-timeout></commit>",
                tx.confirm_timeout
            )
        } else {
            "<commit/>".to_owned()
        };
        self.call(&operation).await?;
        self.tx = Some(Tx {
            prepared: true,
            pending_confirm: confirmed,
            ..tx
        });
        Ok(())
    }

    async fn tx_commit(&mut self) -> Result<()> {
        let Some(tx) = self.tx.clone() else {
            return Ok(());
        };
        if !tx.prepared {
            self.tx_prepare().await?;
            return Box::pin(self.tx_commit()).await;
        }
        if tx.pending_confirm {
            self.call("<commit/>").await?;
        }
        self.tx = None;
        self.unlock_all().await;
        Ok(())
    }

    async fn tx_abort(&mut self) -> Result<bool> {
        let Some(tx) = self.tx.take() else {
            return Ok(false);
        };
        let undone = if !tx.prepared {
            self.call("<discard-changes/>").await?;
            true
        } else if tx.pending_confirm {
            if self.has_capability(CAP_CONFIRMED_11) {
                self.call("<cancel-commit/>").await?;
            } else {
                // Sem cancel-commit (1.0): fechar a sessão antes da
                // confirmação faz o equipamento voltar sozinho.
                self.drop_session().await;
                return Ok(true);
            }
            true
        } else {
            false
        };
        self.unlock_all().await;
        Ok(undone)
    }

    async fn backup(&mut self) -> Result<Option<String>> {
        let raw = self
            .call("<get-config><source><running/></source></get-config>")
            .await?;
        Ok(Some(data_content(&raw).unwrap_or_default().to_owned()))
    }

    async fn restore(&mut self, config: &str) -> Result<Output> {
        let started = Instant::now();
        let config = config.trim();
        let edit = |target: &str| {
            format!(
                "<edit-config><target><{target}/></target>\
                 <default-operation>replace</default-operation>\
                 <config>{config}</config></edit-config>"
            )
        };
        let raw = if self.has_capability(CAP_CANDIDATE) {
            self.call("<lock><target><candidate/></target></lock>")
                .await?;
            let applied = async {
                self.call("<discard-changes/>").await?;
                self.call(&edit("candidate")).await?;
                self.call("<commit/>").await
            }
            .await;
            if applied.is_err() && self.session.is_some() {
                let _ = self.call("<discard-changes/>").await;
            }
            if self.session.is_some() {
                let _ = self
                    .call("<unlock><target><candidate/></target></unlock>")
                    .await;
            }
            applied?
        } else {
            self.call(&edit("running")).await?
        };
        let mut output = Output::ok(raw.trim().to_owned(), started.elapsed());
        output.structured = Some(json!({ "ok": true }));
        Ok(output)
    }

    async fn close(&mut self) -> Result<()> {
        self.tx = None;
        let Some(mut session) = self.session.take() else {
            return Ok(());
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let goodbye =
            format!("<rpc message-id=\"{id}\" xmlns=\"{BASE_NS}\"><close-session/></rpc>");
        let polite = async {
            session.framer.send(&goodbye).await?;
            session.framer.recv().await
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), polite).await;
        drop(session.framer.into_inner());
        session.client.disconnect().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(body: &str, attrs: &[(&str, &str)]) -> BlockRequest {
        BlockRequest {
            body: body.to_owned(),
            attrs: attrs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn builds_operations() {
        let r = request("<interfaces/>", &[("source", "candidate")]);
        assert_eq!(
            build_operation("get-config", &r).unwrap(),
            "<get-config><source><candidate/></source><filter type=\"subtree\"><interfaces/></filter></get-config>"
        );
        let r = request("", &[("filter", "/interfaces/interface[name='a']")]);
        assert_eq!(
            build_operation("get", &r).unwrap(),
            "<get><filter type=\"xpath\" select=\"/interfaces/interface[name=&apos;a&apos;]\"/></get>"
        );
        let r = request("<x/>", &[("default_operation", "replace")]);
        assert_eq!(
            build_operation("edit-config", &r).unwrap(),
            "<edit-config><target><running/></target><default-operation>replace</default-operation><config><x/></config></edit-config>"
        );
        let r = request("", &[("confirmed", "true"), ("confirm_timeout", "120")]);
        assert_eq!(
            build_operation("commit", &r).unwrap(),
            "<commit><confirmed/><confirm-timeout>120</confirm-timeout></commit>"
        );
        assert!(build_operation("edit-config", &request("", &[])).is_err());
        assert!(build_operation("rpc", &request("", &[])).is_err());
        assert!(build_operation("lock", &request("", &[("target", "a/>")])).is_err());
        assert!(build_operation("explode", &request("", &[])).is_err());
        assert!(
            build_operation("edit-config", &request("<x/>", &[("test_option", "nope")])).is_err()
        );
    }

    #[test]
    fn extracts_data_content() {
        assert_eq!(
            data_content("<rpc-reply message-id=\"1\"><data><a>1</a><b/></data></rpc-reply>"),
            Some("<a>1</a><b/>")
        );
        assert_eq!(
            data_content("<nc:rpc-reply><nc:data xmlns:nc=\"x\"><a/></nc:data></nc:rpc-reply>"),
            Some("<a/>")
        );
        assert_eq!(data_content("<rpc-reply><data/></rpc-reply>"), Some(""));
        assert_eq!(data_content("<rpc-reply><ok/></rpc-reply>"), None);
    }

    #[test]
    fn errors_and_structured_output() {
        let reply = xml::to_json(
            r#"<rpc-reply message-id="1"><rpc-error><error-tag>lock-denied</error-tag>
            <error-severity>error</error-severity><error-message xml:lang="en">Lock failed</error-message>
            </rpc-error><rpc-error><error-severity>warning</error-severity></rpc-error></rpc-reply>"#,
        )
        .unwrap();
        assert_eq!(
            rpc_errors(&reply["rpc-reply"]),
            ["lock-denied: Lock failed"]
        );

        let ok = xml::to_json(r#"<rpc-reply message-id="2"><ok/></rpc-reply>"#).unwrap();
        assert!(rpc_errors(&ok["rpc-reply"]).is_empty());
        assert_eq!(structured(&ok["rpc-reply"]), json!({ "ok": true }));

        let data = xml::to_json(r#"<rpc-reply><data><a>1</a></data></rpc-reply>"#).unwrap();
        assert_eq!(structured(&data["rpc-reply"]), json!({ "a": "1" }));
        let empty = xml::to_json(r#"<rpc-reply><data/></rpc-reply>"#).unwrap();
        assert_eq!(structured(&empty["rpc-reply"]), json!({}));
    }
}
