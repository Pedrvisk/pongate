use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use russh::client;
use russh::keys::{HashAlg, PublicKey, PublicKeyOrCertificate};

/// O que fazer com a chave pública que o equipamento apresenta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyPolicy {
    /// Aceita chaves novas e grava no `known_hosts`; recusa se a chave
    /// mudou. Igual ao `StrictHostKeyChecking=accept-new` do OpenSSH.
    AcceptNew { known_hosts: Option<PathBuf> },
    /// Só aceita chaves que já estão no `known_hosts`.
    Strict { known_hosts: Option<PathBuf> },
    /// Só aceita a chave com este fingerprint (`SHA256:...`).
    Fingerprint(String),
    /// Aceita qualquer chave. Só para laboratório.
    AcceptAny,
}

impl Default for HostKeyPolicy {
    /// `AcceptNew` com o `~/.ssh/known_hosts` do usuário.
    fn default() -> Self {
        Self::AcceptNew { known_hosts: None }
    }
}

/// Gravações no known_hosts uma de cada vez: várias conexões em paralelo
/// (rodadas com muitos equipamentos) não intercalam linhas no arquivo.
static KNOWN_HOSTS_WRITE: Mutex<()> = Mutex::new(());

/// Handler do russh que aplica a [`HostKeyPolicy`] e guarda o motivo de
/// uma recusa para a mensagem de erro.
#[derive(Clone)]
pub(crate) struct ClientHandler {
    policy: HostKeyPolicy,
    host: String,
    port: u16,
    rejection: Arc<Mutex<Option<String>>>,
}

impl ClientHandler {
    pub(crate) fn new(policy: HostKeyPolicy, host: String, port: u16) -> Self {
        Self {
            policy,
            host,
            port,
            rejection: Arc::default(),
        }
    }

    pub(crate) fn rejection(&self) -> Arc<Mutex<Option<String>>> {
        Arc::clone(&self.rejection)
    }

    fn reject(&self, reason: String) -> bool {
        tracing::warn!(host = %self.host, %reason, "host key rejected");
        if let Ok(mut slot) = self.rejection.lock() {
            *slot = Some(reason);
        }
        false
    }

    fn check(&self, key: &PublicKey) -> bool {
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let known = |path: &Option<PathBuf>| match path {
            Some(p) => russh::keys::check_known_hosts_path(&self.host, self.port, key, p),
            None => russh::keys::check_known_hosts(&self.host, self.port, key),
        };
        match &self.policy {
            HostKeyPolicy::AcceptAny => true,
            HostKeyPolicy::Fingerprint(expected) => {
                expected.trim() == fingerprint
                    || self.reject(format!(
                        "host key fingerprint is {fingerprint}, expected {expected}"
                    ))
            }
            HostKeyPolicy::Strict { known_hosts } => match known(known_hosts) {
                Ok(true) => true,
                Ok(false) => self.reject(format!(
                    "unknown host ({fingerprint}); add it to known_hosts or use accept-new"
                )),
                Err(err) => self.reject(changed_reason(err)),
            },
            HostKeyPolicy::AcceptNew { known_hosts } => match known(known_hosts) {
                Ok(true) => true,
                Ok(false) => {
                    let _write = KNOWN_HOSTS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
                    // Outra conexão pode ter gravado enquanto esta esperava.
                    if let Ok(true) = known(known_hosts) {
                        return true;
                    }
                    let learned = match known_hosts {
                        Some(p) => russh::keys::known_hosts::learn_known_hosts_path(
                            &self.host, self.port, key, p,
                        ),
                        None => {
                            russh::keys::known_hosts::learn_known_hosts(&self.host, self.port, key)
                        }
                    };
                    match learned {
                        Ok(()) => {
                            tracing::info!(host = %self.host, %fingerprint, "host key saved to known_hosts");
                            true
                        }
                        Err(err) => self.reject(format!("failed to write known_hosts: {err}")),
                    }
                }
                Err(err) => self.reject(changed_reason(err)),
            },
        }
    }
}

fn changed_reason(err: russh::keys::Error) -> String {
    match err {
        russh::keys::Error::KeyChanged { line } => format!(
            "host key CHANGED (known_hosts, line {line}); this could indicate a man-in-the-middle attack"
        ),
        other => format!("failed to read known_hosts: {other}"),
    }
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(match server_public_key {
            // known_hosts é leitura e gravação de arquivo: fora das threads
            // do runtime, para não segurar as outras conexões.
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                let handler = self.clone();
                let key = key.clone();
                tokio::task::spawn_blocking(move || handler.check(&key))
                    .await
                    .unwrap_or(false)
            }
            PublicKeyOrCertificate::Certificate(_) => {
                self.policy == HostKeyPolicy::AcceptAny
                    || self.reject("host certificates are not yet supported".to_owned())
            }
        })
    }
}
