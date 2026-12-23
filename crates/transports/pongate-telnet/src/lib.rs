//! Transporte Telnet do pongate: CLI interativa sobre TCP.
//!
//! Uma tarefa em segundo plano fala o protocolo Telnet com o equipamento
//! (negociação de opções, escape do byte 255, fim de linha `\r\n`) e entrega
//! só o texto do terminal para o resto do código. O login (`Username:` /
//! `Password:`) é feito aqui; depois disso o diálogo com a CLI (prompt,
//! paginação, enable, modo de configuração e erros) fica com a mesma
//! [`CliSession`] do SSH, escolhida pela plataforma do equipamento.
//!
//! Atributos de bloco suportados em `<telnet>` (os mesmos do `<ssh>`):
//!
//! | Atributo | Efeito |
//! | --- | --- |
//! | `mode="config"` | entra no modo de configuração antes e sai no final |
//! | `timeout="30"` | tempo máximo por comando (`500ms`, `30s`, `2m`) |
//! | `expect="regex"` | também para quando a última linha casar (ex.: `\[confirm\]`) |

mod login;
mod protocol;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use pongate_core::{
    BlockRequest, Credential, CredentialKind, Error, Output, Result, Target, Transport, Vars,
};
use pongate_drivers::{BlockOptions, CliSession, Drivers};
use regex::Regex;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use protocol::{Encoder, Negotiator};

/// Configuração do transporte Telnet.
#[derive(Debug, Clone)]
pub struct TelnetConfig {
    /// Tempo para abrir a conexão, fazer login e chegar no primeiro prompt.
    pub connect_timeout: Duration,
    /// Tempo padrão por comando (o atributo `timeout` do bloco tem
    /// prioridade).
    pub command_timeout: Duration,
    /// Pergunta do usuário no login.
    pub username_prompt: Regex,
    /// Pergunta da senha no login.
    pub password_prompt: Regex,
    /// Mensagens que indicam login recusado.
    pub login_failed: Regex,
}

impl Default for TelnetConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            command_timeout: Duration::from_secs(30),
            username_prompt: login::default_username_prompt(),
            password_prompt: login::default_password_prompt(),
            login_failed: login::default_login_failed(),
        }
    }
}

struct Connected {
    cli: CliSession<DuplexStream>,
    pump: JoinHandle<()>,
}

impl Connected {
    async fn shutdown(self, say_goodbye: bool) {
        let Connected { mut cli, pump } = self;
        if say_goodbye {
            let _ = cli.write_line("exit").await;
        }
        // Fechar a ponta local faz a tarefa encerrar o socket.
        drop(cli);
        if tokio::time::timeout(Duration::from_secs(2), pump)
            .await
            .is_err()
        {
            tracing::debug!("Telnet task did not finish in time");
        }
    }
}

/// Transporte `<telnet>`.
pub struct TelnetTransport {
    config: TelnetConfig,
    drivers: Arc<Drivers>,
    session: Option<Connected>,
}

impl TelnetTransport {
    pub fn new(config: TelnetConfig, drivers: Arc<Drivers>) -> Self {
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
                "unknown platform `{}` (available drivers: {})",
                target.platform,
                self.drivers.names().collect::<Vec<_>>().join(", ")
            ))
        })?;
        let (username, password, enable) = match &credential.kind {
            CredentialKind::Password {
                username,
                password,
                enable,
            } => (username, password, enable),
            CredentialKind::Key { .. } => {
                return Err(Error::Unsupported(
                    "private keys cannot be used for Telnet (use a username and password)"
                        .to_owned(),
                ));
            }
            CredentialKind::SnmpCommunity { .. } | CredentialKind::SnmpV3 { .. } => {
                return Err(Error::Unsupported(
                    "SNMP credentials cannot be used for Telnet".to_owned(),
                ));
            }
        };

        let socket = TcpStream::connect((target.host.as_str(), target.port))
            .await
            .map_err(|e| Error::Connect {
                target: addr.clone(),
                reason: e.to_string(),
            })?;
        let _ = socket.set_nodelay(true);
        let (mut local, remote) = tokio::io::duplex(64 * 1024);
        let pump = tokio::spawn(pump(socket, remote));

        let logged_in =
            login::login(&mut local, &self.config, &driver, username, password, &addr).await;
        if let Err(err) = logged_in {
            pump.abort();
            return Err(err);
        }

        let mut cli = CliSession::new(local, driver);
        if let Err(err) = cli.init(enable.as_ref(), self.config.connect_timeout).await {
            Connected { cli, pump }.shutdown(false).await;
            return Err(err);
        }
        tracing::debug!(target = %addr, prompt = cli.prompt(), "Telnet session ready");
        Ok(Connected { cli, pump })
    }
}

/// Liga o socket à ponta `local` do duplex: do equipamento para cá tira a
/// negociação Telnet, daqui para o equipamento codifica no formato NVT.
async fn pump(mut socket: TcpStream, mut local: DuplexStream) {
    let mut negotiator = Negotiator::default();
    let mut encoder = Encoder::default();
    let mut from_socket = [0u8; 4096];
    let mut from_local = [0u8; 4096];
    let (mut data, mut reply) = (Vec::new(), Vec::new());
    loop {
        tokio::select! {
            read = socket.read(&mut from_socket) => {
                let n = match read {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                data.clear();
                reply.clear();
                negotiator.input(&from_socket[..n], &mut data, &mut reply);
                if !reply.is_empty() && socket.write_all(&reply).await.is_err() {
                    break;
                }
                if !data.is_empty() && local.write_all(&data).await.is_err() {
                    break;
                }
            }
            read = local.read(&mut from_local) => {
                let n = match read {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let encoded = encoder.encode(&from_local[..n]);
                if socket.write_all(&encoded).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = socket.shutdown().await;
}

#[async_trait]
impl Transport for TelnetTransport {
    fn name(&self) -> &str {
        "telnet"
    }

    fn default_port(&self) -> u16 {
        23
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
            .ok_or_else(|| Error::Other("Telnet session is not connected".to_owned()))?;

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
                    && let Some(session) = self.session.take()
                {
                    session.shutdown(false).await;
                }
                Err(err)
            }
        }
    }

    async fn close(&mut self) -> Result<()> {
        if let Some(session) = self.session.take() {
            session.shutdown(true).await;
        }
        Ok(())
    }
}
