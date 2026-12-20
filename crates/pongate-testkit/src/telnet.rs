use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::{CiscoOptions, FakeCisco};

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const OPT_ECHO: u8 = 1;
const OPT_SGA: u8 = 3;
const OPT_TTYPE: u8 = 24;
const OPT_NAWS: u8 = 31;

/// Opções do servidor Telnet falso.
#[derive(Debug, Clone)]
pub struct TelnetServerOptions {
    /// `None` pula a pergunta do usuário (login só com senha).
    pub username: Option<String>,
    /// `None` desliga o login: a sessão já abre no prompt.
    pub password: Option<String>,
    /// Banner antes do login.
    pub banner: String,
    pub cisco: CiscoOptions,
}

impl Default for TelnetServerOptions {
    fn default() -> Self {
        Self {
            username: Some("admin".to_owned()),
            password: Some("cisco".to_owned()),
            banner: "\r\n####################\r\n# Acesso restrito #\r\n####################\r\n"
                .to_owned(),
            cisco: CiscoOptions::default(),
        }
    }
}

/// O que o cliente negociou, para os testes conferirem.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Negotiated {
    pub terminal_type: Option<String>,
    pub window: Option<(u16, u16)>,
}

/// Servidor Telnet em `127.0.0.1` numa porta livre: negocia opções, pede
/// usuário e senha e depois atende como um Cisco IOS ([`FakeCisco`]). Para
/// quando é descartado.
pub struct FakeTelnetServer {
    pub port: u16,
    commands: Arc<Mutex<Vec<String>>>,
    negotiated: Arc<Mutex<Negotiated>>,
    task: JoinHandle<()>,
}

impl FakeTelnetServer {
    pub async fn start(opts: TelnetServerOptions) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let commands: Arc<Mutex<Vec<String>>> = Arc::default();
        let negotiated: Arc<Mutex<Negotiated>> = Arc::default();
        let (cmds, neg) = (Arc::clone(&commands), Arc::clone(&negotiated));
        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (opts, cmds, neg) = (opts.clone(), Arc::clone(&cmds), Arc::clone(&neg));
                tokio::spawn(async move {
                    let _ = serve(socket, opts, cmds, neg).await;
                });
            }
        });
        Ok(Self {
            port,
            commands,
            negotiated,
            task,
        })
    }

    /// Comandos de CLI recebidos (sem login nem senhas), de todas as sessões.
    pub fn commands(&self) -> Vec<String> {
        self.commands.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn negotiated(&self) -> Negotiated {
        self.negotiated
            .lock()
            .map(|n| n.clone())
            .unwrap_or_default()
    }
}

impl Drop for FakeTelnetServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Data,
    Iac,
    Command(u8),
    SubOption,
    Sub,
    SubIac,
}

/// Lado servidor do protocolo: separa dados e negociação.
#[derive(Default)]
struct Decoder {
    state: Option<State>,
    sub_option: u8,
    sub: Vec<u8>,
    last_cr: bool,
}

impl Decoder {
    fn input(&mut self, bytes: &[u8], neg: &Mutex<Negotiated>, reply: &mut Vec<u8>) -> Vec<u8> {
        let mut data = Vec::new();
        for &byte in bytes {
            let state = self.state.unwrap_or(State::Data);
            self.state = Some(match state {
                State::Data => {
                    if byte == IAC {
                        State::Iac
                    } else {
                        // `\r\0` e `\r\n` viram um `\r` só.
                        if !(self.last_cr && (byte == 0 || byte == b'\n')) {
                            data.push(byte);
                        }
                        self.last_cr = byte == b'\r';
                        State::Data
                    }
                }
                State::Iac => match byte {
                    IAC => {
                        data.push(IAC);
                        State::Data
                    }
                    WILL | 252 | DO | DONT => State::Command(byte),
                    SB => State::SubOption,
                    _ => State::Data,
                },
                State::Command(command) => {
                    if command == WILL && byte == OPT_TTYPE {
                        // Pede o tipo de terminal.
                        reply.extend_from_slice(&[IAC, SB, OPT_TTYPE, 1, IAC, SE]);
                    }
                    State::Data
                }
                State::SubOption => {
                    self.sub_option = byte;
                    self.sub.clear();
                    State::Sub
                }
                State::Sub => {
                    if byte == IAC {
                        State::SubIac
                    } else {
                        self.sub.push(byte);
                        State::Sub
                    }
                }
                State::SubIac => match byte {
                    SE => {
                        if let Ok(mut n) = neg.lock() {
                            match self.sub_option {
                                OPT_TTYPE if self.sub.first() == Some(&0) => {
                                    n.terminal_type =
                                        Some(String::from_utf8_lossy(&self.sub[1..]).into_owned());
                                }
                                OPT_NAWS if self.sub.len() == 4 => {
                                    n.window = Some((
                                        u16::from_be_bytes([self.sub[0], self.sub[1]]),
                                        u16::from_be_bytes([self.sub[2], self.sub[3]]),
                                    ));
                                }
                                _ => {}
                            }
                        }
                        State::Data
                    }
                    IAC => {
                        self.sub.push(IAC);
                        State::Sub
                    }
                    _ => State::Sub,
                },
            });
        }
        data
    }
}

/// Lê uma linha do cliente (até `\r`), ecoando ou não.
async fn read_line(
    socket: &mut TcpStream,
    decoder: &mut Decoder,
    neg: &Mutex<Negotiated>,
    echo: bool,
    leftover: &mut Vec<u8>,
) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        if let Some(pos) = leftover.iter().position(|&b| b == b'\r' || b == b'\n') {
            line.extend(leftover.drain(..pos));
            leftover.remove(0);
            if echo {
                socket.write_all(b"\r\n").await?;
            }
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
        if echo && !leftover.is_empty() {
            socket.write_all(leftover).await?;
        }
        line.append(leftover);
        let n = socket.read(&mut buf).await?;
        if n == 0 {
            return Ok(None);
        }
        let mut reply = Vec::new();
        let data = decoder.input(&buf[..n], neg, &mut reply);
        if !reply.is_empty() {
            socket.write_all(&reply).await?;
        }
        leftover.extend(data);
    }
}

async fn serve(
    mut socket: TcpStream,
    opts: TelnetServerOptions,
    commands: Arc<Mutex<Vec<String>>>,
    neg: Arc<Mutex<Negotiated>>,
) -> std::io::Result<()> {
    let mut decoder = Decoder::default();
    let mut leftover = Vec::new();
    socket
        .write_all(&[
            IAC, WILL, OPT_ECHO, IAC, WILL, OPT_SGA, IAC, DO, OPT_TTYPE, IAC, DO, OPT_NAWS,
        ])
        .await?;
    socket.write_all(opts.banner.as_bytes()).await?;

    if let Some(password) = &opts.password {
        socket
            .write_all(b"\r\nUser Access Verification\r\n\r\n")
            .await?;
        let mut ok = false;
        for _ in 0..3 {
            let user_ok = match &opts.username {
                Some(expected) => {
                    socket.write_all(b"Username: ").await?;
                    let Some(user) =
                        read_line(&mut socket, &mut decoder, &neg, true, &mut leftover).await?
                    else {
                        return Ok(());
                    };
                    user.trim() == expected
                }
                None => true,
            };
            socket.write_all(b"Password: ").await?;
            let Some(pass) =
                read_line(&mut socket, &mut decoder, &neg, false, &mut leftover).await?
            else {
                return Ok(());
            };
            socket.write_all(b"\r\n").await?;
            if user_ok && pass == *password {
                ok = true;
                break;
            }
            socket.write_all(b"% Login invalid\r\n\r\n").await?;
        }
        if !ok {
            socket.write_all(b"% Bad passwords\r\n").await?;
            return Ok(());
        }
    }

    let mut device = FakeCisco::new(opts.cisco.clone());
    let log = device.log();
    let prompt = device.feed(b"\r");
    socket.write_all(&prompt).await?;
    if !leftover.is_empty() {
        let out = device.feed(&std::mem::take(&mut leftover));
        socket.write_all(&out).await?;
    }
    sync_log(&log, &commands);
    let mut buf = [0u8; 1024];
    loop {
        let n = socket.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let mut reply = Vec::new();
        let data = decoder.input(&buf[..n], &neg, &mut reply);
        if !reply.is_empty() {
            socket.write_all(&reply).await?;
        }
        let out = device.feed(&data);
        if !out.is_empty() {
            socket.write_all(&out).await?;
        }
        sync_log(&log, &commands);
    }
    Ok(())
}

/// Passa os comandos do emulador para o log do servidor (sem linhas vazias).
fn sync_log(log: &Mutex<Vec<String>>, commands: &Mutex<Vec<String>>) {
    let (Ok(mut log), Ok(mut all)) = (log.lock(), commands.lock()) else {
        return;
    };
    all.extend(log.drain(..).filter(|c| !c.is_empty()));
}
