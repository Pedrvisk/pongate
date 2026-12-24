use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use pongate_adapter_sdk::v1::{
    Credential as SecretValue, Reply, Request, Target as WireTarget, VERSION, encode_frame,
    read_frame_async,
};
use pongate_core::{BlockRequest, Credential, Error, Output, Result, Target, Transport, Vars};
use tokio::io::{AsyncRead, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Semaphore;

use crate::{AdapterError, Installed, Limits};

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Loaded {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) tags: Vec<String>,
    config: BTreeMap<String, String>,
    net: Vec<String>,
    pub(crate) db: Vec<String>,
    secrets: Mutex<BTreeMap<String, SecretValue>>,
    granted_secrets: Vec<String>,
    native: Native,
}

impl Loaded {
    pub(crate) fn new(
        installed: &Installed,
        workers: usize,
    ) -> std::result::Result<Self, AdapterError> {
        if workers == 0 || workers > 64 {
            return Err(AdapterError::Config(
                "native worker count must be between 1 and 64".to_owned(),
            ));
        }
        let permissions = installed.permissions();
        Ok(Self {
            name: installed.name().to_owned(),
            version: installed.manifest.adapter.version.clone(),
            tags: installed.manifest.provides.tags.clone(),
            config: installed.effective_config(),
            net: permissions.net,
            db: permissions.db,
            secrets: Mutex::new(BTreeMap::new()),
            granted_secrets: permissions.secrets,
            native: Native {
                executable: installed.validate_native()?,
                idle: Mutex::new(Vec::new()),
                capacity: Semaphore::new(workers),
            },
        })
    }

    pub(crate) fn net(&self) -> &[String] {
        &self.net
    }

    pub(crate) fn granted_secrets(&self) -> &[String] {
        &self.granted_secrets
    }

    pub(crate) fn set_secret(&self, name: &str, username: Option<String>, password: String) {
        if !self.granted_secrets.iter().any(|s| s == name) {
            return;
        }
        if let Ok(mut secrets) = self.secrets.lock() {
            secrets.insert(name.to_owned(), SecretValue { username, password });
        }
    }

    fn secret(&self, name: &str) -> Option<SecretValue> {
        if !self.granted_secrets.iter().any(|s| s == name) {
            return None;
        }
        self.secrets.lock().ok().and_then(|s| s.get(name).cloned())
    }

    pub(crate) fn secret_values(&self) -> Vec<String> {
        self.secrets
            .lock()
            .map(|s| s.values().map(|v| v.password.clone()).collect())
            .unwrap_or_default()
    }
}

struct Native {
    executable: PathBuf,
    idle: Mutex<Vec<Worker>>,
    capacity: Semaphore,
}

impl Native {
    async fn call(&self, request: &Request<'_>) -> std::io::Result<Reply> {
        let _permit = self
            .capacity
            .acquire()
            .await
            .map_err(std::io::Error::other)?;
        let frame = encode_frame(request)?;
        let idle = self
            .idle
            .lock()
            .map_err(|_| std::io::Error::other("worker pool unavailable"))?
            .pop();
        // The worker is dropped on cancellation, so a partial reply is never reused.
        let mut worker = match idle {
            Some(worker) => worker,
            None => Worker::spawn(&self.executable)?,
        };
        let reply = worker.exchange(&frame).await?;
        self.idle
            .lock()
            .map_err(|_| std::io::Error::other("worker pool unavailable"))?
            .push(worker);
        Ok(reply)
    }
}

struct Worker {
    _child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

impl Worker {
    fn spawn(executable: &std::path::Path) -> std::io::Result<Self> {
        let mut command = Command::new(executable);
        command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        if let Some(directory) = executable.parent() {
            command.current_dir(directory);
        }
        let mut child = command.spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("missing worker stdin"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("missing worker stdout"))?;
        Ok(Self {
            _child: child,
            input,
            output,
        })
    }

    async fn exchange(&mut self, frame: &[u8]) -> std::io::Result<Reply> {
        self.input.write_all(frame).await?;
        read_reply(&mut self.output).await
    }
}

async fn read_reply(mut stream: impl AsyncRead + Unpin) -> std::io::Result<Reply> {
    let reply: Reply = read_frame_async(&mut stream)
        .await?
        .ok_or(std::io::ErrorKind::UnexpectedEof)?;
    reply.validate()?;
    Ok(reply)
}

pub(crate) struct NativeTransport {
    adapter: Arc<Loaded>,
    tag: String,
    limits: Limits,
    target: Option<Target>,
    session: u64,
}

impl NativeTransport {
    pub(crate) fn new(adapter: Arc<Loaded>, tag: String, limits: Limits) -> Self {
        Self {
            adapter,
            tag,
            limits,
            target: None,
            session: 0,
        }
    }
}

#[async_trait]
impl Transport for NativeTransport {
    fn name(&self) -> &str {
        &self.adapter.name
    }

    fn default_port(&self) -> u16 {
        0
    }

    async fn connect(&mut self, target: &Target, _credential: &Credential) -> Result<()> {
        self.target = Some(target.clone());
        self.session = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn execute(&mut self, request: &BlockRequest, vars: &Vars) -> Result<Output> {
        let target = self
            .target
            .as_ref()
            .ok_or_else(|| Error::Other("native adapter not connected".into()))?;
        let timeout = request.timeout(self.limits.call_timeout)?;
        let credential = request
            .attrs
            .get("credential")
            .or_else(|| self.adapter.config.get("credential"))
            .filter(|name| !name.trim().is_empty())
            .map(|name| {
                self.adapter.secret(name).ok_or_else(|| {
                    Error::Other("native adapter credential is not available".into())
                })
            })
            .transpose()?;
        let request = Request {
            version: VERSION,
            session: self.session,
            tag: Cow::Borrowed(&self.tag),
            target: WireTarget {
                host: Cow::Borrowed(&target.host),
                port: target.port,
                platform: Cow::Borrowed(&target.platform),
            },
            body: Cow::Borrowed(&request.body),
            attrs: Cow::Borrowed(&request.attrs),
            vars: Cow::Borrowed(vars),
            config: Cow::Borrowed(&self.adapter.config),
            db: Cow::Borrowed(&self.adapter.db),
            credential,
        };
        let started = Instant::now();
        let reply = tokio::time::timeout(timeout, self.adapter.native.call(&request))
            .await
            .map_err(|_| Error::Timeout(timeout))?
            .map_err(|_| Error::Other(format!("native adapter {} worker failed", self.name())))?;
        let output = reply.output.ok_or_else(|| {
            Error::Other(format!(
                "native adapter {} rejected the request",
                self.name()
            ))
        })?;
        let mut result = Output::ok(output.raw, started.elapsed());
        result.structured = output.parsed;
        Ok(result)
    }

    async fn close(&mut self) -> Result<()> {
        self.target = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reply_validation() {
        fn frame(json: &[u8]) -> Vec<u8> {
            [
                u32::try_from(json.len())
                    .unwrap_or_default()
                    .to_be_bytes()
                    .as_slice(),
                json,
            ]
            .concat()
        }
        let ok = frame(br#"{"version":1,"output":{"raw":"ok","parsed":42}}"#);
        assert!(read_reply(ok.as_slice()).await.is_ok());
        for json in [
            br#"{"version":1,"output":{"raw":""}}"#.as_slice(),
            br#"{"version":1,"output":{"raw":"","parsed":null}}"#,
            br#"{"version":1,"error":""}"#,
        ] {
            assert!(read_reply(frame(json).as_slice()).await.is_ok());
        }
        let wrong_version = frame(br#"{"version":2,"output":{"raw":"ok"}}"#);
        assert!(read_reply(wrong_version.as_slice()).await.is_err());
        let ambiguous = frame(br#"{"version":1,"output":{"raw":"ok"},"error":"failed"}"#);
        assert!(read_reply(ambiguous.as_slice()).await.is_err());
        assert!(read_reply(u32::MAX.to_be_bytes().as_slice()).await.is_err());
        assert!(read_reply(&ok[..ok.len() - 1]).await.is_err());
    }
}
