use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use regex::Regex;

const BASE_11: &str = "urn:ietf:params:netconf:base:1.1";
const EOM: &[u8] = b"]]>]]>";

/// Opções do servidor NETCONF falso (subsistema `netconf` do
/// [`FakeSshServer`](crate::FakeSshServer)).
#[derive(Debug, Clone)]
pub struct NetconfOptions {
    /// Anuncia `base:1.1` (framing por pedaços). `false` = só 1.0.
    pub base_11: bool,
    /// Tem datastore `candidate` (e aceita `commit`/`discard-changes`).
    pub candidate: bool,
    /// Anuncia `:confirmed-commit:1.1` (aceita `commit confirmed` e
    /// `cancel-commit`).
    pub confirmed_commit: bool,
    pub hostname: String,
    /// Interfaces iniciais: nome e descrição.
    pub interfaces: Vec<(String, String)>,
}

impl Default for NetconfOptions {
    fn default() -> Self {
        Self {
            base_11: true,
            candidate: true,
            confirmed_commit: true,
            hostname: "R1".to_owned(),
            interfaces: vec![
                ("GigabitEthernet1".to_owned(), "uplink".to_owned()),
                ("GigabitEthernet2".to_owned(), String::new()),
            ],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Config {
    hostname: String,
    interfaces: BTreeMap<String, String>,
}

/// Estado compartilhado por todas as sessões do servidor.
#[derive(Debug)]
pub(crate) struct NetconfState {
    opts: NetconfOptions,
    running: Config,
    candidate: Config,
    locks: BTreeMap<String, u32>,
    /// `commit confirmed` esperando confirmação: sessão e a configuração
    /// de antes, para voltar.
    pending_confirm: Option<(u32, Config)>,
    next_session: AtomicU32,
    /// Operações recebidas, na ordem (`get-config`, `edit-config` ...).
    pub(crate) rpcs: Vec<String>,
}

impl NetconfState {
    pub(crate) fn new(opts: NetconfOptions) -> Self {
        let config = Config {
            hostname: opts.hostname.clone(),
            interfaces: opts.interfaces.iter().cloned().collect(),
        };
        Self {
            opts,
            running: config.clone(),
            candidate: config,
            locks: BTreeMap::new(),
            pending_confirm: None,
            next_session: AtomicU32::new(1),
            rpcs: Vec::new(),
        }
    }
}

/// Uma sessão NETCONF: máquina de estados `bytes in -> bytes out`.
pub(crate) struct FakeNetconf {
    state: Arc<Mutex<NetconfState>>,
    session_id: u32,
    buf: Vec<u8>,
    chunked: bool,
    got_hello: bool,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("invalid testkit regex: {e}"))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

impl FakeNetconf {
    pub(crate) fn new(state: Arc<Mutex<NetconfState>>) -> Self {
        let session_id = state
            .lock()
            .map(|s| s.next_session.fetch_add(1, Ordering::Relaxed))
            .unwrap_or(0);
        Self {
            state,
            session_id,
            buf: Vec::new(),
            chunked: false,
            got_hello: false,
        }
    }

    /// `<hello>` do servidor, mandado assim que o subsistema abre.
    pub(crate) fn hello(&self) -> Vec<u8> {
        let base11 = self.state.lock().map(|s| s.opts.base_11).unwrap_or(false);
        let candidate = self.state.lock().map(|s| s.opts.candidate).unwrap_or(false);
        let confirmed = self
            .state
            .lock()
            .map(|s| s.opts.candidate && s.opts.confirmed_commit)
            .unwrap_or(false);
        let mut caps = String::from("<capability>urn:ietf:params:netconf:base:1.0</capability>\n");
        if base11 {
            caps.push_str(&format!("<capability>{BASE_11}</capability>\n"));
        }
        if candidate {
            caps.push_str(
                "<capability>urn:ietf:params:netconf:capability:candidate:1.0</capability>\n",
            );
        }
        if confirmed {
            caps.push_str(
                "<capability>urn:ietf:params:netconf:capability:confirmed-commit:1.1</capability>\n",
            );
        }
        caps.push_str(
            "<capability>urn:ietf:params:xml:ns:yang:ietf-interfaces?module=ietf-interfaces</capability>",
        );
        let hello = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<hello xmlns=\"urn:ietf:params:xml:ns:netconf:base:1.0\">\n<capabilities>\n{caps}\n</capabilities>\n<session-id>{}</session-id>\n</hello>",
            self.session_id
        );
        let mut out = hello.into_bytes();
        out.extend_from_slice(EOM);
        out
    }

    fn frame(&self, message: &str) -> Vec<u8> {
        if self.chunked {
            // Divide em dois pedaços para exercitar o cliente.
            let bytes = message.as_bytes();
            let half = bytes.len() / 2;
            let mut out = Vec::new();
            for part in [&bytes[..half], &bytes[half..]] {
                if !part.is_empty() {
                    out.extend_from_slice(format!("\n#{}\n", part.len()).as_bytes());
                    out.extend_from_slice(part);
                }
            }
            out.extend_from_slice(b"\n##\n");
            out
        } else {
            let mut out = message.as_bytes().to_vec();
            out.extend_from_slice(EOM);
            out
        }
    }

    /// Próxima mensagem completa no buffer.
    fn next_message(&mut self) -> Option<String> {
        if self.chunked {
            let mut msg = Vec::new();
            let mut pos = 0;
            loop {
                while pos < self.buf.len() && self.buf[pos] == b'\n' {
                    pos += 1;
                }
                if pos + 1 >= self.buf.len() || self.buf[pos] != b'#' {
                    return None;
                }
                if self.buf[pos + 1] == b'#' {
                    if self.buf.get(pos + 2) != Some(&b'\n') {
                        return None;
                    }
                    self.buf.drain(..pos + 3);
                    return Some(String::from_utf8_lossy(&msg).into_owned());
                }
                let rest = &self.buf[pos + 1..];
                let nl = rest.iter().position(|&b| b == b'\n')?;
                let size: usize = std::str::from_utf8(&rest[..nl]).ok()?.parse().ok()?;
                let start = pos + 1 + nl + 1;
                if self.buf.len() < start + size {
                    return None;
                }
                msg.extend_from_slice(&self.buf[start..start + size]);
                pos = start + size;
            }
        } else {
            let pos = self.buf.windows(EOM.len()).position(|w| w == EOM)?;
            let msg = String::from_utf8_lossy(&self.buf[..pos]).into_owned();
            self.buf.drain(..pos + EOM.len());
            Some(msg)
        }
    }

    pub(crate) fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        while let Some(message) = self.next_message() {
            if !self.got_hello {
                self.got_hello = true;
                let base11 = self.state.lock().map(|s| s.opts.base_11).unwrap_or(false);
                if base11 && message.contains(BASE_11) {
                    self.chunked = true;
                }
                continue;
            }
            let reply = self.handle(&message);
            out.extend(self.frame(&reply));
        }
        out
    }

    fn handle(&mut self, message: &str) -> String {
        let id = re(r#"message-id="([^"]*)""#)
            .captures(message)
            .map(|c| c[1].to_owned())
            .unwrap_or_default();
        let op = re(r"<rpc[^>]*>\s*<(?:[\w-]+:)?([\w-]+)")
            .captures(message)
            .map(|c| c[1].to_owned())
            .unwrap_or_default();
        let reply = |body: &str| {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rpc-reply message-id=\"{id}\" xmlns=\"urn:ietf:params:xml:ns:netconf:base:1.0\">\n{body}\n</rpc-reply>"
            )
        };
        let error = |tag: &str, msg: &str| {
            reply(&format!(
                "<rpc-error><error-type>application</error-type><error-tag>{tag}</error-tag><error-severity>error</error-severity><error-message xml:lang=\"en\">{}</error-message></rpc-error>",
                escape(msg)
            ))
        };

        let Ok(mut state) = self.state.lock() else {
            return error("operation-failed", "state unavailable");
        };
        state.rpcs.push(op.clone());
        let datastore = |tag: &str| {
            re(&format!(r"<{tag}>\s*<(\w+)\s*/>"))
                .captures(message)
                .map(|c| c[1].to_owned())
        };
        let session = self.session_id;

        match op.as_str() {
            "get" | "get-config" => {
                let source = if op == "get" {
                    "running".to_owned()
                } else {
                    datastore("source").unwrap_or_default()
                };
                let config = match source.as_str() {
                    "running" => state.running.clone(),
                    "candidate" if state.opts.candidate => state.candidate.clone(),
                    other => {
                        return error(
                            "invalid-value",
                            &format!("datastore {other} does not exist"),
                        );
                    }
                };
                let mut data = format!(
                    "<system xmlns=\"urn:example:system\"><hostname>{}</hostname></system>",
                    escape(&config.hostname)
                );
                data.push_str("<interfaces xmlns=\"urn:ietf:params:xml:ns:yang:ietf-interfaces\">");
                for (name, description) in &config.interfaces {
                    data.push_str(&format!(
                        "<interface><name>{}</name><description>{}</description><enabled>true</enabled></interface>",
                        escape(name),
                        escape(description)
                    ));
                }
                data.push_str("</interfaces>");
                if op == "get" {
                    data.push_str(
                        "<system-state xmlns=\"urn:example:system\"><uptime>86400</uptime></system-state>",
                    );
                }
                reply(&format!("<data>{data}</data>"))
            }
            "edit-config" => {
                let target = datastore("target").unwrap_or_default();
                if target == "candidate" && !state.opts.candidate {
                    return error("invalid-value", "missing candidate datastore");
                }
                if target != "running" && target != "candidate" {
                    return error(
                        "invalid-value",
                        &format!("datastore {target} does not exist"),
                    );
                }
                if let Some(owner) = state.locks.get(&target)
                    && *owner != session
                {
                    return error("in-use", &format!("{target} locked by session {owner}"));
                }
                if message.contains("<invalid") {
                    return error("invalid-value", "unknown element: invalid");
                }
                let mut config = if target == "running" {
                    state.running.clone()
                } else {
                    state.candidate.clone()
                };
                if message.contains("<default-operation>replace</default-operation>") {
                    config.interfaces.clear();
                }
                if let Some(c) = re(r"<hostname>([^<]*)</hostname>").captures(message) {
                    config.hostname = unescape(&c[1]);
                }
                let name_re = re(r"<name>([^<]*)</name>");
                let desc_re = re(r"<description>([^<]*)</description>");
                for c in re(r"(?s)<interface(\s[^>]*)?>(.*?)</interface>").captures_iter(message) {
                    let attrs = c.get(1).map_or("", |m| m.as_str());
                    let body = &c[2];
                    let Some(name) = name_re.captures(body).map(|n| unescape(&n[1])) else {
                        continue;
                    };
                    if attrs.contains("operation=\"delete\"") {
                        config.interfaces.remove(&name);
                        continue;
                    }
                    let description = desc_re
                        .captures(body)
                        .map(|d| unescape(&d[1]))
                        .unwrap_or_default();
                    config.interfaces.insert(name, description);
                }
                if target == "running" {
                    state.running = config;
                } else {
                    state.candidate = config;
                }
                reply("<ok/>")
            }
            "commit" if state.opts.candidate => {
                let confirmed = message.contains("<confirmed");
                if confirmed && !state.opts.confirmed_commit {
                    return error("operation-not-supported", "confirmed-commit unavailable");
                }
                if confirmed {
                    if state.pending_confirm.is_none() {
                        let before = state.running.clone();
                        state.pending_confirm = Some((session, before));
                    }
                } else {
                    state.pending_confirm = None;
                }
                state.running = state.candidate.clone();
                reply("<ok/>")
            }
            "cancel-commit" if state.opts.confirmed_commit => match state.pending_confirm.take() {
                Some((_, before)) => {
                    state.running = before.clone();
                    state.candidate = before;
                    reply("<ok/>")
                }
                None => error("operation-failed", "no confirmed commit pending"),
            },
            "discard-changes" if state.opts.candidate => {
                state.candidate = state.running.clone();
                reply("<ok/>")
            }
            "lock" | "unlock" => {
                let target = datastore("target").unwrap_or_default();
                let owner = state.locks.get(&target).copied();
                match (op.as_str(), owner) {
                    ("lock", Some(other)) if other != session => error(
                        "lock-denied",
                        &format!("Lock failed, lock is already held by session {other}"),
                    ),
                    ("lock", _) => {
                        state.locks.insert(target, session);
                        reply("<ok/>")
                    }
                    ("unlock", Some(other)) if other == session => {
                        state.locks.remove(&target);
                        reply("<ok/>")
                    }
                    _ => error("operation-failed", "unlock without a lock"),
                }
            }
            "validate" | "copy-config" | "close-session" => reply("<ok/>"),
            "echo" => {
                let text = re(r"(?s)<echo[^>]*>(.*)</echo>")
                    .captures(message)
                    .map(|c| c[1].to_owned())
                    .unwrap_or_default();
                reply(&format!("<echoed xmlns=\"urn:example\">{text}</echoed>"))
            }
            other => error(
                "operation-not-supported",
                &format!("unsupported operation {other}"),
            ),
        }
    }
}

impl Drop for FakeNetconf {
    fn drop(&mut self) {
        // Sessão encerrada solta os locks dela.
        if let Ok(mut state) = self.state.lock() {
            let session = self.session_id;
            state.locks.retain(|_, owner| *owner != session);
            // Sessão do commit confirmado caiu antes de confirmar: volta.
            if state
                .pending_confirm
                .as_ref()
                .is_some_and(|(s, _)| *s == session)
                && let Some((_, before)) = state.pending_confirm.take()
            {
                state.running = before.clone();
                state.candidate = before;
            }
        }
    }
}
