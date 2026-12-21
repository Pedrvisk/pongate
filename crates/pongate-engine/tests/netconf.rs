//! Scripts com `<netconf>` e `<ssh>`: saída estruturada do NETCONF usada na
//! CLI e saída da CLI usada no NETCONF.

#![cfg(all(feature = "ssh", feature = "netconf"))]
#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::sync::Arc;
use std::time::Duration;

use pongate_core::{Credential, CredentialKind, Device, OutputStatus, Secret, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Engine, EngineConfig, EngineError, RunInput};
use pongate_netconf::NetconfConfig;
use pongate_ssh::{HostKeyPolicy, SshConfig};
use pongate_testkit::{FakeSshServer, SshServerOptions};
use serde_json::json;

fn engine() -> Engine {
    let ssh = SshConfig {
        connect_timeout: Duration::from_secs(10),
        command_timeout: Duration::from_secs(10),
        host_key: HostKeyPolicy::AcceptAny,
    };
    Engine::new(
        Arc::new(Drivers::builtin().unwrap()),
        EngineConfig {
            ssh: ssh.clone(),
            netconf: NetconfConfig {
                ssh,
                rpc_timeout: Duration::from_secs(10),
            },
            ..EngineConfig::default()
        },
    )
}

fn input(server: &FakeSshServer) -> RunInput {
    let mut device = Device::new("r1", "127.0.0.1", "cisco_ios");
    device.ports.insert("ssh".to_owned(), server.port);
    device.ports.insert("netconf".to_owned(), server.port);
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
async fn cli_output_feeds_netconf_and_back() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(
        r#"
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<netconf op="edit-config" target="candidate">
  <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
    <interface>
      <name>GigabitEthernet9</name>
      <description>{{ model | escape }}</description>
    </interface>
  </interfaces>
</netconf>
<netconf op="commit" as="commit" />

<netconf op="get-config" as="cfg">
  <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces"/>
</netconf>
<set var="hostname" from="cfg.structured.system.hostname" />

<ssh mode="config">
  vlan 90
   name {{ cfg.structured.interfaces.interface[0].description | upper }}
</ssh>
<ssh as="vlans">show vlan brief</ssh>
"#,
    )
    .unwrap();
    let report = engine()
        .run(&script, &input(&server), |_| {})
        .await
        .unwrap();
    assert!(report.all_ok());
    assert_eq!(report.vars["commit"]["structured"], json!({ "ok": true }));
    assert_eq!(report.vars["hostname"], json!("R1"));
    let ifaces = report.vars["cfg"]["structured"]["interfaces"]["interface"]
        .as_array()
        .unwrap();
    assert!(
        ifaces
            .iter()
            .any(|i| i["name"] == "GigabitEthernet9" && i["description"] == "WS-C3850-24T")
    );
    let vlans = report.vars["vlans"]["raw"].as_str().unwrap();
    assert!(vlans.contains("90   UPLINK"), "{vlans}");
    assert_eq!(
        server.netconf_rpcs(),
        ["edit-config", "commit", "get-config", "close-session"]
    );
}

#[tokio::test]
async fn rpc_error_with_continue_and_fail() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(
        r#"
<netconf op="edit-config" as="bad" on_error="continue"><invalid/></netconf>
<netconf op="get" as="state" />
<netconf as="boom"><reboot/></netconf>
"#,
    )
    .unwrap();
    let err = engine()
        .run(&script, &input(&server), |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Block { line: 4, .. }), "{err}");

    let script = pongate_script::parse(
        r#"<netconf op="edit-config" as="bad" on_error="continue"><invalid/></netconf>"#,
    )
    .unwrap();
    let report = engine()
        .run(&script, &input(&server), |_| {})
        .await
        .unwrap();
    assert_eq!(report.blocks[0].output.status, OutputStatus::Failed);
    assert!(
        report.vars["bad"]["error"]
            .as_str()
            .unwrap()
            .contains("invalid-value")
    );
}
