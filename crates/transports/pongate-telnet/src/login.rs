//! Login pela própria CLI: responde `Username:` e `Password:` até aparecer o
//! prompt do equipamento.

use std::time::Duration;

use pongate_core::{Error, Result, Secret};
use pongate_drivers::Driver;
use regex::Regex;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::TelnetConfig;

/// Tempo sem dados novos para acreditar que a última linha é mesmo o prompt
/// (e não um pedaço do banner).
const PROMPT_SETTLE: Duration = Duration::from_millis(300);

/// Compila uma regex fixa do código (todas são cobertas pelos testes).
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("regex embutida inválida {pattern:?}: {e}"))
}

pub(crate) fn default_username_prompt() -> Regex {
    compile(r"(?i)(?:user\s*name|login|user)\s*:\s*$")
}

pub(crate) fn default_password_prompt() -> Regex {
    compile(r"(?i)(?:password|passcode|senha)\s*:\s*$")
}

pub(crate) fn default_login_failed() -> Regex {
    compile(
        r"(?i)login invalid|login incorrect|authentication failed|access denied|bad passwords?|incorrect password",
    )
}

/// Sequências ANSI (cores, posição do cursor) que alguns banners mandam.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Última linha do texto como um terminal mostraria (depois do último `\r`).
fn last_line(text: &str) -> &str {
    let line = text.rsplit('\n').next().unwrap_or_default();
    line.rsplit('\r').next().unwrap_or_default()
}

pub(crate) async fn login<S>(
    stream: &mut S,
    config: &TelnetConfig,
    driver: &Driver,
    username: &str,
    password: &Secret,
    addr: &str,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let newline = driver.newline.as_str();
    let auth_failed = || Error::Auth {
        target: addr.to_owned(),
    };
    let mut text = String::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut sent_username = false;
    let mut sent_password = false;
    let mut buf = [0u8; 4096];

    loop {
        let clean = strip_ansi(&text);
        let line = last_line(&clean);

        if sent_password && config.login_failed.is_match(&clean) {
            return Err(auth_failed());
        }
        if config.password_prompt.is_match(line) {
            if sent_password {
                return Err(auth_failed());
            }
            send(stream, password.expose(), newline).await?;
            sent_password = true;
            text.clear();
            continue;
        }
        if config.username_prompt.is_match(line) {
            // Pedir o usuário de novo depois da senha = login recusado.
            if sent_password || sent_username {
                return Err(auth_failed());
            }
            send(stream, username, newline).await?;
            sent_username = true;
            text.clear();
            continue;
        }
        if !line.trim().is_empty() && driver.match_prompt(line).is_some() {
            // Confirma que o equipamento parou de mandar dados.
            match tokio::time::timeout(PROMPT_SETTLE, stream.read(&mut buf)).await {
                Err(_) => {
                    // Pede um prompt novo para a CliSession começar do zero.
                    stream.write_all(newline.as_bytes()).await?;
                    stream.flush().await?;
                    return Ok(());
                }
                Ok(read) => {
                    let n = read?;
                    if n == 0 {
                        return Err(closed());
                    }
                    push_text(&mut text, &mut pending, &buf[..n]);
                    continue;
                }
            }
        }

        let n = stream.read(&mut buf).await?;
        if n == 0 {
            return Err(if sent_password {
                auth_failed()
            } else {
                closed()
            });
        }
        push_text(&mut text, &mut pending, &buf[..n]);
        // Banner enorme sem prompt: guarda só o fim.
        if text.len() > 64 * 1024 {
            let cut = text.len() - 4096;
            let cut = (cut..text.len())
                .find(|&i| text.is_char_boundary(i))
                .unwrap_or(text.len());
            text.drain(..cut);
        }
    }
}

fn closed() -> Error {
    Error::Other("o equipamento fechou a conexão durante o login".to_owned())
}

async fn send<S>(stream: &mut S, value: &str, newline: &str) -> Result<()>
where
    S: AsyncWrite + Unpin,
{
    let mut data = Vec::with_capacity(value.len() + newline.len());
    data.extend_from_slice(value.as_bytes());
    data.extend_from_slice(newline.as_bytes());
    stream.write_all(&data).await?;
    stream.flush().await?;
    Ok(())
}

/// Junta bytes ao texto guardando um caractere UTF-8 cortado no meio.
fn push_text(text: &mut String, pending: &mut Vec<u8>, data: &[u8]) {
    pending.extend_from_slice(data);
    let valid = match std::str::from_utf8(pending) {
        Ok(s) => s.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => pending.len(),
    };
    let chunk: Vec<u8> = pending.drain(..valid).collect();
    text.push_str(&String::from_utf8_lossy(&chunk));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_prompts() {
        assert!(default_username_prompt().is_match("Username: "));
        assert!(default_username_prompt().is_match("login:"));
        assert!(default_password_prompt().is_match("Password: "));
        assert!(!default_password_prompt().is_match("R1>"));
        assert!(default_login_failed().is_match("% Login invalid"));
    }

    #[test]
    fn last_line_after_carriage_return() {
        assert_eq!(last_line("banner\r\n\rUsername: "), "Username: ");
        assert_eq!(strip_ansi("\u{1b}[1mR1>\u{1b}[0m"), "R1>");
    }
}
