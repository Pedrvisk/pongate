use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use pongate_adapter_sdk::v1::{
    DeviceCredential as SecretValue, DeviceRequest as Request, Reply, Target as WireTarget,
    VERSION, encode_frame, read_frame_async,
};
use pongate_core::{BlockRequest, Credential, Error, Output, Result, Target, Transport, Vars};
use tokio::io::{AsyncRead, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore};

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
    device_credentials: bool,
    granted_secrets: Vec<String>,
    native: Arc<Native>,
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
            device_credentials: installed.manifest.provides.device_credentials,
            granted_secrets: permissions.secrets,
            native: Arc::new(Native {
                executable: installed.validate_native()?,
                #[cfg(test)]
                test_command: None,
                sessions: Mutex::new(BTreeMap::new()),
                create_lock: AsyncMutex::new(()),
                capacity: Arc::new(Semaphore::new(workers)),
            }),
        })
    }

    pub(crate) fn net(&self) -> &[String] {
        &self.net
    }

    pub(crate) fn granted_secrets(&self) -> &[String] {
        &self.granted_secrets
    }

    pub(crate) fn set_secret(&self, name: &str, value: SecretValue) {
        if !self.granted_secrets.iter().any(|s| s == name) {
            return;
        }
        if let Ok(mut secrets) = self.secrets.lock() {
            secrets.insert(name.to_owned(), value);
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
            .map(|s| {
                s.values()
                    .flat_map(|v| [&v.password, &v.enable, &v.private_key, &v.passphrase])
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct Native {
    executable: PathBuf,
    #[cfg(test)]
    test_command: Option<(String, Vec<String>)>,
    sessions: Mutex<BTreeMap<u64, Arc<WorkerSession>>>,
    create_lock: AsyncMutex<()>,
    capacity: Arc<Semaphore>,
}

struct WorkerSession {
    worker: AsyncMutex<Worker>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for WorkerSession {
    fn drop(&mut self) {
        let mut worker = self.worker.try_lock().ok();
        if let Some(worker) = worker.as_mut() {
            worker._child.start_kill().ok();
        }
    }
}

struct SessionCallGuard {
    native: std::sync::Weak<Native>,
    session_id: u64,
    keep: bool,
}

impl Drop for SessionCallGuard {
    fn drop(&mut self) {
        if !self.keep
            && let Some(native) = self.native.upgrade()
        {
            native.close_session(self.session_id);
        }
    }
}

impl Native {
    async fn call(self: &Arc<Self>, request: &Request<'_>) -> std::io::Result<Reply> {
        let frame = encode_frame(request)?;
        let session_id = request.session;
        let session = {
            let existing = self
                .sessions
                .lock()
                .map_err(|_| std::io::Error::other("worker sessions unavailable"))?
                .get(&session_id)
                .cloned();
            if let Some(existing) = existing {
                existing
            } else {
                let _create = self.create_lock.lock().await;
                let existing = self
                    .sessions
                    .lock()
                    .map_err(|_| std::io::Error::other("worker sessions unavailable"))?
                    .get(&session_id)
                    .cloned();
                if let Some(existing) = existing {
                    existing
                } else {
                    let permit = self.capacity.clone().try_acquire_owned().map_err(|_| {
                        std::io::Error::other("native adapter session capacity reached")
                    })?;
                    let session = Arc::new(WorkerSession {
                        worker: AsyncMutex::new(Worker::spawn(
                            &self.executable,
                            #[cfg(test)]
                            self.test_command.as_ref(),
                        )?),
                        _permit: permit,
                    });
                    self.sessions
                        .lock()
                        .map_err(|_| std::io::Error::other("worker sessions unavailable"))?
                        .insert(session_id, Arc::clone(&session));
                    session
                }
            }
        };
        let mut guard = SessionCallGuard {
            native: Arc::downgrade(self),
            session_id,
            keep: false,
        };
        let mut worker = session.worker.lock().await;
        let reply = worker.exchange(&frame).await?;
        guard.keep = true;
        Ok(reply)
    }

    fn close_session(&self, session_id: u64) {
        let removed = self
            .sessions
            .lock()
            .ok()
            .and_then(|mut sessions| sessions.remove(&session_id));
        if let Some(session) = removed {
            match session.worker.try_lock() {
                Ok(mut worker) => {
                    worker._child.start_kill().ok();
                }
                Err(_) => {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        let session = Arc::clone(&session);
                        handle.spawn(async move {
                            let mut worker = session.worker.lock().await;
                            worker._child.start_kill().ok();
                        });
                        return;
                    }
                }
            }
            drop(session);
        }
    }
}

struct Worker {
    _child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

pub(crate) fn wire_credential(credential: &Credential) -> Option<SecretValue> {
    use pongate_core::CredentialKind;
    let mut wire = SecretValue::default();
    match &credential.kind {
        CredentialKind::Password {
            username,
            password,
            enable,
        } => {
            wire.username = Some(username.clone());
            wire.password = Some(password.expose().to_owned());
            wire.enable = enable.as_ref().map(|s| s.expose().to_owned());
        }
        CredentialKind::Key {
            username,
            private_key,
            passphrase,
        } => {
            wire.username = Some(username.clone());
            wire.private_key = Some(private_key.expose().to_owned());
            wire.passphrase = passphrase.as_ref().map(|s| s.expose().to_owned());
        }
        CredentialKind::SnmpCommunity { community } => {
            wire.password = Some(community.expose().to_owned())
        }
        CredentialKind::SnmpV3 { .. } => return None,
    }
    Some(wire)
}

fn for_worker(mut value: SecretValue, tag: &str, extended: bool) -> Result<SecretValue> {
    if value.private_key.is_some() && !(extended && tag == "ssh") {
        return Err(Error::Unsupported(
            "adapter does not support SSH keys".into(),
        ));
    }
    if !extended || !matches!(tag, "ssh" | "telnet") {
        value.enable = None;
    }
    Ok(value)
}

impl Worker {
    fn spawn(
        executable: &std::path::Path,
        #[cfg(test)] test_command: Option<&(String, Vec<String>)>,
    ) -> std::io::Result<Self> {
        #[cfg(test)]
        let mut command = if let Some((program, args)) = test_command {
            let mut command = Command::new(program);
            command.args(args).arg(executable);
            command
        } else {
            Command::new(executable)
        };
        #[cfg(not(test))]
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
    credential: Option<Credential>,
    session: u64,
}

impl NativeTransport {
    pub(crate) fn new(adapter: Arc<Loaded>, tag: String, limits: Limits) -> Self {
        Self {
            adapter,
            tag,
            limits,
            target: None,
            credential: None,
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
        match self.tag.as_str() {
            "ssh" => 22,
            "telnet" => 23,
            "netconf" => 830,
            "snmp" => 161,
            _ => 0,
        }
    }

    async fn connect(&mut self, target: &Target, credential: &Credential) -> Result<()> {
        self.target = Some(target.clone());
        self.credential = Some(credential.clone());
        self.session = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn execute(&mut self, request: &BlockRequest, vars: &Vars) -> Result<Output> {
        let target = self
            .target
            .as_ref()
            .ok_or_else(|| Error::Other("native adapter not connected".into()))?;
        let timeout = request.timeout(self.limits.call_timeout)?;
        let configured_credential = request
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
        let credential = if let Some(configured) = configured_credential {
            Some(configured)
        } else if let Some(selected) = self.credential.as_ref() {
            Some(wire_credential(selected).ok_or_else(|| {
                Error::Unsupported(
                    "selected credential type is not supported by native adapter IPC v1".to_owned(),
                )
            })?)
        } else {
            None
        };
        let credential = credential
            .map(|value| for_worker(value, &self.tag, self.adapter.device_credentials))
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
            net: Cow::Borrowed(&self.adapter.net),
            credential,
        };
        let started = Instant::now();
        let reply = tokio::time::timeout(timeout, self.adapter.native.clone().call(&request))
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
        self.adapter.native.close_session(self.session);
        self.target = None;
        self.credential = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_password_and_community_credentials_are_supported_by_ipc_v1() {
        let password = Credential {
            name: "ssh".to_owned(),
            kind: pongate_core::CredentialKind::Password {
                username: "operator".to_owned(),
                password: pongate_core::Secret::new("pw"),
                enable: Some(pongate_core::Secret::new("enable")),
            },
        };
        let wire = wire_credential(&password).unwrap();
        assert_eq!(wire.username.as_deref(), Some("operator"));
        assert_eq!(wire.password.as_deref(), Some("pw"));
        for tag in ["ssh", "telnet"] {
            assert_eq!(
                for_worker(wire.clone(), tag, true)
                    .unwrap()
                    .enable
                    .as_deref(),
                Some("enable")
            );
            assert!(
                for_worker(wire.clone(), tag, false)
                    .unwrap()
                    .enable
                    .is_none()
            );
        }
        assert!(for_worker(wire, "mysql", true).unwrap().enable.is_none());

        let key = Credential {
            name: "ssh-key".to_owned(),
            kind: pongate_core::CredentialKind::Key {
                username: "admin".to_owned(),
                private_key: pongate_core::Secret::new("PRIVATE KEY"),
                passphrase: Some(pongate_core::Secret::new("phrase")),
            },
        };
        let wire = wire_credential(&key).unwrap();
        assert!(for_worker(wire.clone(), "telnet", true).is_err());
        assert!(for_worker(wire.clone(), "ssh", false).is_err());
        let key = for_worker(wire, "ssh", true).unwrap();
        assert!(key.password.is_none());
        assert_eq!(key.private_key.as_deref(), Some("PRIVATE KEY"));
        assert_eq!(key.passphrase.as_deref(), Some("phrase"));

        let community = Credential {
            name: "snmp".to_owned(),
            kind: pongate_core::CredentialKind::SnmpCommunity {
                community: pongate_core::Secret::new("public"),
            },
        };
        let wire = wire_credential(&community).unwrap();
        assert_eq!(wire.username, None);
        assert_eq!(wire.password.as_deref(), Some("public"));
    }

    #[test]
    fn native_protocol_tags_use_standard_default_ports() {
        let loaded = Arc::new(Loaded {
            name: "demo".to_owned(),
            version: "0.1.0".to_owned(),
            tags: vec![],
            config: BTreeMap::new(),
            net: vec![],
            db: vec![],
            secrets: Mutex::new(BTreeMap::new()),
            device_credentials: false,
            granted_secrets: vec![],
            native: Arc::new(Native {
                executable: PathBuf::new(),
                test_command: None,
                sessions: Mutex::new(BTreeMap::new()),
                create_lock: AsyncMutex::new(()),
                capacity: Arc::new(Semaphore::new(1)),
            }),
        });
        let limits = Limits::default();
        for (tag, expected) in [("ssh", 22), ("telnet", 23), ("netconf", 830), ("snmp", 161)] {
            assert_eq!(
                NativeTransport::new(Arc::clone(&loaded), tag.to_owned(), limits).default_port(),
                expected
            );
        }
    }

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

    const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

    #[tokio::test]
    async fn calls_with_same_session_reuse_the_same_worker() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("adapter.py");
        std::fs::write(
            &executable,
            "import json,struct,sys,os\ni=sys.stdin.buffer;o=sys.stdout.buffer\nwhile True:\n h=i.read(4)\n if not h: break\n n=struct.unpack('>I',h)[0]; i.read(n); b=json.dumps({'version':1,'output':{'raw':str(os.getpid())}}).encode(); o.write(struct.pack('>I',len(b))+b); o.flush()\n",
        )
        .unwrap();
        let native = Arc::new(Native {
            executable: executable.clone(),
            test_command: Some((PYTHON.to_owned(), vec!["-u".to_owned()])),
            sessions: Mutex::new(BTreeMap::new()),
            create_lock: AsyncMutex::new(()),
            capacity: Arc::new(Semaphore::new(2)),
        });
        let make_request = |session| Request {
            version: VERSION,
            session,
            tag: Cow::Borrowed("demo"),
            target: WireTarget {
                host: Cow::Borrowed("localhost"),
                port: 22,
                platform: Cow::Borrowed("generic"),
            },
            body: Cow::Borrowed("show"),
            attrs: Cow::Owned(BTreeMap::new()),
            vars: Cow::Owned(serde_json::Map::new()),
            config: Cow::Owned(BTreeMap::new()),
            db: Cow::Owned(Vec::new()),
            net: Cow::Owned(Vec::new()),
            credential: None,
        };
        let first = native.call(&make_request(42)).await.unwrap();
        let second = native.call(&make_request(42)).await.unwrap();
        let other = native.call(&make_request(43)).await.unwrap();
        let first_pid = first.output.unwrap().raw;
        let second_pid = second.output.unwrap().raw;
        let other_pid = other.output.unwrap().raw;
        assert_eq!(first_pid, second_pid);
        assert_ne!(first_pid, other_pid);
        native.close_session(42);
        native.close_session(43);
    }

    #[tokio::test]
    async fn live_sessions_are_bounded_by_worker_capacity() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("adapter.py");
        std::fs::write(
            &executable,
            "import json,struct,sys\ni=sys.stdin.buffer;o=sys.stdout.buffer\nwhile True:\n h=i.read(4)\n if not h: break\n n=struct.unpack('>I',h)[0]; i.read(n); b=b'{\"version\":1,\"output\":{\"raw\":\"ok\"}}'; o.write(struct.pack('>I',len(b))+b); o.flush()\n",
        )
        .unwrap();
        let native = Arc::new(Native {
            executable: executable.clone(),
            test_command: Some((PYTHON.to_owned(), vec!["-u".to_owned()])),
            sessions: Mutex::new(BTreeMap::new()),
            create_lock: AsyncMutex::new(()),
            capacity: Arc::new(Semaphore::new(1)),
        });
        let request = Request {
            version: VERSION,
            session: 1,
            tag: Cow::Borrowed("demo"),
            target: WireTarget {
                host: Cow::Borrowed("localhost"),
                port: 22,
                platform: Cow::Borrowed("generic"),
            },
            body: Cow::Borrowed("show"),
            attrs: Cow::Owned(BTreeMap::new()),
            vars: Cow::Owned(serde_json::Map::new()),
            config: Cow::Owned(BTreeMap::new()),
            db: Cow::Owned(Vec::new()),
            net: Cow::Owned(Vec::new()),
            credential: None,
        };
        native.call(&request).await.unwrap();
        let other = Request {
            session: 2,
            ..request
        };
        assert!(native.call(&other).await.is_err());
        native.close_session(1);
        assert!(native.call(&other).await.is_ok());
        native.close_session(2);
    }
}
