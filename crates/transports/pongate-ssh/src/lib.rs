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
use pongate_drivers::{BlockOptions, CliSession, Drivers};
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

impl SshConfig {
    /// Build a worker configuration, rejecting unknown host key policies.
    pub fn from_policy(connect_timeout: Duration, policy: &str) -> Option<Self> {
        let host_key = match policy {
            "accept-new" => HostKeyPolicy::default(),
            "strict" => HostKeyPolicy::Strict { known_hosts: None },
            "accept-any" => HostKeyPolicy::AcceptAny,
            _ => return None,
        };
        Some(Self {
            connect_timeout,
            host_key,
            ..Self::default()
        })
    }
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
        let driver = self.drivers.get(&target.platform).ok_or_else(|| {
            Error::Other(format!(
                "unknown platform `{}` (available drivers: {})",
                target.platform,
                self.drivers.names().collect::<Vec<_>>().join(", ")
            ))
        })?;
        let (client, enable) = SshClient::connect(&self.config, target, credential).await?;
        let addr = client.addr.clone();
        let ssh_err = |e: russh::Error| Error::Connect {
            target: addr.clone(),
            reason: e.to_string(),
        };
        let channel = client
            .handle
            .channel_open_session()
            .await
            .map_err(ssh_err)?;
        channel
            .request_pty(false, "vt100", 511, 24, 0, 0, &[])
            .await
            .map_err(ssh_err)?;
        channel.request_shell(false).await.map_err(ssh_err)?;

        let mut cli = CliSession::new(channel.into_stream(), driver);
        cli.init(enable.as_ref(), self.config.connect_timeout)
            .await?;
        tracing::debug!(target = %addr, prompt = cli.prompt(), "SSH session ready");
        Ok(Connected {
            handle: client.handle,
            cli,
        })
    }
}

/// Fluxo de bytes de um canal SSH (ex.: o subsistema `netconf`).
pub type ChannelStream = russh::ChannelStream<client::Msg>;

/// Conexão SSH já autenticada, sem canal aberto. Serve para outros
/// transportes que rodam sobre SSH, como o NETCONF (subsistema `netconf`).
pub struct SshClient {
    handle: client::Handle<ClientHandler>,
    addr: String,
}

impl SshClient {
    /// Conecta, verifica a chave do host pela política da configuração e
    /// autentica. Devolve também a senha de enable da credencial, se houver.
    pub async fn connect(
        config: &SshConfig,
        target: &Target,
        credential: &Credential,
    ) -> Result<(Self, Option<Secret>)> {
        let addr = target_address(target);
        let russh_config = Arc::new(client::Config {
            inactivity_timeout: None,
            keepalive_interval: Some(Duration::from_secs(30)),
            ..Default::default()
        });
        let handler = ClientHandler::new(config.host_key.clone(), target.host.clone(), target.port);
        let rejection = handler.rejection();
        let mut handle =
            client::connect(russh_config, (target.host.as_str(), target.port), handler)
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
        Ok((Self { handle, addr }, enable))
    }

    /// `host:porta` da conexão.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Abre um canal com o subsistema pedido (ex.: `netconf`) e devolve o
    /// fluxo de bytes dele.
    pub async fn open_subsystem(&self, name: &str) -> Result<ChannelStream> {
        let ssh_err = |e: russh::Error| Error::Connect {
            target: self.addr.clone(),
            reason: e.to_string(),
        };
        let mut channel = self.handle.channel_open_session().await.map_err(ssh_err)?;
        channel
            .request_subsystem(true, name)
            .await
            .map_err(ssh_err)?;
        // Espera o equipamento aceitar ou recusar antes de usar o canal.
        loop {
            match channel.wait().await {
                Some(russh::ChannelMsg::Success) => break,
                Some(russh::ChannelMsg::Failure) => {
                    return Err(Error::Unsupported(format!(
                        "device rejected SSH subsystem `{name}`"
                    )));
                }
                Some(
                    russh::ChannelMsg::Eof
                    | russh::ChannelMsg::Close
                    | russh::ChannelMsg::ExitStatus { .. },
                )
                | None => {
                    return Err(Error::Connect {
                        target: self.addr.clone(),
                        reason: format!("channel closed while requesting subsystem `{name}`"),
                    });
                }
                Some(_) => {}
            }
        }
        Ok(channel.into_stream())
    }

    /// Encerra a conexão.
    pub async fn disconnect(&self) {
        let _ = self
            .handle
            .disconnect(russh::Disconnect::ByApplication, "", "pt-BR")
            .await;
    }
}

fn target_address(target: &Target) -> String {
    if target.host.contains(':') && !target.host.starts_with('[') {
        format!("[{}]:{}", target.host, target.port)
    } else {
        format!("{}:{}", target.host, target.port)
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
            .map_err(|e| Error::Other(format!("invalid private key: {e}")))?;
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
            Error::Unsupported("SNMP credentials cannot be used for SSH".to_owned()),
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

    async fn backup(&mut self) -> Result<Option<String>> {
        let Some(command) = self
            .session
            .as_ref()
            .and_then(|s| s.cli.driver().backup_command.clone())
        else {
            return Ok(None);
        };
        let request = BlockRequest {
            body: command,
            attrs: Default::default(),
        };
        let output = self.execute(&request, &Vars::new()).await?;
        Ok(Some(output.raw))
    }

    async fn execute(&mut self, request: &BlockRequest, _vars: &Vars) -> Result<Output> {
        let options = BlockOptions::from_request(request, self.config.command_timeout)?;

        let session = self
            .session
            .as_mut()
            .ok_or_else(|| Error::Other("SSH session is not connected".to_owned()))?;

        let started = Instant::now();
        let result = session
            .cli
            .run_block(
                &request.body,
                options.mode,
                options.timeout,
                options.expect.as_ref(),
            )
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
mod address_tests {
    use super::*;

    #[test]
    fn ipv6_target_address_is_bracketed() {
        let target = Target {
            host: "2001:db8::10".to_owned(),
            port: 2222,
            platform: "generic".to_owned(),
        };

        assert_eq!(target_address(&target), "[2001:db8::10]:2222");
    }

    #[test]
    fn hostname_target_address_is_unchanged() {
        let target = Target {
            host: "router.example.test".to_owned(),
            port: 22,
            platform: "generic".to_owned(),
        };

        assert_eq!(target_address(&target), "router.example.test:22");
    }
}
