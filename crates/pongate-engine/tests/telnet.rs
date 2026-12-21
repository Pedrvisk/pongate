//! Scripts com `<telnet>` e `<ssh>` no mesmo equipamento: a saída de um
//! protocolo vira variável usada no outro.

#![cfg(all(feature = "ssh", feature = "telnet"))]
#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::sync::Arc;
use std::time::Duration;

use pongate_core::{Credential, CredentialKind, Device, Secret, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Engine, EngineConfig, RunInput};
use pongate_ssh::{HostKeyPolicy, SshConfig};
use pongate_telnet::TelnetConfig;
use pongate_testkit::{FakeSshServer, FakeTelnetServer, SshServerOptions, TelnetServerOptions};
use serde_json::json;

fn engine() -> Engine {
    Engine::new(
        Arc::new(Drivers::builtin().unwrap()),
        EngineConfig {
            ssh: SshConfig {
                connect_timeout: Duration::from_secs(10),
                command_timeout: Duration::from_secs(10),
                host_key: HostKeyPolicy::AcceptAny,
            },
            telnet: TelnetConfig {
                connect_timeout: Duration::from_secs(10),
                command_timeout: Duration::from_secs(10),
                ..TelnetConfig::default()
            },
            ..EngineConfig::default()
        },
    )
}

fn input(ssh_port: Option<u16>, telnet_port: u16) -> RunInput {
    let mut device = Device::new("sw01", "127.0.0.1", "cisco_ios");
    device.ports.insert("telnet".to_owned(), telnet_port);
    if let Some(port) = ssh_port {
        device.ports.insert("ssh".to_owned(), port);
    }
    RunInput {
        backup: false,
        device,
        credential: Credential {
            name: "lab".to_owned(),
            kind: CredentialKind::Password {
                username: "admin".to_owned(),
                password: Secret::new("cisco"),
                enable: Some(Secret::new("enable123")),
            },
        },
        vars: Vars::new(),
        credentials: Default::default(),
    }
}

#[tokio::test]
async fn telnet_script_with_config_and_variables() {
    let telnet = FakeTelnetServer::start(TelnetServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(
        r#"
<vars>
  vlan = 450
</vars>
<telnet as="cfg" mode="config">
  vlan {{ vlan }}
   name VIA_TELNET
</telnet>
<telnet as="vlans">show vlan brief</telnet>
<set var="name" from="vlans" regex="450\s+(\S+)" />
"#,
    )
    .unwrap();
    let report = engine()
        .run(&script, &input(None, telnet.port), |_| {})
        .await
        .unwrap();
    assert!(report.all_ok());
    assert_eq!(report.vars["name"], json!("VIA_TELNET"));
    assert!(telnet.commands().contains(&"vlan 450".to_owned()));
}

#[tokio::test]
async fn ssh_output_feeds_telnet_block() {
    let ssh = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let telnet = FakeTelnetServer::start(TelnetServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(
        r#"
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />
<telnet mode="config">
  vlan 77
   name {{ model | replace("-", "_") }}
</telnet>
<telnet as="vlans">show vlan brief</telnet>
"#,
    )
    .unwrap();
    let report = engine()
        .run(&script, &input(Some(ssh.port), telnet.port), |_| {})
        .await
        .unwrap();
    let vlans = report.vars["vlans"]["raw"].as_str().unwrap();
    assert!(vlans.contains("77   WS_C3850_24T"), "{vlans}");
    assert!(ssh.commands().contains(&"show version".to_owned()));
    assert!(telnet.commands().contains(&"name WS_C3850_24T".to_owned()));
}
