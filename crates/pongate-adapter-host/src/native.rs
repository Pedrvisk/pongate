use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use pongate_core::{BlockRequest, Credential, Error, Output, Result, Target, Transport, Vars};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Semaphore;

use crate::runtime::{Backend, Loaded, SecretValue};
use crate::{AdapterError, Limits};

const VERSION: u8 = 1;
const MAX_FRAME: usize = 16 * 1024 * 1024;
const WORKERS: usize = 4;
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Native {
    executable: PathBuf,
    idle: Mutex<Vec<Worker>>,
    capacity: Semaphore,
}

impl Native {
    pub(crate) fn new(path: PathBuf) -> std::result::Result<Self, AdapterError> {
        let io = |source| AdapterError::Io {
            path: path.display().to_string(),
            source,
        };
        if !path.symlink_metadata().map_err(io)?.file_type().is_file() {
            return Err(AdapterError::Config(
                "native adapter must be a regular file".into(),
            ));
        }
        let executable = path.canonicalize().map_err(io)?;
        Ok(Self {
            executable,
            idle: Mutex::new(Vec::new()),
            capacity: Semaphore::new(WORKERS),
        })
    }

    async fn call(&self, request: &Request<'_>) -> std::io::Result<Reply> {
        let _permit = self
            .capacity
            .acquire()
            .await
            .map_err(std::io::Error::other)?;
        let mut frame = Frame(vec![0; 4]);
        serde_json::to_writer(&mut frame, request)?;
        let len = u32::try_from(frame.0.len() - 4).map_err(std::io::Error::other)?;
        frame.0[..4].copy_from_slice(&len.to_be_bytes());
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
        let reply = worker.exchange(&frame.0).await?;
        self.idle
            .lock()
            .map_err(|_| std::io::Error::other("worker pool unavailable"))?
            .push(worker);
        Ok(reply)
    }
}

struct Frame(Vec<u8>);

impl std::io::Write for Frame {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > (MAX_FRAME + 4).saturating_sub(self.0.len()) {
            return Err(std::io::Error::other("request exceeds frame limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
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

async fn read_reply(mut stream: impl AsyncReadExt + Unpin) -> std::io::Result<Reply> {
    let len = stream.read_u32().await? as usize;
    if !(1..=MAX_FRAME).contains(&len) {
        return Err(std::io::Error::other("invalid frame length"));
    }
    let mut frame = vec![0; len];
    stream.read_exact(&mut frame).await?;
    let reply: Reply = serde_json::from_slice(&frame)?;
    if reply.version != VERSION || reply.output.is_some() == reply.error.is_some() {
        return Err(std::io::Error::other("invalid native adapter reply"));
    }
    Ok(reply)
}

#[derive(Serialize)]
struct Request<'a> {
    version: u8,
    session: u64,
    tag: &'a str,
    target: WireTarget<'a>,
    body: &'a str,
    attrs: &'a BTreeMap<String, String>,
    vars: &'a Vars,
    config: &'a BTreeMap<String, String>,
    db: &'a [String],
    credential: Option<&'a SecretValue>,
}

#[derive(Serialize)]
struct WireTarget<'a> {
    host: &'a str,
    port: u16,
    platform: &'a str,
}

#[derive(Deserialize)]
struct Reply {
    version: u8,
    output: Option<ReplyOutput>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct ReplyOutput {
    raw: String,
    parsed: Option<serde_json::Value>,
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
        let Backend::Native(native) = &self.adapter.backend else {
            return Err(Error::Other("expected a native adapter".into()));
        };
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
            tag: &self.tag,
            target: WireTarget {
                host: &target.host,
                port: target.port,
                platform: &target.platform,
            },
            body: &request.body,
            attrs: &request.attrs,
            vars,
            config: &self.adapter.config,
            db: &self.adapter.db,
            credential: credential.as_ref(),
        };
        let started = Instant::now();
        let reply = tokio::time::timeout(timeout, native.call(&request))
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
        let wrong_version = frame(br#"{"version":2,"output":{"raw":"ok"}}"#);
        assert!(read_reply(wrong_version.as_slice()).await.is_err());
        let ambiguous = frame(br#"{"version":1,"output":{"raw":"ok"},"error":"failed"}"#);
        assert!(read_reply(ambiguous.as_slice()).await.is_err());
        assert!(read_reply(u32::MAX.to_be_bytes().as_slice()).await.is_err());
        assert!(read_reply(&ok[..ok.len() - 1]).await.is_err());
    }
}
