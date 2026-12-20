use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Linhas por página antes do `--More--` (igual ao `terminal length 24`).
const PAGE: usize = 23;
const MORE: &str = " --More-- ";
const ERASE_MORE: &str = "\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}          \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}";

/// Opções do equipamento Cisco falso.
#[derive(Debug, Clone)]
pub struct CiscoOptions {
    pub hostname: String,
    /// Senha do `enable`. `None` faz o equipamento responder
    /// `% No password set`.
    pub enable_secret: Option<String>,
    /// Já começa em `#` (privilege 15).
    pub start_privileged: bool,
    /// Quando `false`, ignora `terminal length 0` e sempre pagina.
    pub honor_terminal_length: bool,
}

impl Default for CiscoOptions {
    fn default() -> Self {
        Self {
            hostname: "R1".to_owned(),
            enable_secret: Some("enable123".to_owned()),
            start_privileged: false,
            honor_terminal_length: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    User,
    Privileged,
    Config(String),
}

/// Emulador simples de um Cisco IOS: eco, prompts, `enable`, paginação,
/// modo de configuração, VLANs e mensagens de erro.
///
/// É uma máquina de estados pura (`bytes in -> bytes out`), usada tanto
/// direto sobre um `tokio::io::duplex` quanto atrás do servidor SSH falso.
#[derive(Debug)]
pub struct FakeCisco {
    opts: CiscoOptions,
    mode: Mode,
    paging: bool,
    awaiting_password: bool,
    pages: Option<VecDeque<String>>,
    line: String,
    last_cr: bool,
    vlans: Vec<(u32, String)>,
    current_vlan: Option<u32>,
    log: Arc<Mutex<Vec<String>>>,
}

impl FakeCisco {
    pub fn new(opts: CiscoOptions) -> Self {
        Self {
            mode: if opts.start_privileged {
                Mode::Privileged
            } else {
                Mode::User
            },
            opts,
            paging: true,
            awaiting_password: false,
            pages: None,
            line: String::new(),
            last_cr: false,
            vlans: Vec::new(),
            current_vlan: None,
            log: Arc::default(),
        }
    }

    /// Comandos recebidos (sem senhas), na ordem.
    pub fn log(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.log)
    }

    /// O que o equipamento mostra logo que a sessão abre.
    pub fn greeting(&self) -> Vec<u8> {
        format!(
            "\r\n\u{1b}[0mUser Access Verification\r\n\r\nAcesso restrito.\r\n\r\n{}",
            self.prompt()
        )
        .into_bytes()
    }

    fn prompt(&self) -> String {
        let host = &self.opts.hostname;
        match &self.mode {
            Mode::User => format!("{host}>"),
            Mode::Privileged => format!("{host}#"),
            Mode::Config(sub) => format!("{host}({sub})#"),
        }
    }

    /// Processa bytes vindos do cliente e devolve a resposta.
    pub fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = String::new();
        for &byte in data {
            let ch = byte as char;
            if self.pages.is_some() {
                match ch {
                    ' ' => self.next_page(&mut out, PAGE),
                    '\r' => self.next_page(&mut out, 1),
                    'q' => {
                        self.pages = None;
                        out.push_str(ERASE_MORE);
                        out.push_str(&self.prompt());
                    }
                    _ => {}
                }
                continue;
            }
            match ch {
                '\n' if self.last_cr => {}
                '\r' | '\n' => {
                    if !self.awaiting_password {
                        out.push_str("\r\n");
                    }
                    let line = std::mem::take(&mut self.line);
                    self.handle_line(&line, &mut out);
                }
                '\u{8}' | '\u{7f}' => {
                    if self.line.pop().is_some() && !self.awaiting_password {
                        out.push_str("\u{8} \u{8}");
                    }
                }
                ch => {
                    self.line.push(ch);
                    if !self.awaiting_password {
                        out.push(ch);
                    }
                }
            }
            self.last_cr = ch == '\r';
        }
        out.into_bytes()
    }

    fn next_page(&mut self, out: &mut String, count: usize) {
        out.push_str(ERASE_MORE);
        let Some(pages) = self.pages.as_mut() else {
            return;
        };
        for _ in 0..count {
            match pages.pop_front() {
                Some(line) => {
                    out.push_str(&line);
                    out.push_str("\r\n");
                }
                None => break,
            }
        }
        if pages.is_empty() {
            self.pages = None;
            out.push_str(&self.prompt());
        } else {
            out.push_str(MORE);
        }
    }

    fn handle_line(&mut self, line: &str, out: &mut String) {
        let cmd = line.trim();

        if self.awaiting_password {
            self.awaiting_password = false;
            if self.opts.enable_secret.as_deref() == Some(cmd) {
                self.mode = Mode::Privileged;
            } else {
                out.push_str("\r\n% Access denied\r\n\r\n");
            }
            out.push_str(&self.prompt());
            return;
        }

        if let Ok(mut log) = self.log.lock() {
            log.push(cmd.to_owned());
        }

        if cmd.is_empty() {
            out.push_str(&self.prompt());
            return;
        }

        let reply = match self.mode.clone() {
            Mode::User | Mode::Privileged => self.exec(cmd),
            Mode::Config(sub) => self.config(cmd, &sub),
        };
        match reply {
            Reply::Text(lines) => {
                let total = lines.len();
                if self.paging && total > PAGE {
                    let mut rest: VecDeque<String> = lines.into();
                    for line in rest.drain(..PAGE) {
                        out.push_str(&line);
                        out.push_str("\r\n");
                    }
                    self.pages = Some(rest);
                    out.push_str(MORE);
                    return;
                }
                for line in lines {
                    out.push_str(&line);
                    out.push_str("\r\n");
                }
            }
            Reply::Invalid => {
                out.push_str(
                    "                ^\r\n% Invalid input detected at '^' marker.\r\n\r\n",
                );
            }
            Reply::Raw(text) => {
                out.push_str(&text);
                return;
            }
        }
        out.push_str(&self.prompt());
    }

    fn exec(&mut self, cmd: &str) -> Reply {
        let privileged = self.mode == Mode::Privileged;
        match cmd {
            "enable" if privileged => Reply::Text(vec![]),
            "enable" => match self.opts.enable_secret {
                Some(_) => {
                    self.awaiting_password = true;
                    Reply::Raw("Password: ".to_owned())
                }
                None => Reply::Text(vec!["% No password set".to_owned()]),
            },
            "terminal length 0" => {
                if self.opts.honor_terminal_length {
                    self.paging = false;
                }
                Reply::Text(vec![])
            }
            "terminal width 511" => Reply::Text(vec![]),
            "show clock" => Reply::Text(vec!["*12:00:00.000 UTC Sun Dec 20 2026".to_owned()]),
            "show version" | "show version | include Model" => {
                Reply::Text(show_version(&self.opts.hostname, cmd.contains("include")))
            }
            "show running-config" | "show run" if privileged => Reply::Text(self.running_config()),
            "show vlan brief" => {
                let mut lines = vec![
                    "VLAN Name                             Status    Ports".to_owned(),
                    "---- -------------------------------- --------- -------".to_owned(),
                    "1    default                          active    Gi1/0/1".to_owned(),
                ];
                for (id, name) in &self.vlans {
                    lines.push(format!("{id:<4} {name:<32} active"));
                }
                Reply::Text(lines)
            }
            "configure terminal" | "conf t" if privileged => {
                self.mode = Mode::Config("config".to_owned());
                Reply::Text(vec![
                    "Enter configuration commands, one per line.  End with CNTL/Z.".to_owned(),
                ])
            }
            "write memory" if privileged => Reply::Text(vec![
                "Building configuration...".to_owned(),
                "[OK]".to_owned(),
            ]),
            _ => Reply::Invalid,
        }
    }

    fn config(&mut self, cmd: &str, sub: &str) -> Reply {
        let mut words = cmd.split_whitespace();
        let first = words.next().unwrap_or_default();
        let rest: Vec<&str> = words.collect();
        match (first, sub) {
            ("end", _) => {
                self.mode = Mode::Privileged;
                self.current_vlan = None;
                Reply::Text(vec![])
            }
            ("exit", "config") => {
                self.mode = Mode::Privileged;
                Reply::Text(vec![])
            }
            ("exit", _) => {
                self.mode = Mode::Config("config".to_owned());
                self.current_vlan = None;
                Reply::Text(vec![])
            }
            ("hostname", _) if rest.len() == 1 => {
                self.opts.hostname = rest[0].to_owned();
                Reply::Text(vec![])
            }
            ("vlan", _) => match rest.first().and_then(|v| v.parse::<u32>().ok()) {
                Some(id) if (1..=4094).contains(&id) => {
                    if !self.vlans.iter().any(|(v, _)| *v == id) {
                        self.vlans.push((id, format!("VLAN{id:04}")));
                    }
                    self.current_vlan = Some(id);
                    self.mode = Mode::Config("config-vlan".to_owned());
                    Reply::Text(vec![])
                }
                _ => Reply::Invalid,
            },
            ("name", "config-vlan") if !rest.is_empty() => {
                let name = rest.join(" ");
                if let Some(id) = self.current_vlan
                    && let Some(vlan) = self.vlans.iter_mut().find(|(v, _)| *v == id)
                {
                    vlan.1 = name;
                }
                Reply::Text(vec![])
            }
            ("interface", _) if !rest.is_empty() => {
                self.mode = Mode::Config("config-if".to_owned());
                Reply::Text(vec![])
            }
            ("description" | "shutdown" | "no" | "switchport" | "ip", "config-if") => {
                Reply::Text(vec![])
            }
            ("ip" | "no" | "logging" | "ntp" | "snmp-server", "config") => Reply::Text(vec![]),
            _ => Reply::Invalid,
        }
    }

    fn running_config(&self) -> Vec<String> {
        let mut lines = vec![
            "Building configuration...".to_owned(),
            String::new(),
            "Current configuration : 4242 bytes".to_owned(),
            "!".to_owned(),
            format!("hostname {}", self.opts.hostname),
            "!".to_owned(),
        ];
        for (id, name) in &self.vlans {
            lines.push(format!("vlan {id}"));
            lines.push(format!(" name {name}"));
            lines.push("!".to_owned());
        }
        for port in 1..=24 {
            lines.push(format!("interface GigabitEthernet1/0/{port}"));
            lines.push(" switchport mode access".to_owned());
            lines.push("!".to_owned());
        }
        lines.push("end".to_owned());
        lines
    }
}

enum Reply {
    Text(Vec<String>),
    Raw(String),
    Invalid,
}

fn show_version(hostname: &str, only_model: bool) -> Vec<String> {
    let model = "Model number                    : WS-C3850-24T".to_owned();
    if only_model {
        return vec![model];
    }
    vec![
        "Cisco IOS XE Software, Version 16.12.04".to_owned(),
        "Cisco IOS Software [Gibraltar], Catalyst L3 Switch Software (CAT3K_CAA-UNIVERSALK9-M), Version 16.12.4, RELEASE SOFTWARE (fc5)".to_owned(),
        String::new(),
        format!("{hostname} uptime is 3 weeks, 2 days, 4 hours, 12 minutes"),
        "System image file is \"flash:packages.conf\"".to_owned(),
        String::new(),
        model,
        "System serial number            : FOC1234X0YZ".to_owned(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn enable_and_config() {
        let mut dev = FakeCisco::new(CiscoOptions::default());
        assert!(text(dev.greeting()).ends_with("R1>"));
        assert!(text(dev.feed(b"enable\n")).ends_with("Password: "));
        assert!(text(dev.feed(b"enable123\n")).ends_with("R1#"));
        assert!(text(dev.feed(b"conf t\n")).ends_with("R1(config)#"));
        assert!(text(dev.feed(b"vlan 10\n")).ends_with("R1(config-vlan)#"));
        assert!(text(dev.feed(b"end\n")).ends_with("R1#"));
        assert!(text(dev.feed(b"show vlan brief\n")).contains("10   VLAN0010"));
    }

    #[test]
    fn pages_long_output() {
        let mut dev = FakeCisco::new(CiscoOptions {
            start_privileged: true,
            ..CiscoOptions::default()
        });
        assert!(text(dev.feed(b"show run\r\n")).ends_with(MORE));
        let mut rest = String::new();
        while !rest.ends_with("R1#") {
            rest.push_str(&text(dev.feed(b" ")));
        }
        assert!(rest.ends_with("end\r\nR1#"), "{rest}");
    }
}
