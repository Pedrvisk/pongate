//! Transporte SSH do pongate: CLI interativa sobre um canal com PTY.
//!
//! A conexão e a autenticação ficam com o [`russh`]; o diálogo com a CLI
//! (prompt, paginação, enable, modo de configuração e erros) fica com a
//! [`CliSession`] do `pongate-drivers`, escolhida pela plataforma do
//! equipamento.
//!
//! Atributos de bloco suportados em `<ssh>`:
//!
//! | Atributo | Efeito |
//! | --- | --- |
//! | `mode="config"` | entra no modo de configuração antes e sai no final |
//! | `timeout="30"` | tempo máximo por comando (`500ms`, `30s`, `2m`) |
//! | `expect="regex"` | também para quando a última linha casar (ex.: `\[confirm\]`) |

mod host_key;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use pongate_core::{
    BlockRequest, Credential, CredentialKind, Error, Output, Result, Secret, Target, Transport,
    Vars,
};
use pongate_drivers::{CliSession, Drivers, Mode};
use russh::client;
use russh::keys::PrivateKeyWithHashAlg;

use host_key::ClientHandler;
pub use host_key::HostKeyPolicy;

/// Configuração do transporte SSH.
#[derive(Debug, Clone)]
pub struct SshConfig {
    /// Tempo para abrir a conexão, autenticar e chegar no primeiro prompt.
    pub connect_timeout: Duration,
    /// Tempo padrão por comando (o atributo `timeout` do bloco tem
    /// prioridade).
    pub command_timeout: Duration,
    pub host_key: HostKeyPolicy,
}

impl Default for SshConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            command_timeout: Duration::from_secs(30),
            host_key: HostKeyPolicy::default(),
        }
    }
}

struct Connected {
    handle: client::Handle<ClientHandler>,
    cli: CliSession<russh::ChannelStream<client::Msg>>,
}

/// Transporte `<ssh>`.
pub struct SshTransport {
    config: SshConfig,
    drivers: Arc<Drivers>,
    session: Option<Connected>,
}

impl SshTransport {
    pub fn new(config: SshConfig, drivers: Arc<Drivers>) -> Self {
        Self {
            config,
            drivers,
            session: None,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.session.is_some()
    }

    async fn open(&self, target: &Target, credential: &Credential) -> Result<Connected> {
        let addr = format!("{}:{}", target.host, target.port);
        let driver = self.drivers.get(&target.platform).ok_or_else(|| {
            Error::Other(format!(
                "plataforma desconhecida `{}` (drivers disponíveis: {})",
                target.platform,
                self.drivers.names().collect::<Vec<_>>().join(", ")
            ))
        })?;

        let config = Arc::new(client::Config {
            inactivity_timeout: None,
            keepalive_interval: Some(Duration::from_secs(30)),
            ..Default::default()
        });
        let handler = ClientHandler::new(
            self.config.host_key.clone(),
            target.host.clone(),
            target.port,
        );
        let rejection = handler.rejection();
        let mut handle = client::connect(config, (target.host.as_str(), target.port), handler)
            .await
            .map_err(|e| {
                let reason = rejection
                    .lock()
                    .ok()
                    .and_then(|r| r.clone())
                    .unwrap_or_else(|| e.to_string());
                Error::Connect {
                    target: addr.clone(),
                    reason,
                }
            })?;

        let enable = authenticate(&mut handle, credential, &addr).await?;

        let ssh_err = |e: russh::Error| Error::Connect {
            target: addr.clone(),
            reason: e.to_string(),
        };
        let channel = handle.channel_open_session().await.map_err(ssh_err)?;
        channel
            .request_pty(false, "vt100", 511, 24, 0, 0, &[])
            .await
            .map_err(ssh_err)?;
        channel.request_shell(false).await.map_err(ssh_err)?;

        let mut cli = CliSession::new(channel.into_stream(), driver);
        cli.init(enable.as_ref(), self.config.connect_timeout)
            .await?;
        tracing::debug!(target = %addr, prompt = cli.prompt(), "sessão SSH pronta");
        Ok(Connected { handle, cli })
    }
}

/// Autentica e devolve a senha de enable, quando houver.
async fn authenticate(
    handle: &mut client::Handle<ClientHandler>,
    credential: &Credential,
    addr: &str,
) -> Result<Option<Secret>> {
    let ssh_err = |e: russh::Error| Error::Connect {
        target: addr.to_owned(),
        reason: e.to_string(),
    };
    let auth_err = || Error::Auth {
        target: addr.to_owned(),
    };

    match &credential.kind {
        CredentialKind::Password {
            username,
            password,
            enable,
        } => {
            let result = handle
                .authenticate_password(username.as_str(), password.expose())
                .await
                .map_err(ssh_err)?;
            if result.success()
                || keyboard_interactive(handle, username, password)
                    .await
                    .map_err(ssh_err)?
            {
                Ok(enable.clone())
            } else {
                Err(auth_err())
            }
        }
        CredentialKind::Key {
            username,
            private_key,
            passphrase,
        } => {
            let key = russh::keys::decode_secret_key(
                private_key.expose(),
                passphrase.as_ref().map(Secret::expose),
            )
            .map_err(|e| Error::Other(format!("chave privada inválida: {e}")))?;
            let hash = handle
                .best_supported_rsa_hash()
                .await
                .map_err(ssh_err)?
                .flatten();
            let result = handle
                .authenticate_publickey(
                    username.as_str(),
                    PrivateKeyWithHashAlg::new(Arc::new(key), hash),
                )
                .await
                .map_err(ssh_err)?;
            if result.success() {
                Ok(None)
            } else {
                Err(auth_err())
            }
        }
        CredentialKind::SnmpCommunity { .. } | CredentialKind::SnmpV3 { .. } => Err(
            Error::Unsupported("credencial SNMP não serve para SSH".to_owned()),
        ),
    }
}

/// Muitos equipamentos só aceitam a senha por `keyboard-interactive`.
/// Responde a senha para todas as perguntas, no máximo algumas rodadas.
async fn keyboard_interactive(
    handle: &mut client::Handle<ClientHandler>,
    username: &str,
    password: &Secret,
) -> std::result::Result<bool, russh::Error> {
    use client::KeyboardInteractiveAuthResponse as Reply;

    let mut reply = handle
        .authenticate_keyboard_interactive_start(username, None)
        .await?;
    for _ in 0..4 {
        match reply {
            Reply::Success => return Ok(true),
            Reply::Failure { .. } => return Ok(false),
            Reply::InfoRequest { prompts, .. } => {
                let answers = prompts
                    .iter()
                    .map(|_| password.expose().to_owned())
                    .collect();
                reply = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
    Ok(matches!(reply, Reply::Success))
}

/// Lê `500ms`, `30s`, `2m` ou só o número (segundos).
pub fn parse_duration(value: &str) -> Option<Duration> {
    let value = value.trim();
    let (number, unit) = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or((value, ""), |i| value.split_at(i));
    let number: f64 = number.parse().ok()?;
    let secs = match unit.trim() {
        "" | "s" => number,
        "ms" => number / 1000.0,
        "m" | "min" => number * 60.0,
        _ => return None,
    };
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs))
}

#[async_trait]
impl Transport for SshTransport {
    fn name(&self) -> &str {
        "ssh"
    }

    fn default_port(&self) -> u16 {
        22
    }

    async fn connect(&mut self, target: &Target, credential: &Credential) -> Result<()> {
        if self.session.is_some() {
            self.close().await?;
        }
        let timeout = self.config.connect_timeout;
        let session = tokio::time::timeout(timeout, self.open(target, credential))
            .await
            .map_err(|_| Error::Timeout(timeout))??;
        self.session = Some(session);
        Ok(())
    }

    async fn execute(&mut self, request: &BlockRequest, _vars: &Vars) -> Result<Output> {
        let mode = match request.attrs.get("mode").map(String::as_str) {
            None | Some("exec") => Mode::Exec,
            Some("config") => Mode::Config,
            Some(other) => {
                return Err(Error::Other(format!(
                    "mode=\"{other}\" inválido (use exec ou config)"
                )));
            }
        };
        let timeout = match request.attrs.get("timeout") {
            Some(v) => parse_duration(v)
                .ok_or_else(|| Error::Other(format!("timeout=\"{v}\" inválido")))?,
            None => self.config.command_timeout,
        };
        let expect = request
            .attrs
            .get("expect")
            .map(|p| regex::Regex::new(p))
            .transpose()
            .map_err(|e| Error::Other(format!("expect inválido: {e}")))?;

        let session = self
            .session
            .as_mut()
            .ok_or_else(|| Error::Other("sessão SSH não conectada".to_owned()))?;

        let started = Instant::now();
        let result = session
            .cli
            .run_block(&request.body, mode, timeout, expect.as_ref())
            .await;
        match result {
            Ok(raw) => Ok(Output::ok(raw, started.elapsed())),
            Err(err) => {
                // Depois de um timeout ou queda não dá para saber em que
                // estado a CLI ficou: descarta a sessão.
                if !matches!(err, Error::Device(_))
                    && let Some(s) = self.session.take()
                {
                    let _ = s
                        .handle
                        .disconnect(russh::Disconnect::ByApplication, "", "pt-BR")
                        .await;
                }
                Err(err)
            }
        }
    }

    async fn close(&mut self) -> Result<()> {
        if let Some(mut session) = self.session.take() {
            let _ = session.cli.write_line("exit").await;
            let _ = session
                .handle
                .disconnect(russh::Disconnect::ByApplication, "", "pt-BR")
                .await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30"), Some(Duration::from_secs(30)));
        assert_eq!(parse_duration("30s"), Some(Duration::from_secs(30)));
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("2m"), Some(Duration::from_secs(120)));
        assert_eq!(parse_duration("1.5"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_duration("abc"), None);
        assert_eq!(parse_duration("5h"), None);
    }
}
