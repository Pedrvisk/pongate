//! Sessão de CLI contra o Cisco falso, sem SSH no meio.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::time::Duration;

use pongate_core::{Error, Secret};
use pongate_drivers::{CliSession, Drivers, Mode};
use pongate_testkit::{CiscoOptions, duplex_cisco};
use regex::Regex;

const TIMEOUT: Duration = Duration::from_secs(5);

async fn session(
    opts: CiscoOptions,
) -> (
    CliSession<tokio::io::DuplexStream>,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    let driver = Drivers::builtin().unwrap().get("cisco_ios").unwrap();
    let (stream, log) = duplex_cisco(opts);
    (CliSession::new(stream, driver), log)
}

#[tokio::test]
async fn init_enters_enable_and_disables_paging() {
    let (mut cli, log) = session(CiscoOptions::default()).await;
    cli.init(Some(&Secret::new("enable123")), TIMEOUT)
        .await
        .unwrap();
    assert_eq!(cli.prompt(), "R1#");
    let log = log.lock().unwrap().clone();
    assert_eq!(log, ["enable", "terminal length 0", "terminal width 511"]);
}

#[tokio::test]
async fn wrong_enable_secret_fails() {
    let (mut cli, _) = session(CiscoOptions::default()).await;
    let err = cli
        .init(Some(&Secret::new("errada")), TIMEOUT)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Device(ref m) if m.contains("enable")),
        "{err}"
    );
}

#[tokio::test]
async fn command_output_has_no_echo_or_prompt() {
    let (mut cli, _) = session(CiscoOptions::default()).await;
    cli.init(None, TIMEOUT).await.unwrap();
    let out = cli.command("show clock", TIMEOUT, None).await.unwrap();
    assert_eq!(out, "*12:00:00.000 UTC Sun Dec 20 2026");
    assert_eq!(cli.prompt(), "R1>");
}

#[tokio::test]
async fn pagination_is_answered_automatically() {
    let opts = CiscoOptions {
        start_privileged: true,
        honor_terminal_length: false,
        ..CiscoOptions::default()
    };
    let (mut cli, _) = session(opts).await;
    cli.init(None, TIMEOUT).await.unwrap();
    let out = cli
        .command("show running-config", TIMEOUT, None)
        .await
        .unwrap();
    assert!(!out.contains("More"), "{out}");
    assert!(out.starts_with("Building configuration..."), "{out}");
    assert!(out.ends_with("end"), "{out}");
    assert_eq!(out.matches("interface GigabitEthernet1/0/").count(), 24);
    // Nenhuma linha some ou fica com sobra do --More-- apagado.
    for port in 1..=24 {
        let line = format!("interface GigabitEthernet1/0/{port}");
        assert!(out.lines().any(|l| l == line), "falta {line}:\n{out}");
    }
}

#[tokio::test]
async fn invalid_command_is_a_device_error() {
    let (mut cli, _) = session(CiscoOptions::default()).await;
    cli.init(None, TIMEOUT).await.unwrap();
    let err = cli.command("show bogus", TIMEOUT, None).await.unwrap_err();
    assert!(
        matches!(err, Error::Device(ref m) if m == "show bogus: % Invalid input detected at '^' marker."),
        "{err}"
    );
    // A sessão continua utilizável depois do erro.
    assert!(cli.command("show clock", TIMEOUT, None).await.is_ok());
}

#[tokio::test]
async fn config_block_enters_and_leaves_config_mode() {
    let (mut cli, log) = session(CiscoOptions::default()).await;
    cli.init(Some(&Secret::new("enable123")), TIMEOUT)
        .await
        .unwrap();
    cli.run_block("vlan 120\n name CLIENTE_X", Mode::Config, TIMEOUT, None)
        .await
        .unwrap();
    assert_eq!(cli.prompt(), "R1#");
    let vlans = cli.command("show vlan brief", TIMEOUT, None).await.unwrap();
    assert!(vlans.contains("120  CLIENTE_X"), "{vlans}");
    let log = log.lock().unwrap().clone();
    assert!(log.ends_with(&[
        "configure terminal".into(),
        "vlan 120".into(),
        "name CLIENTE_X".into(),
        "end".into(),
        "show vlan brief".into(),
    ]));
}

#[tokio::test]
async fn config_error_still_leaves_config_mode() {
    let (mut cli, _) = session(CiscoOptions::default()).await;
    cli.init(Some(&Secret::new("enable123")), TIMEOUT)
        .await
        .unwrap();
    let err = cli
        .run_block("vlan 9999\nvlan 10", Mode::Config, TIMEOUT, None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Device(_)), "{err}");
    assert_eq!(cli.prompt(), "R1#");
}

#[tokio::test]
async fn hostname_change_is_followed() {
    let (mut cli, _) = session(CiscoOptions::default()).await;
    cli.init(Some(&Secret::new("enable123")), TIMEOUT)
        .await
        .unwrap();
    cli.run_block("hostname CORE-01", Mode::Config, TIMEOUT, None)
        .await
        .unwrap();
    assert_eq!(cli.prompt(), "CORE-01#");
    assert!(cli.command("show clock", TIMEOUT, None).await.is_ok());
}

#[tokio::test]
async fn expect_stops_on_custom_prompt() {
    let (mut cli, _) = session(CiscoOptions::default()).await;
    cli.init(None, TIMEOUT).await.unwrap();
    let re = Regex::new(r"Password:\s*$").unwrap();
    let out = cli.command("enable", TIMEOUT, Some(&re)).await.unwrap();
    assert_eq!(out, "");
    // A senha não tem eco: a saída fica vazia e o prompt já é o de enable.
    let out = cli.command("enable123", TIMEOUT, None).await.unwrap();
    assert_eq!(out, "");
    assert_eq!(cli.prompt(), "R1#");
}

#[tokio::test]
async fn timeout_when_prompt_never_comes() {
    let (mut cli, _) = session(CiscoOptions::default()).await;
    cli.init(None, TIMEOUT).await.unwrap();
    // `enable` fica esperando a senha: sem o prompt, estoura o tempo.
    let err = cli
        .command("enable", Duration::from_millis(300), None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err}");
}
