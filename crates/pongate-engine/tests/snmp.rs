//! Scripts com `<snmp>` e `<ssh>`: cada protocolo com a sua credencial e a
//! saída de um usada no outro.

#![cfg(all(feature = "ssh", feature = "snmp"))]
#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use pongate_core::{Credential, CredentialKind, Device, Secret, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Engine, EngineConfig, EngineError, RunInput};
use pongate_snmp::SnmpConfig;
use pongate_snmp::ber::Value;
use pongate_ssh::{HostKeyPolicy, SshConfig};
use pongate_testkit::{FakeSnmpAgent, FakeSshServer, SnmpAgentOptions, SshServerOptions};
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
            snmp: SnmpConfig {
                timeout: Duration::from_millis(500),
                retries: 1,
                ..SnmpConfig::default()
            },
            ..EngineConfig::default()
        },
    )
}

fn community(value: &str) -> Credential {
    Credential {
        name: "snmp-rw".to_owned(),
        kind: CredentialKind::SnmpCommunity {
            community: Secret::new(value),
        },
    }
}

fn password() -> Credential {
    Credential {
        name: "noc".to_owned(),
        kind: CredentialKind::Password {
            username: "admin".to_owned(),
            password: Secret::new("cisco"),
            enable: Some(Secret::new("enable123")),
        },
    }
}

fn input(ssh: Option<&FakeSshServer>, agent: &FakeSnmpAgent, snmp: Option<Credential>) -> RunInput {
    let mut device = Device::new("r1", "127.0.0.1", "cisco_ios");
    device.ports.insert("snmp".to_owned(), agent.port);
    if let Some(server) = ssh {
        device.ports.insert("ssh".to_owned(), server.port);
    }
    let mut credentials = BTreeMap::new();
    if let Some(snmp) = snmp {
        credentials.insert("snmp".to_owned(), snmp);
    }
    RunInput {
        backup: false,
        device,
        credential: password(),
        credentials,
        vars: Vars::new(),
    }
}

#[tokio::test]
async fn snmp_feeds_cli_and_cli_feeds_snmp() {
    let ssh = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let agent = FakeSnmpAgent::start(SnmpAgentOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(
        r#"
<snmp as="name">1.3.6.1.2.1.1.5.0</snmp>
<snmp op="walk" as="ifaces">1.3.6.1.2.1.2.2.1.2</snmp>
<ssh mode="config">
  vlan 33
   name {{ name.structured.value }}_{{ ifaces.structured.by_index["3"] | replace("GigabitEthernet", "GI") }}
</ssh>
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />
<snmp op="set">1.3.6.1.2.1.1.6.0 s "{{ model }}"</snmp>
<ssh as="vlans">show vlan brief</ssh>
"#,
    )
    .unwrap();
    let report = engine()
        .run(
            &script,
            &input(Some(&ssh), &agent, Some(community("private"))),
            |_| {},
        )
        .await
        .unwrap();
    assert!(report.all_ok());
    assert_eq!(report.vars["name"]["structured"]["value"], json!("R1"));
    let vlans = report.vars["vlans"]["raw"].as_str().unwrap();
    assert!(vlans.contains("33   R1_GI3"), "{vlans}");
    assert_eq!(
        agent.get("1.3.6.1.2.1.1.6.0"),
        Some(Value::OctetString(b"WS-C3850-24T".to_vec()))
    );
}

#[tokio::test]
async fn snmp_without_snmp_credential_fails_clearly() {
    let agent = FakeSnmpAgent::start(SnmpAgentOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse("<snmp>1.3.6.1.2.1.1.5.0</snmp>").unwrap();
    let err = engine()
        .run(&script, &input(None, &agent, None), |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Block { line: 1, .. }), "{err}");
    assert!(err.to_string().contains("credential-for snmp"), "{err}");
}
