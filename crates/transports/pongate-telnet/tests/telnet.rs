//! Transporte Telnet de ponta a ponta contra o servidor Telnet falso.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use pongate_core::{
    BlockRequest, Credential, CredentialKind, Error, Secret, Target, Transport, Vars,
};
use pongate_drivers::Drivers;
use pongate_telnet::{TelnetConfig, TelnetTransport};
use pongate_testkit::{CiscoOptions, FakeTelnetServer, Negotiated, TelnetServerOptions};

fn password(user: &str, pass: &str, enable: Option<&str>) -> Credential {
    Credential {
        name: "lab".to_owned(),
        kind: CredentialKind::Password {
            username: user.to_owned(),
            password: Secret::new(pass),
            enable: enable.map(Secret::new),
        },
    }
}

fn target(server: &FakeTelnetServer, platform: &str) -> Target {
    Target {
        host: "127.0.0.1".to_owned(),
        port: server.port,
        platform: platform.to_owned(),
    }
}

fn transport() -> TelnetTransport {
    let config = TelnetConfig {
        connect_timeout: Duration::from_secs(10),
        command_timeout: Duration::from_secs(10),
        ..TelnetConfig::default()
    };
    TelnetTransport::new(config, Arc::new(Drivers::builtin().unwrap()))
}

fn block(body: &str, attrs: &[(&str, &str)]) -> BlockRequest {
    BlockRequest {
        body: body.to_owned(),
        attrs: attrs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<BTreeMap<_, _>>(),
    }
}

async fn server(opts: TelnetServerOptions) -> FakeTelnetServer {
    FakeTelnetServer::start(opts).await.unwrap()
}

#[tokio::test]
async fn login_and_show_version() {
    let server = server(TelnetServerOptions::default()).await;
    let mut telnet = transport();
    telnet
        .connect(
            &target(&server, "cisco_ios"),
            &password("admin", "cisco", None),
        )
        .await
        .unwrap();
    assert!(telnet.is_connected());

    let out = telnet
        .execute(&block("show version", &[]), &Vars::new())
        .await
        .unwrap();
    assert!(out.raw.contains("Cisco IOS Software"), "{}", out.raw);
    assert!(!out.raw.contains("show version"));
    assert!(!out.raw.contains("R1>"));
    telnet.close().await.unwrap();

    // Negociou tipo de terminal e tamanho da janela.
    assert_eq!(
        server.negotiated(),
        Negotiated {
            terminal_type: Some("VT100".to_owned()),
            window: Some((200, 24)),
        }
    );
    // A senha e o usuário nunca aparecem como comando.
    let commands = server.commands();
    assert!(commands.contains(&"terminal length 0".to_owned()));
    assert!(!commands.iter().any(|c| c.contains("cisco") || c == "admin"));
}

#[tokio::test]
async fn wrong_password_is_auth_error() {
    let server = server(TelnetServerOptions::default()).await;
    let mut telnet = transport();
    let err = telnet
        .connect(
            &target(&server, "cisco_ios"),
            &password("admin", "errada", None),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Auth { .. }), "{err}");
    assert!(!telnet.is_connected());
}

#[tokio::test]
async fn password_only_login_with_enable_and_config() {
    let server = server(TelnetServerOptions {
        username: None,
        ..TelnetServerOptions::default()
    })
    .await;
    let mut telnet = transport();
    telnet
        .connect(
            &target(&server, "cisco_ios"),
            &password("ignorado", "cisco", Some("enable123")),
        )
        .await
        .unwrap();

    telnet
        .execute(
            &block("vlan 300\n name TELNET", &[("mode", "config")]),
            &Vars::new(),
        )
        .await
        .unwrap();
    let out = telnet
        .execute(&block("show vlan brief", &[]), &Vars::new())
        .await
        .unwrap();
    assert!(out.raw.contains("300  TELNET"), "{}", out.raw);
    telnet.close().await.unwrap();
}

#[tokio::test]
async fn no_login_and_paging() {
    let server = server(TelnetServerOptions {
        password: None,
        cisco: CiscoOptions {
            start_privileged: true,
            honor_terminal_length: false,
            ..CiscoOptions::default()
        },
        ..TelnetServerOptions::default()
    })
    .await;
    let mut telnet = transport();
    telnet
        .connect(
            &target(&server, "cisco_ios"),
            &password("admin", "cisco", None),
        )
        .await
        .unwrap();
    let out = telnet
        .execute(&block("show running-config", &[]), &Vars::new())
        .await
        .unwrap();
    assert!(out.raw.contains("hostname R1"), "{}", out.raw);
    assert!(out.raw.trim_end().ends_with("end"), "{}", out.raw);
    assert!(!out.raw.contains("More"));
}

#[tokio::test]
async fn device_error_keeps_session() {
    let server = server(TelnetServerOptions::default()).await;
    let mut telnet = transport();
    telnet
        .connect(
            &target(&server, "cisco_ios"),
            &password("admin", "cisco", None),
        )
        .await
        .unwrap();
    let err = telnet
        .execute(&block("show nada", &[]), &Vars::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Device(_)), "{err}");
    assert!(telnet.is_connected());
    let out = telnet
        .execute(&block("show clock", &[]), &Vars::new())
        .await
        .unwrap();
    assert!(out.raw.contains("2026"));
}

#[tokio::test]
async fn key_credential_is_refused() {
    let server = server(TelnetServerOptions::default()).await;
    let mut telnet = transport();
    let credential = Credential {
        name: "chave".to_owned(),
        kind: CredentialKind::Key {
            username: "admin".to_owned(),
            private_key: Secret::new("x"),
            passphrase: None,
        },
    };
    let err = telnet
        .connect(&target(&server, "cisco_ios"), &credential)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
}

#[tokio::test]
async fn connection_refused() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut telnet = transport();
    let err = telnet
        .connect(
            &Target {
                host: "127.0.0.1".to_owned(),
                port,
                platform: "cisco_ios".to_owned(),
            },
            &password("admin", "cisco", None),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Connect { .. }), "{err}");
}
