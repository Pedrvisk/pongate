//! `CliSession` contra um terminal roteirizado: saída picotada em pedaços
//! de qualquer tamanho, UTF-8 cortado no meio, paginação de vários
//! fabricantes, sequências ANSI, prompt mudando, linhas parecidas com
//! prompt no meio da saída e conexão caindo no meio do comando.

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pongate_core::Error;
use pongate_drivers::{CliSession, Driver, Drivers, Mode};
use proptest::prelude::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

const TIMEOUT: Duration = Duration::from_secs(5);

/// Resposta do equipamento a uma linha recebida.
type Responder = dyn Fn(&str) -> Option<String> + Send + Sync;

struct Terminal {
    greeting: String,
    /// Tamanho dos pedaços em que cada resposta é mandada.
    chunk: usize,
    /// Pausa entre pedaços.
    pause: Duration,
    respond: Arc<Responder>,
}

/// Liga o terminal a um duplex e devolve a ponta do cliente e o log das
/// linhas recebidas.
fn spawn(term: Terminal) -> (DuplexStream, Arc<Mutex<Vec<String>>>) {
    let (client, mut server) = tokio::io::duplex(1024);
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    tokio::spawn(async move {
        let (chunk, pause) = (term.chunk, term.pause);
        if !send(&mut server, term.greeting.clone(), chunk, pause).await {
            return;
        }
        let mut pending = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            let n = match server.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            pending.extend_from_slice(&buf[..n]);
            // Tecla da paginação: um espaço sozinho, sem fim de linha.
            if pending == b" " {
                pending.clear();
                log2.lock().unwrap().push(" ".to_owned());
                match (term.respond)(" ") {
                    Some(reply) => {
                        if !send(&mut server, reply, chunk, pause).await {
                            return;
                        }
                    }
                    None => return,
                }
                continue;
            }
            while let Some(pos) = pending.iter().position(|b| *b == b'\n' || *b == b'\r') {
                let line: Vec<u8> = pending.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line).trim_end().to_owned();
                log2.lock().unwrap().push(line.clone());
                match (term.respond)(&line) {
                    Some(reply) => {
                        if !send(&mut server, reply, chunk, pause).await {
                            return;
                        }
                    }
                    // `None`: o equipamento derruba a conexão.
                    None => return,
                }
            }
        }
    });
    (client, log)
}

async fn send(server: &mut DuplexStream, text: String, chunk: usize, pause: Duration) -> bool {
    for piece in text.as_bytes().chunks(chunk.max(1)) {
        if server.write_all(piece).await.is_err() {
            return false;
        }
        if !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
    }
    true
}

fn driver(name: &str) -> Arc<Driver> {
    Drivers::builtin().unwrap().get(name).unwrap()
}

/// Um Cisco simples: eco do comando, saída e prompt.
fn cisco(outputs: &'static [(&'static str, &'static str)]) -> Arc<Responder> {
    Arc::new(move |line: &str| {
        let out = outputs
            .iter()
            .find(|(c, _)| *c == line)
            .map(|(_, o)| *o)
            .unwrap_or("");
        Some(format!("{line}\r\n{out}R1#"))
    })
}

const SHOW_VERSION: &str = "Cisco IOS XE Software, Version 17.9.4a\r\n\
Model number : C9300-48P\r\n\
Descrição: Ação «teste» 漢字 🚀\r\n\
uptime is 5 days, 3 hours\r\n";

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Qualquer tamanho de pedaço (1 byte corta UTF-8 e o prompt no meio)
    /// dá a mesma saída.
    #[test]
    fn output_is_the_same_for_any_chunk_size(chunk in 1usize..64) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let out = rt.block_on(async move {
            let (stream, _) = spawn(Terminal {
                greeting: "\r\nR1#".to_owned(),
                chunk,
                pause: Duration::ZERO,
                respond: cisco(&[("show version", SHOW_VERSION)]),
            });
            let mut cli = CliSession::new(stream, driver("cisco_ios"));
            cli.init(None, TIMEOUT).await.unwrap();
            cli.command("show version", TIMEOUT, None).await.unwrap()
        });
        let expected = SHOW_VERSION.replace("\r\n", "\n");
        prop_assert_eq!(out, expected.trim_end());
    }
}

#[tokio::test]
async fn slow_trickle_still_works() {
    let (stream, _) = spawn(Terminal {
        greeting: "R1#".to_owned(),
        chunk: 7,
        pause: Duration::from_millis(2),
        respond: cisco(&[("show version", SHOW_VERSION)]),
    });
    let mut cli = CliSession::new(stream, driver("cisco_ios"));
    cli.init(None, TIMEOUT).await.unwrap();
    let out = cli.command("show version", TIMEOUT, None).await.unwrap();
    assert!(out.contains("Ação «teste» 漢字 🚀"), "{out}");
}

#[tokio::test]
async fn pagers_from_several_vendors() {
    // Cada fabricante desenha a paginação de um jeito; o driver genérico
    // com a regex certa precisa limpar todas.
    let cases: [(&str, &str); 3] = [
        // Cisco: backspaces depois do --More--
        (
            " --More-- ",
            "\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}          \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}",
        ),
        // Huawei: volta o cursor e apaga a linha
        ("  ---- More ----", "\u{1b}[42D\u{1b}[K"),
        // Outros: \r e espaços
        ("--More--", "\r        \r"),
    ];
    for (pager, cleanup) in cases {
        let pages = Arc::new(Mutex::new(0));
        let p2 = pages.clone();
        let pager = pager.to_owned();
        let label = format!("{cleanup:?}");
        let cleanup = cleanup.to_owned();
        let respond: Arc<Responder> = Arc::new(move |line: &str| {
            if line == "show run" {
                Some(format!("show run\r\nlinha 1\r\nlinha 2\r\n{pager}"))
            } else if line == " " {
                // continuação da paginação (o driver manda espaço)
                let mut n = p2.lock().unwrap();
                *n += 1;
                if *n == 1 {
                    Some(format!("{cleanup}linha 3\r\nlinha 4\r\n{pager}"))
                } else {
                    Some(format!("{cleanup}linha 5\r\nR1#"))
                }
            } else {
                Some(format!("{line}\r\nR1#"))
            }
        });
        let (stream, _) = spawn(Terminal {
            greeting: "R1#".to_owned(),
            chunk: 5,
            pause: Duration::ZERO,
            respond,
        });
        let mut cli = CliSession::new(stream, driver("cisco_ios"));
        cli.init(None, TIMEOUT).await.unwrap();
        let out = cli.command("show run", TIMEOUT, None).await.unwrap();
        assert_eq!(
            out, "linha 1\nlinha 2\nlinha 3\nlinha 4\nlinha 5",
            "pager {label}"
        );
    }
}

#[tokio::test]
async fn ansi_colors_and_titles_do_not_leak_into_output() {
    let respond: Arc<Responder> = Arc::new(|line: &str| {
        Some(format!(
            "{line}\r\n\u{1b}[1;32mUP\u{1b}[0m   Gi1/0/1\r\n\u{1b}[31mDOWN\u{1b}[0m Gi1/0/2\r\n\u{1b}]0;R1\u{7}\u{1b}(BR1#"
        ))
    });
    let (stream, _) = spawn(Terminal {
        greeting: "\u{1b}[?2004hR1#".to_owned(),
        chunk: 3,
        pause: Duration::ZERO,
        respond,
    });
    let mut cli = CliSession::new(stream, driver("cisco_ios"));
    cli.init(None, TIMEOUT).await.unwrap();
    let out = cli.command("show int status", TIMEOUT, None).await.unwrap();
    assert_eq!(out, "UP   Gi1/0/1\nDOWN Gi1/0/2");
    assert_eq!(cli.prompt(), "R1#");
}

#[tokio::test]
async fn prompt_lookalike_inside_output_is_not_the_end() {
    // A saída tem uma linha "R2#" (outro roteador, num `show run` com
    // banner) e depois continua: não pode cortar ali.
    let respond: Arc<Responder> = Arc::new(|line: &str| {
        if line == "show banner" {
            Some("show banner\r\nantes\r\nR2#".to_owned())
        } else {
            Some(format!("{line}\r\nR1#"))
        }
    });
    let (stream, _) = spawn(Terminal {
        greeting: "R1#".to_owned(),
        chunk: 1024,
        pause: Duration::ZERO,
        respond: respond.clone(),
    });
    let mut cli = CliSession::new(stream, driver("cisco_ios"));
    cli.init(None, TIMEOUT).await.unwrap();
    // "R2#" sem mais dados depois: é aceito como troca de hostname.
    let out = cli.command("show banner", TIMEOUT, None).await.unwrap();
    assert_eq!(out, "antes");
    assert_eq!(cli.prompt(), "R2#");
}

#[tokio::test]
async fn prompt_changes_with_mode_and_hostname() {
    let host = Arc::new(Mutex::new("R1".to_owned()));
    let h2 = host.clone();
    let respond: Arc<Responder> = Arc::new(move |line: &str| {
        let mut host = h2.lock().unwrap();
        let reply = match line {
            "configure terminal" => format!("{line}\r\n{host}(config)#"),
            l if l.starts_with("hostname ") => {
                *host = l["hostname ".len()..].to_owned();
                format!("{line}\r\n{host}(config)#")
            }
            "interface Gi1/0/1" => format!("{line}\r\n{host}(config-if)#"),
            "end" => format!("{line}\r\n{host}#"),
            other => format!("{other}\r\n{host}(config-if)#"),
        };
        Some(reply)
    });
    let (stream, log) = spawn(Terminal {
        greeting: "R1#".to_owned(),
        chunk: 4,
        pause: Duration::ZERO,
        respond,
    });
    let mut cli = CliSession::new(stream, driver("cisco_ios"));
    cli.init(None, TIMEOUT).await.unwrap();
    cli.run_block(
        "hostname EDGE-SP-01\ninterface Gi1/0/1\n description x",
        Mode::Config,
        TIMEOUT,
        None,
    )
    .await
    .unwrap();
    assert_eq!(cli.prompt(), "EDGE-SP-01#");
    let log = log.lock().unwrap();
    assert_eq!(log.last().unwrap(), "end");
}

#[tokio::test]
async fn connection_drop_mid_output_is_an_error_not_a_hang() {
    let respond: Arc<Responder> = Arc::new(|line: &str| {
        if line == "reload" {
            None
        } else {
            Some(format!("{line}\r\nR1#"))
        }
    });
    let (stream, _) = spawn(Terminal {
        greeting: "R1#".to_owned(),
        chunk: 1024,
        pause: Duration::ZERO,
        respond,
    });
    let mut cli = CliSession::new(stream, driver("cisco_ios"));
    cli.init(None, TIMEOUT).await.unwrap();
    let started = std::time::Instant::now();
    let err = cli.command("reload", TIMEOUT, None).await.unwrap_err();
    assert!(
        started.elapsed() < TIMEOUT,
        "esperou o timeout em vez de ver a queda"
    );
    assert!(err.to_string().contains("closed the connection"), "{err}");
}

#[tokio::test]
async fn partial_output_then_silence_times_out() {
    let respond: Arc<Responder> = Arc::new(|line: &str| {
        if line == "show tech" {
            Some("show tech\r\nmetade da saída...".to_owned())
        } else {
            Some(format!("{line}\r\nR1#"))
        }
    });
    let (stream, _) = spawn(Terminal {
        greeting: "R1#".to_owned(),
        chunk: 1024,
        pause: Duration::ZERO,
        respond,
    });
    let mut cli = CliSession::new(stream, driver("cisco_ios"));
    cli.init(None, TIMEOUT).await.unwrap();
    let err = cli
        .command("show tech", Duration::from_millis(200), None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err}");
}

#[tokio::test]
async fn invalid_utf8_bytes_do_not_break_the_session() {
    let respond: Arc<Responder> = Arc::new(|line: &str| Some(format!("{line}\r\nok\r\nR1#")));
    let (client, mut server) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        server.write_all(b"R1#").await.unwrap();
        let mut buf = [0u8; 256];
        loop {
            let n = match server.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            let line = String::from_utf8_lossy(&buf[..n]).trim().to_owned();
            if line == "show raw" {
                // Latin-1 cru (equipamento velho) no meio da saída.
                server
                    .write_all(b"show raw\r\ndescri\xe7\xe3o \xff\xfe fim\r\nR1#")
                    .await
                    .unwrap();
            } else {
                let reply = respond(&line).unwrap();
                server.write_all(reply.as_bytes()).await.unwrap();
            }
        }
    });
    let mut cli = CliSession::new(client, driver("cisco_ios"));
    cli.init(None, TIMEOUT).await.unwrap();
    let out = cli.command("show raw", TIMEOUT, None).await.unwrap();
    assert!(out.starts_with("descri") && out.ends_with("fim"), "{out:?}");
    assert!(out.contains('\u{fffd}'));
    // E a sessão continua funcionando.
    assert_eq!(cli.command("show ok", TIMEOUT, None).await.unwrap(), "ok");
}
