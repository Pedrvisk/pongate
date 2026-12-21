use std::sync::Arc;
use std::time::Duration;

use pongate_core::{BlockRequest, Error, Result, Secret};
use regex::Regex;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::Driver;

/// Tempo sem dados novos para aceitar um prompt com host diferente do
/// anterior (ex.: depois de `hostname NOVO`).
const PROMPT_SETTLE: Duration = Duration::from_millis(400);

/// Modo em que os comandos de um bloco são enviados.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Modo normal (exec).
    Exec,
    /// Entra no modo de configuração antes e sai no final.
    Config,
}

/// Atributos de um bloco de CLI (`<ssh>`, `<telnet>`) já validados.
#[derive(Debug, Clone)]
pub struct BlockOptions {
    pub mode: Mode,
    pub timeout: Duration,
    pub expect: Option<Regex>,
}

impl BlockOptions {
    /// Lê `mode` (`exec`/`config`), `timeout` e `expect` do bloco.
    pub fn from_request(request: &BlockRequest, default_timeout: Duration) -> Result<Self> {
        let mode = match request.attrs.get("mode").map(String::as_str) {
            None | Some("exec") => Mode::Exec,
            Some("config") => Mode::Config,
            Some(other) => {
                return Err(Error::Other(format!(
                    "mode=\"{other}\" inválido (use exec ou config)"
                )));
            }
        };
        let timeout = request.timeout(default_timeout)?;
        let expect = request
            .attrs
            .get("expect")
            .map(|p| Regex::new(p))
            .transpose()
            .map_err(|e| Error::Other(format!("expect inválido: {e}")))?;
        Ok(Self {
            mode,
            timeout,
            expect,
        })
    }
}

/// Como a leitura terminou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Prompt,
    Expect,
}

/// Sessão de CLI interativa sobre qualquer fluxo de bytes (canal SSH,
/// socket Telnet, ...).
///
/// Sabe quando um comando terminou olhando o prompt do [`Driver`], responde
/// a paginação (`--More--`) sozinha, entra em enable/config e transforma as
/// mensagens de erro do equipamento em [`Error::Device`].
pub struct CliSession<S> {
    stream: S,
    driver: Arc<Driver>,
    screen: Screen,
    pending: Vec<u8>,
    host: Option<String>,
    prompt: String,
}

impl<S> CliSession<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    pub fn new(stream: S, driver: Arc<Driver>) -> Self {
        Self {
            stream,
            driver,
            screen: Screen::default(),
            pending: Vec::new(),
            host: None,
            prompt: String::new(),
        }
    }

    pub fn driver(&self) -> &Driver {
        &self.driver
    }

    /// Último prompt visto, ex.: `R1#`.
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// Espera o primeiro prompt, entra em enable (se houver senha) e
    /// desliga a paginação.
    pub async fn init(&mut self, enable: Option<&Secret>, timeout: Duration) -> Result<()> {
        self.read_until(None, timeout).await?;

        if let (Some(secret), Some(spec)) = (enable, self.driver.enable.clone())
            && !self.driver.is_privileged(&self.prompt)
        {
            self.write_line(&spec.command).await?;
            let stop = self
                .read_until(Some(&spec.password_prompt), timeout)
                .await?
                .1;
            if stop == Stop::Expect {
                self.write_line(secret.expose()).await?;
                self.read_until(None, timeout).await?;
            }
            if !self.driver.is_privileged(&self.prompt) {
                return Err(Error::Device("senha de enable recusada".to_owned()));
            }
        }

        for command in self.driver.disable_paging.clone() {
            if let Err(err) = self.command(&command, timeout, None).await {
                tracing::warn!(%command, %err, "não consegui desligar a paginação");
            }
        }
        Ok(())
    }

    /// Envia um comando e devolve a saída, sem o eco do comando e sem o
    /// prompt final. Se `expect` for dado, também para quando a última linha
    /// casar com ele (útil para confirmações como `[confirm]`).
    pub async fn command(
        &mut self,
        command: &str,
        timeout: Duration,
        expect: Option<&Regex>,
    ) -> Result<String> {
        self.write_line(command).await?;
        let (raw, _) = self.read_until(expect, timeout).await?;
        let output = strip_echo(&raw, command);
        if let Some(line) = self.driver.find_error(&output) {
            return Err(Error::Device(format!("{}: {line}", command.trim())));
        }
        Ok(output)
    }

    /// Executa um bloco de comandos (uma linha por comando) e junta as
    /// saídas. Em [`Mode::Config`] entra e sai do modo de configuração,
    /// saindo mesmo quando um comando falha.
    pub async fn run_block(
        &mut self,
        body: &str,
        mode: Mode,
        timeout: Duration,
        expect: Option<&Regex>,
    ) -> Result<String> {
        let commands = body.lines().map(|l| l.trim_end_matches('\r'));
        let mut outputs = Vec::new();

        if mode == Mode::Config && !self.driver.is_config(&self.prompt) {
            for command in self.driver.config_enter.clone() {
                self.command(&command, timeout, None).await?;
            }
        }

        let mut result = Ok(());
        for command in commands {
            match self.command(command, timeout, expect).await {
                Ok(out) => {
                    if !out.is_empty() {
                        outputs.push(out);
                    }
                }
                Err(err) => {
                    result = Err(err);
                    break;
                }
            }
        }

        if mode == Mode::Config && self.driver.is_config(&self.prompt) {
            let abort = self.driver.config_abort.clone();
            if result.is_ok() || abort.is_empty() {
                for command in self.driver.config_exit.clone() {
                    if let Err(err) = self.command(&command, timeout, None).await {
                        if result.is_ok() {
                            result = Err(err);
                        }
                        // Commit recusado: descarta o resto em vez de
                        // seguir para a saída (que perguntaria se grava).
                        if !abort.is_empty() {
                            break;
                        }
                    }
                }
            }
            if result.is_err() && !abort.is_empty() && self.driver.is_config(&self.prompt) {
                for command in abort {
                    if let Err(err) = self.command(&command, timeout, None).await {
                        tracing::warn!(%command, %err, "não consegui descartar a configuração");
                    }
                }
            }
        }

        result.map(|()| outputs.join("\n"))
    }

    /// Envia texto seguido do fim de linha do driver.
    pub async fn write_line(&mut self, line: &str) -> Result<()> {
        let mut data = Vec::with_capacity(line.len() + 2);
        data.extend_from_slice(line.as_bytes());
        data.extend_from_slice(self.driver.newline.as_bytes());
        self.stream.write_all(&data).await?;
        self.stream.flush().await?;
        Ok(())
    }

    /// Lê até aparecer o prompt (ou `expect`). Devolve o texto anterior à
    /// linha do prompt.
    async fn read_until(
        &mut self,
        expect: Option<&Regex>,
        timeout: Duration,
    ) -> Result<(String, Stop)> {
        match tokio::time::timeout(timeout, self.read_until_inner(expect)).await {
            Ok(result) => result,
            Err(_) => {
                let tail = self.screen.current();
                tracing::debug!(%tail, "tempo esgotado esperando o prompt");
                Err(Error::Timeout(timeout))
            }
        }
    }

    async fn read_until_inner(&mut self, expect: Option<&Regex>) -> Result<(String, Stop)> {
        let mut buf = [0u8; 4096];
        loop {
            let line = self.screen.current();

            if let Some(pager) = &self.driver.pager
                && pager.is_match(&line)
            {
                self.screen.clear_line();
                let cont = self.driver.pager_continue.clone();
                self.stream.write_all(cont.as_bytes()).await?;
                self.stream.flush().await?;
                continue;
            }

            if expect.is_some_and(|re| re.is_match(&line)) {
                return Ok((self.screen.take(), Stop::Expect));
            }

            if let Some(host) = self.driver.match_prompt(&line) {
                let same_host = match &self.host {
                    None => true,
                    Some(known) => host.is_empty() || known.starts_with(host),
                };
                // Prompt com outro host: só aceita se o equipamento parar de
                // mandar dados, para não confundir com uma linha da saída.
                if same_host || !self.more_data_within(PROMPT_SETTLE, &mut buf).await? {
                    if !host.is_empty() && (self.host.is_none() || !same_host) {
                        self.host = Some(host.to_owned());
                    }
                    self.prompt = line.trim_end().to_owned();
                    return Ok((self.screen.take(), Stop::Prompt));
                }
                continue;
            }

            let n = self.stream.read(&mut buf).await?;
            if n == 0 {
                return Err(Error::Other("o equipamento fechou a conexão".to_owned()));
            }
            self.feed(&buf[..n]);
        }
    }

    /// Espera até `wait` por mais dados. Se chegarem, já vão para a tela.
    async fn more_data_within(&mut self, wait: Duration, buf: &mut [u8]) -> Result<bool> {
        match tokio::time::timeout(wait, self.stream.read(buf)).await {
            Err(_) => Ok(false),
            Ok(Ok(0)) => Ok(false),
            Ok(Ok(n)) => {
                let data = buf[..n].to_vec();
                self.feed(&data);
                Ok(true)
            }
            Ok(Err(err)) => Err(err.into()),
        }
    }

    /// Decodifica UTF-8 guardando bytes de um caractere cortado no meio.
    fn feed(&mut self, data: &[u8]) {
        self.pending.extend_from_slice(data);
        let valid = match std::str::from_utf8(&self.pending) {
            Ok(s) => s.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => self.pending.len(),
        };
        let chunk: Vec<u8> = self.pending.drain(..valid).collect();
        self.screen.write(&String::from_utf8_lossy(&chunk));
    }

    pub fn into_inner(self) -> S {
        self.stream
    }
}

/// Remove a primeira linha quando ela é o eco do comando enviado, além das
/// linhas vazias nas pontas.
fn strip_echo(raw: &str, command: &str) -> String {
    let command = command.trim();
    let mut lines: Vec<&str> = raw.lines().map(str::trim_end).collect();
    if let Some(first) = lines.first()
        && !command.is_empty()
        && first.trim_end().ends_with(command)
    {
        lines.remove(0);
    }
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Emulação mínima de terminal: só o suficiente para montar o texto que um
/// humano veria. Trata `\r`, backspace, tab e as sequências de escape que
/// os equipamentos mandam: cores e estilos (descartados), movimento do
/// cursor na linha (`ESC[nD`, `ESC[nC`, `ESC[nG`), apagar linha (`ESC[K`),
/// título da janela (`ESC]...BEL`) e troca de conjunto de caracteres
/// (`ESC(B`).
#[derive(Debug, Default)]
struct Screen {
    done: String,
    line: Vec<char>,
    cursor: usize,
    escape: Escape,
    /// Parâmetros da sequência CSI em andamento (`1;32` em `ESC[1;32m`).
    params: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Escape {
    #[default]
    None,
    /// Logo depois do ESC.
    Start,
    /// `ESC[` ... até a letra final.
    Csi,
    /// `ESC]` ... até BEL ou `ESC\`.
    Osc,
    /// ESC dentro de um OSC (pode ser o `ESC\` que fecha).
    OscEnd,
    /// `ESC(`, `ESC)` ...: ignora mais um caractere.
    Skip,
}

/// Limite de parâmetros guardados de uma sequência CSI (lixo na linha não
/// pode crescer sem fim).
const MAX_CSI_PARAMS: usize = 32;

impl Screen {
    fn write(&mut self, text: &str) {
        for ch in text.chars() {
            match self.escape {
                Escape::Start => {
                    self.escape = match ch {
                        '[' => {
                            self.params.clear();
                            Escape::Csi
                        }
                        ']' => Escape::Osc,
                        '(' | ')' | '*' | '+' | '#' | '%' => Escape::Skip,
                        _ => Escape::None,
                    };
                    continue;
                }
                Escape::Csi => {
                    if ('\u{40}'..='\u{7e}').contains(&ch) {
                        self.escape = Escape::None;
                        self.csi(ch);
                    } else if self.params.len() < MAX_CSI_PARAMS {
                        self.params.push(ch);
                    }
                    continue;
                }
                Escape::Osc => {
                    match ch {
                        '\u{7}' => self.escape = Escape::None,
                        '\u{1b}' => self.escape = Escape::OscEnd,
                        _ => {}
                    }
                    continue;
                }
                Escape::OscEnd => {
                    self.escape = if ch == '\\' {
                        Escape::None
                    } else {
                        Escape::Osc
                    };
                    continue;
                }
                Escape::Skip => {
                    self.escape = Escape::None;
                    continue;
                }
                Escape::None => {}
            }
            match ch {
                '\u{1b}' => self.escape = Escape::Start,
                '\n' => {
                    let line: String = self.line.drain(..).collect();
                    self.done.push_str(line.trim_end());
                    self.done.push('\n');
                    self.cursor = 0;
                }
                '\r' => self.cursor = 0,
                '\u{8}' => self.cursor = self.cursor.saturating_sub(1),
                '\u{7}' | '\0' => {}
                ch => self.put(ch),
            }
        }
    }

    fn put(&mut self, ch: char) {
        while self.line.len() < self.cursor {
            self.line.push(' ');
        }
        if self.cursor < self.line.len() {
            self.line[self.cursor] = ch;
        } else {
            self.line.push(ch);
        }
        self.cursor += 1;
    }

    /// Executa o fim de uma sequência CSI.
    fn csi(&mut self, command: char) {
        // Primeiro número (padrão 1 para movimento, 0 para apagar).
        let first = self
            .params
            .split(';')
            .next()
            .and_then(|n| n.trim_start_matches('?').parse::<usize>().ok());
        let count = first.unwrap_or(1).max(1);
        match command {
            'D' => self.cursor = self.cursor.saturating_sub(count),
            'C' => self.cursor = self.cursor.saturating_add(count).min(4096),
            'G' => self.cursor = (count - 1).min(4096),
            'K' => match first.unwrap_or(0) {
                0 => self.line.truncate(self.cursor.min(self.line.len())),
                1 => {
                    let end = (self.cursor + 1).min(self.line.len());
                    self.line[..end].iter_mut().for_each(|c| *c = ' ');
                }
                _ => self.line.clear(),
            },
            // Cores, estilos, posição na tela, rolagem: nada muda no texto.
            _ => {}
        }
    }

    /// Linha atual (ainda sem `\n`), onde aparece o prompt.
    fn current(&self) -> String {
        self.line.iter().collect()
    }

    fn clear_line(&mut self) {
        self.line.clear();
        self.cursor = 0;
    }

    /// Devolve as linhas completas e limpa a tela.
    fn take(&mut self) -> String {
        self.clear_line();
        std::mem::take(&mut self.done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_handles_crlf_backspace_and_ansi() {
        let mut s = Screen::default();
        s.write("abc\r\nxy\u{8}z\r\n\u{1b}[1;32mok\u{1b}[0m\r\nR1#");
        assert_eq!(s.current(), "R1#");
        assert_eq!(s.take(), "abc\nxz\nok\n");
    }

    #[test]
    fn screen_overwrites_after_carriage_return() {
        let mut s = Screen::default();
        s.write(" --More-- \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}");
        s.write("          \r");
        s.write("line two\n");
        assert_eq!(s.take(), "line two\n");
    }

    #[test]
    fn screen_cursor_movement_and_erase() {
        // Paginação no estilo Huawei: volta o cursor e apaga a linha.
        let mut s = Screen::default();
        s.write("  ---- More ----\u{1b}[42D\u{1b}[K");
        assert_eq!(s.current(), "");
        s.write("interface Vlanif10\r\n");
        assert_eq!(s.take(), "interface Vlanif10\n");

        // Coluna absoluta, avanço e apagar o começo.
        let mut s = Screen::default();
        s.write("abcdef\u{1b}[3Gx\u{1b}[2Cy");
        assert_eq!(s.current(), "abxdey");
        s.write("\u{1b}[3D\u{1b}[1K");
        assert_eq!(s.current(), "    ey");
        s.write("\u{1b}[2K");
        assert_eq!(s.current(), "");

        // Cursor além do fim preenche com espaços.
        let mut s = Screen::default();
        s.write("ab\u{1b}[3Cc");
        assert_eq!(s.current(), "ab   c");
    }

    #[test]
    fn screen_ignores_titles_charsets_and_private_modes() {
        let mut s = Screen::default();
        s.write("\u{1b}]0;admin@router: ~\u{7}\u{1b}(B\u{1b}[?2004h[admin@MikroTik] > ");
        assert_eq!(s.current(), "[admin@MikroTik] > ");
        let mut s = Screen::default();
        s.write("\u{1b}]2;título\u{1b}\\R1#");
        assert_eq!(s.current(), "R1#");
        // Sequência cortada entre dois pacotes.
        let mut s = Screen::default();
        s.write("ok\u{1b}[1;3");
        s.write("2mverde\u{1b}[0m\u{1b}");
        s.write("[KR1#");
        assert_eq!(s.current(), "okverdeR1#");
        // Lixo sem fim não cresce a memória.
        let mut s = Screen::default();
        s.write(&format!("\u{1b}[{}", "9".repeat(100_000)));
        assert!(s.params.len() <= MAX_CSI_PARAMS);
        s.write("mR1#");
        assert_eq!(s.current(), "R1#");
    }

    #[test]
    fn strip_echo_removes_command_line() {
        assert_eq!(strip_echo("show clock\n*12:00\n\n", "show clock"), "*12:00");
        assert_eq!(strip_echo("\nonly output\n", "x"), "only output");
    }
}
