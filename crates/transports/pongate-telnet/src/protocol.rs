//! Protocolo Telnet (RFC 854/855): separa os dados das negociações e
//! responde às opções que o servidor propõe.
//!
//! Aceitamos do servidor `ECHO` e `SUPPRESS-GO-AHEAD`, e do nosso lado
//! oferecemos `TERMINAL-TYPE` (`VT100`), `NAWS` (janela 200x24) e
//! `SUPPRESS-GO-AHEAD`. Qualquer outra opção é recusada. Só respondemos
//! quando o estado de uma opção muda, o que evita laços de negociação.

pub(crate) const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;

const OPT_ECHO: u8 = 1;
const OPT_SGA: u8 = 3;
const OPT_TTYPE: u8 = 24;
const OPT_NAWS: u8 = 31;

const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;

/// Tipo de terminal informado ao servidor.
const TERMINAL: &[u8] = b"VT100";
/// Tamanho da janela informado ao servidor (colunas, linhas).
const WINDOW: (u16, u16) = (200, 24);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Data,
    Iac,
    Command(u8),
    SubOption,
    Sub,
    SubIac,
}

/// Decodificador do fluxo que vem do servidor.
#[derive(Debug)]
pub(crate) struct Negotiator {
    state: State,
    sub_option: u8,
    sub: Vec<u8>,
    /// Opções que nós ativamos (respondemos `WILL`).
    local: [bool; 256],
    /// Opções que o servidor ativou (respondemos `DO`).
    remote: [bool; 256],
}

impl Default for Negotiator {
    fn default() -> Self {
        Self {
            state: State::Data,
            sub_option: 0,
            sub: Vec::new(),
            local: [false; 256],
            remote: [false; 256],
        }
    }
}

impl Negotiator {
    /// Processa bytes do servidor. Os dados do terminal vão para `data` e as
    /// respostas de negociação, para `reply`.
    pub(crate) fn input(&mut self, bytes: &[u8], data: &mut Vec<u8>, reply: &mut Vec<u8>) {
        for &byte in bytes {
            self.state = match self.state {
                State::Data => {
                    if byte == IAC {
                        State::Iac
                    } else {
                        // NUL vem depois de `\r` sozinho no NVT; não é texto.
                        if byte != 0 {
                            data.push(byte);
                        }
                        State::Data
                    }
                }
                State::Iac => match byte {
                    IAC => {
                        data.push(IAC);
                        State::Data
                    }
                    WILL | WONT | DO | DONT => State::Command(byte),
                    SB => State::SubOption,
                    // NOP, GA, AYT ... não interessam aqui.
                    _ => State::Data,
                },
                State::Command(command) => {
                    self.negotiate(command, byte, reply);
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
                        self.push_sub(byte);
                        State::Sub
                    }
                }
                State::SubIac => match byte {
                    SE => {
                        self.subnegotiation(reply);
                        State::Data
                    }
                    IAC => {
                        self.push_sub(IAC);
                        State::Sub
                    }
                    _ => State::Sub,
                },
            };
        }
    }

    fn push_sub(&mut self, byte: u8) {
        // Subnegociação gigante só pode ser lixo; não deixa crescer.
        if self.sub.len() < 1024 {
            self.sub.push(byte);
        }
    }

    fn negotiate(&mut self, command: u8, option: u8, reply: &mut Vec<u8>) {
        let index = usize::from(option);
        match command {
            DO => {
                let supported = matches!(option, OPT_TTYPE | OPT_NAWS | OPT_SGA);
                if !supported {
                    reply.extend_from_slice(&[IAC, WONT, option]);
                } else if !self.local[index] {
                    self.local[index] = true;
                    reply.extend_from_slice(&[IAC, WILL, option]);
                    if option == OPT_NAWS {
                        window_size(reply);
                    }
                }
            }
            DONT if self.local[index] => {
                self.local[index] = false;
                reply.extend_from_slice(&[IAC, WONT, option]);
            }
            WILL => {
                let accepted = matches!(option, OPT_ECHO | OPT_SGA);
                if !accepted {
                    reply.extend_from_slice(&[IAC, DONT, option]);
                } else if !self.remote[index] {
                    self.remote[index] = true;
                    reply.extend_from_slice(&[IAC, DO, option]);
                }
            }
            WONT if self.remote[index] => {
                self.remote[index] = false;
                reply.extend_from_slice(&[IAC, DONT, option]);
            }
            _ => {}
        }
    }

    fn subnegotiation(&mut self, reply: &mut Vec<u8>) {
        if self.sub_option == OPT_TTYPE
            && self.sub.first() == Some(&TTYPE_SEND)
            && self.local[usize::from(OPT_TTYPE)]
        {
            reply.extend_from_slice(&[IAC, SB, OPT_TTYPE, TTYPE_IS]);
            reply.extend_from_slice(TERMINAL);
            reply.extend_from_slice(&[IAC, SE]);
        }
    }
}

fn window_size(reply: &mut Vec<u8>) {
    reply.extend_from_slice(&[IAC, SB, OPT_NAWS]);
    for value in [WINDOW.0, WINDOW.1] {
        for byte in value.to_be_bytes() {
            reply.push(byte);
            if byte == IAC {
                reply.push(IAC);
            }
        }
    }
    reply.extend_from_slice(&[IAC, SE]);
}

/// Codificador do que vai para o servidor: dobra o byte 255 e troca `\n`
/// sozinho por `\r\n`, como o NVT pede.
#[derive(Debug, Default)]
pub(crate) struct Encoder {
    last_cr: bool,
}

impl Encoder {
    pub(crate) fn encode(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() + 8);
        for &byte in bytes {
            match byte {
                IAC => out.extend_from_slice(&[IAC, IAC]),
                b'\n' if !self.last_cr => out.extend_from_slice(b"\r\n"),
                other => out.push(other),
            }
            self.last_cr = byte == b'\r';
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(neg: &mut Negotiator, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut data, mut reply) = (Vec::new(), Vec::new());
        neg.input(bytes, &mut data, &mut reply);
        (data, reply)
    }

    #[test]
    fn separates_data_from_commands() {
        let mut neg = Negotiator::default();
        let (data, reply) = run(&mut neg, &[b'a', IAC, WILL, OPT_ECHO, b'b', IAC, IAC, 0]);
        assert_eq!(data, vec![b'a', b'b', IAC]);
        assert_eq!(reply, vec![IAC, DO, OPT_ECHO]);
        // Repetir a mesma proposta não gera resposta nova.
        let (_, reply) = run(&mut neg, &[IAC, WILL, OPT_ECHO]);
        assert!(reply.is_empty());
    }

    #[test]
    fn refuses_unknown_options() {
        let mut neg = Negotiator::default();
        let (_, reply) = run(&mut neg, &[IAC, DO, 39, IAC, WILL, 34]);
        assert_eq!(reply, vec![IAC, WONT, 39, IAC, DONT, 34]);
    }

    #[test]
    fn answers_terminal_type_and_window() {
        let mut neg = Negotiator::default();
        let (_, reply) = run(&mut neg, &[IAC, DO, OPT_TTYPE]);
        assert_eq!(reply, vec![IAC, WILL, OPT_TTYPE]);
        // Comando cortado entre dois pacotes.
        let (_, first) = run(&mut neg, &[IAC, SB, OPT_TTYPE]);
        let (_, reply) = run(&mut neg, &[TTYPE_SEND, IAC, SE]);
        assert!(first.is_empty());
        let mut expected = vec![IAC, SB, OPT_TTYPE, TTYPE_IS];
        expected.extend_from_slice(b"VT100");
        expected.extend_from_slice(&[IAC, SE]);
        assert_eq!(reply, expected);

        let (_, reply) = run(&mut neg, &[IAC, DO, OPT_NAWS]);
        assert_eq!(
            reply,
            vec![
                IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS, 0, 200, 0, 24, IAC, SE
            ]
        );
    }

    #[test]
    fn encoder_escapes_iac_and_newlines() {
        let mut enc = Encoder::default();
        assert_eq!(enc.encode(b"a\nb"), b"a\r\nb".to_vec());
        assert_eq!(enc.encode(b"c\r"), b"c\r".to_vec());
        assert_eq!(enc.encode(b"\n"), b"\n".to_vec());
        assert_eq!(enc.encode(&[IAC]), vec![IAC, IAC]);
    }
}
