use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{Auth, Msg, Response, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::{CiscoOptions, FakeCisco};

/// Opções do servidor SSH falso.
#[derive(Debug, Clone)]
pub struct SshServerOptions {
    pub username: String,
    pub password: String,
    /// Só aceita `keyboard-interactive` (como muitos equipamentos Cisco).
    pub keyboard_interactive_only: bool,
    /// Chave pública aceita para login por chave.
    pub authorized_key: Option<PublicKey>,
    pub cisco: CiscoOptions,
}

impl Default for SshServerOptions {
    fn default() -> Self {
        Self {
            username: "admin".to_owned(),
            password: "cisco".to_owned(),
            keyboard_interactive_only: false,
            authorized_key: None,
            cisco: CiscoOptions::default(),
        }
    }
}

/// Servidor SSH em `127.0.0.1` numa porta livre que atende como um Cisco
/// IOS ([`FakeCisco`]). Para quando é descartado.
pub struct FakeSshServer {
    pub port: u16,
    pub host_key: PublicKey,
    commands: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl FakeSshServer {
    pub async fn start(opts: SshServerOptions) -> std::io::Result<Self> {
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
            .map_err(std::io::Error::other)?;
        let host_key = key.public_key().clone();
        let config = Arc::new(russh::server::Config {
            keys: vec![key],
            auth_rejection_time: Duration::from_millis(10),
            auth_rejection_time_initial: Some(Duration::ZERO),
            inactivity_timeout: Some(Duration::from_secs(60)),
            ..Default::default()
        });

        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let commands: Arc<Mutex<Vec<String>>> = Arc::default();
        let shared = Arc::clone(&commands);
        let opts = Arc::new(opts);

        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let handler = Handler {
                    opts: Arc::clone(&opts),
                    device: None,
                    commands: Arc::clone(&shared),
                };
                let config = Arc::clone(&config);
                tokio::spawn(async move {
                    if let Ok(session) = russh::server::run_stream(config, socket, handler).await {
                        let _ = session.await;
                    }
                });
            }
        });

        Ok(Self {
            port,
            host_key,
            commands,
            task,
        })
    }

    /// Todos os comandos que o equipamento recebeu, em todas as sessões.
    pub fn commands(&self) -> Vec<String> {
        self.commands.lock().map(|c| c.clone()).unwrap_or_default()
    }
}

impl Drop for FakeSshServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Handler {
    opts: Arc<SshServerOptions>,
    device: Option<FakeCisco>,
    commands: Arc<Mutex<Vec<String>>>,
}

impl Handler {
    fn sync_log(&self) {
        let Some(device) = &self.device else { return };
        let log = device.log();
        let Ok(mut log) = log.lock() else { return };
        if let Ok(mut all) = self.commands.lock() {
            all.append(&mut log);
        }
    }
}

impl russh::server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if self.opts.keyboard_interactive_only {
            return Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                partial_success: false,
            });
        }
        if user == self.opts.username && password == self.opts.password {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        match response {
            None => Ok(Auth::Partial {
                name: Cow::Borrowed(""),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(vec![(Cow::Borrowed("Password: "), false)]),
            }),
            Some(mut answers) => {
                let ok = user == self.opts.username
                    && answers.next().as_deref() == Some(self.opts.password.as_bytes());
                Ok(if ok { Auth::Accept } else { Auth::reject() })
            }
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let accepted = self.opts.authorized_key.as_ref().is_some_and(|k| {
            user == self.opts.username && k.key_data() == key.public_key.key_data()
        });
        Ok(if accepted {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        key: russh::server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        let accepted = self.opts.authorized_key.as_ref().is_some_and(|k| {
            user == self.opts.username && k.key_data() == key.public_key.key_data()
        });
        Ok(if accepted {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: russh::server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let device = FakeCisco::new(self.opts.cisco.clone());
        session.data(channel, device.greeting())?;
        self.device = Some(device);
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(device) = self.device.as_mut() {
            let out = device.feed(data);
            if !out.is_empty() {
                session.data(channel, out)?;
            }
        }
        self.sync_log();
        Ok(())
    }
}
