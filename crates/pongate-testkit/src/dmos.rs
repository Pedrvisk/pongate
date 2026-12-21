//! Datacom DmOS falso: prompt `OLT#`, `paginate false`, modo de
//! configuração com commit (`config`, `commit`, `abort`, `end`), alguns
//! `show` de OLT GPON e os erros no estilo do DmOS.
//!
//! As saídas imitam o formato das tabelas do DmOS (cabeçalho + traços) para
//! testar o driver e o adapter; não são cópia de um equipamento real.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

const PAGE: usize = 20;
const MORE: &str = "--More--";
const ERASE_MORE: &str = "\r        \r";

/// Opções do DmOS falso.
#[derive(Debug, Clone)]
pub struct DmosOptions {
    pub hostname: String,
}

impl Default for DmosOptions {
    fn default() -> Self {
        Self {
            hostname: "OLT-LAB".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Config {
    hostname: String,
    /// interface -> descrição
    interfaces: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Exec,
    /// `None` = topo do `config`; `Some(interface)` dentro dela.
    Config(Option<String>),
    /// Esperando a resposta de "commit them? [yes/no/CANCEL]".
    ConfirmEnd,
}

/// Emulador do DmOS (bytes in -> bytes out), atrás do servidor SSH falso.
#[derive(Debug)]
pub struct FakeDmos {
    mode: Mode,
    paging: bool,
    pages: Option<VecDeque<String>>,
    line: String,
    last_cr: bool,
    running: Config,
    candidate: Config,
    log: Arc<Mutex<Vec<String>>>,
}

impl FakeDmos {
    pub fn new(opts: DmosOptions) -> Self {
        let mut running = Config {
            hostname: opts.hostname,
            interfaces: BTreeMap::new(),
        };
        for port in 1..=4 {
            running
                .interfaces
                .insert(format!("gigabit-ethernet 1/1/{port}"), None);
        }
        running.interfaces.insert(
            "ten-gigabit-ethernet 1/1/1".to_owned(),
            Some("UPLINK-BORDA".to_owned()),
        );
        Self {
            mode: Mode::Exec,
            paging: true,
            pages: None,
            line: String::new(),
            last_cr: false,
            candidate: running.clone(),
            running,
            log: Arc::default(),
        }
    }

    pub fn log(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.log)
    }

    pub fn greeting(&self) -> Vec<u8> {
        format!(
            "\r\nWelcome to the DmOS CLI\r\nadmin connected from 127.0.0.1 using ssh on {}\r\n{}",
            self.running.hostname,
            self.prompt()
        )
        .into_bytes()
    }

    fn prompt(&self) -> String {
        let host = &self.running.hostname;
        match &self.mode {
            Mode::Exec => format!("{host}#"),
            Mode::Config(None) => format!("{host}(config)#"),
            Mode::Config(Some(iface)) => {
                format!("{host}(config-{})#", iface.replace(' ', "-"))
            }
            Mode::ConfirmEnd => {
                "Uncommitted changes found, commit them? [yes/no/CANCEL] ".to_owned()
            }
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = String::new();
        for &byte in data {
            let ch = byte as char;
            if self.pages.is_some() {
                match ch {
                    ' ' => self.next_page(&mut out),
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
                    out.push_str("\r\n");
                    let line = std::mem::take(&mut self.line);
                    self.handle_line(&line, &mut out);
                }
                ch => {
                    self.line.push(ch);
                    out.push(ch);
                }
            }
            self.last_cr = ch == '\r';
        }
        out.into_bytes()
    }

    fn next_page(&mut self, out: &mut String) {
        out.push_str(ERASE_MORE);
        let Some(pages) = self.pages.as_mut() else {
            return;
        };
        for _ in 0..PAGE {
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
        if let Ok(mut log) = self.log.lock() {
            log.push(cmd.to_owned());
        }
        let lines = match self.mode.clone() {
            Mode::ConfirmEnd => self.confirm_end(cmd),
            _ if cmd.is_empty() => Ok(Vec::new()),
            Mode::Exec => self.exec(cmd),
            Mode::Config(iface) => self.config(cmd, iface),
        };
        match lines {
            Ok(lines) => {
                if self.paging && lines.len() > PAGE {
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
            Err(message) => {
                out.push_str("-------------^\r\n");
                out.push_str(&message);
                out.push_str("\r\n");
            }
        }
        out.push_str(&self.prompt());
    }

    fn confirm_end(&mut self, answer: &str) -> Result<Vec<String>, String> {
        match answer {
            "yes" => {
                self.mode = Mode::Exec;
                self.running = self.candidate.clone();
                Ok(vec!["Commit complete.".to_owned()])
            }
            "no" => {
                self.mode = Mode::Exec;
                self.candidate = self.running.clone();
                Ok(Vec::new())
            }
            _ => {
                self.mode = Mode::Config(None);
                Ok(Vec::new())
            }
        }
    }

    fn exec(&mut self, cmd: &str) -> Result<Vec<String>, String> {
        let words: Vec<&str> = cmd.split_whitespace().collect();
        match words.as_slice() {
            ["paginate", "false"] => {
                self.paging = false;
                Ok(Vec::new())
            }
            ["paginate", "true"] => {
                self.paging = true;
                Ok(Vec::new())
            }
            ["config"] | ["config", "terminal"] => {
                self.candidate = self.running.clone();
                self.mode = Mode::Config(None);
                Ok(vec!["Entering configuration mode terminal".to_owned()])
            }
            ["show", "running-config"] => Ok(render(&self.running)),
            ["show", "platform"] => Ok(lines(SHOW_PLATFORM)),
            ["show", "firmware"] => Ok(lines(SHOW_FIRMWARE)),
            ["show", "system", "uptime"] => Ok(vec![
                " 14:51:17 up 12 days,  3:04,  load average: 0.31, 0.28, 0.25".to_owned(),
            ]),
            ["show", "alarm"] => Ok(lines(SHOW_ALARM)),
            ["show", "onu-global-count"] => Ok(lines(SHOW_ONU_COUNT)),
            ["show", "interface", "gpon", port, "onu"] => onus(port),
            ["show", "interface", "gpon", port, "onu", id] => onu(port, id),
            ["show", "interface", "gpon", port, "onu", id, "rssi"] => {
                onu(port, id)?;
                Ok(vec![format!("RSSI [dBm]: -2{id}.29")])
            }
            _ => Err("syntax error: unknown command".to_owned()),
        }
    }

    fn config(&mut self, cmd: &str, iface: Option<String>) -> Result<Vec<String>, String> {
        let words: Vec<&str> = cmd.split_whitespace().collect();
        match (words.as_slice(), iface) {
            (["commit"], _) => {
                if self.candidate == self.running {
                    return Ok(vec!["% No modifications to commit.".to_owned()]);
                }
                if let Some(bad) = self
                    .candidate
                    .interfaces
                    .iter()
                    .find(|(_, d)| d.as_deref().is_some_and(|d| d.contains("INVALIDO")))
                {
                    return Ok(vec![format!(
                        "Aborted: 'interface {} description': value is not allowed",
                        bad.0
                    )]);
                }
                self.running = self.candidate.clone();
                Ok(vec!["Commit complete.".to_owned()])
            }
            (["abort"], _) => {
                self.candidate = self.running.clone();
                self.mode = Mode::Exec;
                Ok(Vec::new())
            }
            (["end"], _) => {
                if self.candidate != self.running {
                    self.mode = Mode::ConfirmEnd;
                } else {
                    self.mode = Mode::Exec;
                }
                Ok(Vec::new())
            }
            (["top"], _) => {
                self.mode = Mode::Config(None);
                Ok(Vec::new())
            }
            (["exit"], Some(_)) => {
                self.mode = Mode::Config(None);
                Ok(Vec::new())
            }
            (["hostname", name], _) => {
                self.candidate.hostname = (*name).to_owned();
                Ok(Vec::new())
            }
            (["interface", kind, port], _) => {
                let name = format!("{kind} {port}");
                if !self.candidate.interfaces.contains_key(&name) {
                    return Err("syntax error: unknown element".to_owned());
                }
                self.mode = Mode::Config(Some(name));
                Ok(Vec::new())
            }
            (["description", ..], Some(iface)) => {
                let text = cmd["description".len()..].trim().trim_matches('"');
                self.candidate
                    .interfaces
                    .insert(iface, Some(text.to_owned()));
                Ok(Vec::new())
            }
            (["no", "description"], Some(iface)) => {
                self.candidate.interfaces.insert(iface, None);
                Ok(Vec::new())
            }
            (["show", "running-config"], _) => Ok(render(&self.candidate)),
            _ => Err("syntax error: unknown argument".to_owned()),
        }
    }
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

fn render(config: &Config) -> Vec<String> {
    let mut out = vec![
        format!("hostname {}", config.hostname),
        "aaa authentication-order local".to_owned(),
        "clock timezone BRT -3".to_owned(),
        "snmp agent enabled".to_owned(),
        "snmp traps config-commit".to_owned(),
        "vlan 100".to_owned(),
        " name GERENCIA".to_owned(),
        "!".to_owned(),
        "vlan 200".to_owned(),
        " name CLIENTES".to_owned(),
        "!".to_owned(),
    ];
    for (name, description) in &config.interfaces {
        out.push(format!("interface {name}"));
        if let Some(d) = description {
            out.push(format!(" description {d}"));
        }
        out.push(" no shutdown".to_owned());
        out.push("!".to_owned());
    }
    out
}

fn check_port(port: &str) -> Result<usize, String> {
    match port {
        "1/1/1" => Ok(0),
        "1/1/2" => Ok(1),
        _ => Err("Error: element does not exist".to_owned()),
    }
}

/// (id, serial, estado, motivo da queda, rx, tx, nome, modelo)
type OnuRow = (
    u32,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

const ONUS: &[&[OnuRow]] = &[
    &[
        (
            0,
            "DACM00001A01",
            "Up",
            "N/A",
            "-19.52",
            "2.10",
            "cliente-joao",
            "DM985-100",
        ),
        (
            1,
            "DACM00001A02",
            "Down",
            "Dying gasp",
            "N/A",
            "N/A",
            "cliente maria",
            "DM985-100",
        ),
        (
            2,
            "ZTEG00C0FFEE",
            "Up",
            "LOS",
            "-23.80",
            "2.31",
            "empresa x",
            "F601",
        ),
    ],
    &[(
        0,
        "DACM00002B01",
        "Up",
        "N/A",
        "-18.04",
        "1.98",
        "posto-centro",
        "DM985-424",
    )],
];

fn onus(port: &str) -> Result<Vec<String>, String> {
    let rows = ONUS[check_port(port)?];
    let mut out = vec![
        " ID  Serial Number  Oper State  Last Down Reason  Rx Power [dBm]  Tx Power [dBm]  Name"
            .to_owned(),
        "---  -------------  ----------  ----------------  --------------  --------------  ----------------"
            .to_owned(),
    ];
    for (id, serial, state, reason, rx, tx, name, _) in rows {
        out.push(format!(
            "{id:>3}  {serial:<13}  {state:<10}  {reason:<16}  {rx:<14}  {tx:<14}  {name}"
        ));
    }
    Ok(out)
}

fn onu(port: &str, id: &str) -> Result<Vec<String>, String> {
    let rows = ONUS[check_port(port)?];
    let row = rows
        .iter()
        .find(|r| r.0.to_string() == id)
        .ok_or_else(|| "Error: element does not exist".to_owned())?;
    let (id, serial, state, reason, rx, tx, name, model) = row;
    Ok(vec![
        format!("ID                     : {id}"),
        format!("Serial Number          : {serial}"),
        "Password               : 1234567890".to_owned(),
        format!("Equipment ID           : {model}"),
        format!("Name                   : {name}"),
        format!("Oper State             : {state}"),
        "Uptime                 : 3 days, 04:05".to_owned(),
        format!("Last Down Reason       : {reason}"),
        "Distance               : 1 [km]".to_owned(),
        "Line Profile           : default".to_owned(),
        "Version                : V1.2.3".to_owned(),
        format!("Rx Optical Power [dBm] : {rx}"),
        format!("Tx Optical Power [dBm] : {tx}"),
    ])
}

const SHOW_PLATFORM: &str = "Slot  Model                      Role         Status     Firmware
----  -------------------------  -----------  ---------  --------
1     8GPON+8GX+4GT+2XS          main         Operating  12.6.0
FAN   DM4610-FAN                 fan          Operating  -
PSU1  DM4610-PSU-AC              power        Operating  -";

const SHOW_FIRMWARE: &str = "Bank  Version  Status
----  -------  --------
1     12.6.0   Active
2     12.4.2   Inactive";

const SHOW_ALARM: &str = "Triggered on               Severity  Source        Name       Description
-------------------------  --------  ------------  ---------  -----------------
2026-10-02 14:51:17 UTC-3  CRITICAL  gpon-1/1/1/1  GPON_DGi   Dying gasp of ONU
2026-10-02 15:02:40 UTC-3  MAJOR     gpon-1/1/2    GPON_LOSi  Loss of signal";

const SHOW_ONU_COUNT: &str = "Total  Unprovisioned  Up  Down
-----  -------------  --  ----
4      0              3   1";
