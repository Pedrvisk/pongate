//! Transporte SSH de ponta a ponta contra o servidor SSH falso.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use pongate_core::{
    BlockRequest, Credential, CredentialKind, Error, Secret, Target, Transport, Vars,
};
use pongate_drivers::Drivers;
use pongate_ssh::{HostKeyPolicy, SshConfig, SshTransport};
use pongate_testkit::{CiscoOptions, FakeSshServer, SshServerOptions, client_key};
use russh::keys::HashAlg;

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

fn target(server: &FakeSshServer, platform: &str) -> Target {
    Target {
        host: "127.0.0.1".to_owned(),
        port: server.port,
        platform: platform.to_owned(),
    }
}

fn transport(policy: HostKeyPolicy) -> SshTransport {
    let config = SshConfig {
        connect_timeout: Duration::from_secs(10),
        command_timeout: Duration::from_secs(10),
        host_key: policy,
    };
    SshTransport::new(config, Arc::new(Drivers::builtin().unwrap()))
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

fn temp_known_hosts(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "pongate-known-hosts-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&path);
    path
}

#[tokio::test]
async fn show_version_over_ssh() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let mut ssh = transport(HostKeyPolicy::AcceptAny);
    ssh.connect(
        &target(&server, "cisco_ios"),
        &password("admin", "cisco", None),
    )
    .await
    .unwrap();

    let out = ssh
        .execute(&block("show version", &[]), &Vars::new())
        .await
        .unwrap();
    assert!(out.raw.starts_with("Cisco IOS XE Software"), "{}", out.raw);
    assert!(
        out.raw
            .contains("Model number                    : WS-C3850-24T")
    );
    assert!(!out.raw.contains("R1>"));
    ssh.close().await.unwrap();

    let commands = server.commands();
    assert_eq!(
        commands[..3],
        ["terminal length 0", "terminal width 511", "show version"]
    );
}

#[tokio::test]
async fn keyboard_interactive_login() {
    let server = FakeSshServer::start(SshServerOptions {
        keyboard_interactive_only: true,
        ..SshServerOptions::default()
    })
    .await
    .unwrap();
    let mut ssh = transport(HostKeyPolicy::AcceptAny);
    ssh.connect(
        &target(&server, "cisco_ios"),
        &password("admin", "cisco", None),
    )
    .await
    .unwrap();
    assert!(ssh.is_connected());
}

#[tokio::test]
async fn wrong_password_is_auth_error() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let mut ssh = transport(HostKeyPolicy::AcceptAny);
    let err = ssh
        .connect(
            &target(&server, "cisco_ios"),
            &password("admin", "errada", None),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Auth { .. }), "{err}");
    // A senha nunca aparece na mensagem.
    assert!(!err.to_string().contains("errada"));
}

#[tokio::test]
async fn private_key_login() {
    let (pem, public) = client_key();
    let server = FakeSshServer::start(SshServerOptions {
        authorized_key: Some(public),
        ..SshServerOptions::default()
    })
    .await
    .unwrap();
    let credential = Credential {
        name: "chave".to_owned(),
        kind: CredentialKind::Key {
            username: "admin".to_owned(),
            private_key: Secret::new(pem),
            passphrase: None,
        },
    };
    let mut ssh = transport(HostKeyPolicy::AcceptAny);
    ssh.connect(&target(&server, "cisco_ios"), &credential)
        .await
        .unwrap();
    let out = ssh
        .execute(&block("show clock", &[]), &Vars::new())
        .await
        .unwrap();
    assert_eq!(out.raw, "*12:00:00.000 UTC Sun Dec 20 2026");
}

#[tokio::test]
async fn enable_config_mode_and_errors() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let mut ssh = transport(HostKeyPolicy::AcceptAny);
    ssh.connect(
        &target(&server, "cisco_ios"),
        &password("admin", "cisco", Some("enable123")),
    )
    .await
    .unwrap();

    ssh.execute(
        &block("vlan 120\n name CLIENTE_X", &[("mode", "config")]),
        &Vars::new(),
    )
    .await
    .unwrap();
    let vlans = ssh
        .execute(&block("show vlan brief", &[]), &Vars::new())
        .await
        .unwrap();
    assert!(vlans.raw.contains("120  CLIENTE_X"), "{}", vlans.raw);

    let err = ssh
        .execute(&block("show nada", &[]), &Vars::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Device(_)), "{err}");
    // Erro do equipamento não derruba a sessão.
    assert!(ssh.is_connected());
}

#[tokio::test]
async fn pagination_over_ssh() {
    let server = FakeSshServer::start(SshServerOptions {
        cisco: CiscoOptions {
            start_privileged: true,
            honor_terminal_length: false,
            ..CiscoOptions::default()
        },
        ..SshServerOptions::default()
    })
    .await
    .unwrap();
    let mut ssh = transport(HostKeyPolicy::AcceptAny);
    ssh.connect(
        &target(&server, "cisco_ios"),
        &password("admin", "cisco", None),
    )
    .await
    .unwrap();
    let out = ssh
        .execute(&block("show running-config", &[]), &Vars::new())
        .await
        .unwrap();
    assert!(!out.raw.contains("More"));
    assert!(out.raw.ends_with("end"));
    assert_eq!(out.raw.matches("interface GigabitEthernet").count(), 24);
}

#[tokio::test]
async fn block_timeout_attribute() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let mut ssh = transport(HostKeyPolicy::AcceptAny);
    ssh.connect(
        &target(&server, "cisco_ios"),
        &password("admin", "cisco", None),
    )
    .await
    .unwrap();
    // `enable` fica parado em "Password:", que não é prompt.
    let err = ssh
        .execute(&block("enable", &[("timeout", "300ms")]), &Vars::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err}");
    assert!(
        !ssh.is_connected(),
        "sessão em estado desconhecido é descartada"
    );
}

#[tokio::test]
async fn unknown_platform() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let mut ssh = transport(HostKeyPolicy::AcceptAny);
    let err = ssh
        .connect(
            &target(&server, "nokia_sros"),
            &password("admin", "cisco", None),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("plataforma desconhecida"), "{err}");
}

#[tokio::test]
async fn fingerprint_policy() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let good = server.host_key.fingerprint(HashAlg::Sha256).to_string();

    let mut ssh = transport(HostKeyPolicy::Fingerprint(good));
    ssh.connect(
        &target(&server, "cisco_ios"),
        &password("admin", "cisco", None),
    )
    .await
    .unwrap();

    let mut ssh = transport(HostKeyPolicy::Fingerprint("SHA256:outra".to_owned()));
    let err = ssh
        .connect(
            &target(&server, "cisco_ios"),
            &password("admin", "cisco", None),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("fingerprint"), "{err}");
}

#[tokio::test]
async fn known_hosts_accept_new_then_strict() {
    let path = temp_known_hosts("accept-new");
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let creds = password("admin", "cisco", None);

    // Strict com known_hosts vazio recusa.
    let mut ssh = transport(HostKeyPolicy::Strict {
        known_hosts: Some(path.clone()),
    });
    let err = ssh
        .connect(&target(&server, "cisco_ios"), &creds)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("host desconhecido"), "{err}");

    // accept-new grava a chave...
    let mut ssh = transport(HostKeyPolicy::AcceptNew {
        known_hosts: Some(path.clone()),
    });
    ssh.connect(&target(&server, "cisco_ios"), &creds)
        .await
        .unwrap();

    // ...e depois o Strict aceita.
    let mut ssh = transport(HostKeyPolicy::Strict {
        known_hosts: Some(path.clone()),
    });
    ssh.connect(&target(&server, "cisco_ios"), &creds)
        .await
        .unwrap();

    // Outro servidor na mesma porta com chave diferente seria recusado:
    // simulamos trocando a porta gravada pela do servidor novo.
    let other = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    let rewritten = saved.replace(
        &format!("[127.0.0.1]:{}", server.port),
        &format!("[127.0.0.1]:{}", other.port),
    );
    std::fs::write(&path, rewritten).unwrap();
    let mut ssh = transport(HostKeyPolicy::AcceptNew {
        known_hosts: Some(path.clone()),
    });
    let err = ssh
        .connect(&target(&other, "cisco_ios"), &creds)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("MUDOU"), "{err}");
    let _ = std::fs::remove_file(&path);
}
