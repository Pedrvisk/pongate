//! Scripts .pg de ponta a ponta: parser + engine + SSH + driver Cisco,
//! contra o servidor SSH falso.

#![cfg(feature = "ssh")]
#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pongate_core::{Credential, CredentialKind, Device, OutputStatus, Secret, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Engine, EngineConfig, EngineError, Event, RunInput};
use pongate_ssh::{HostKeyPolicy, SshConfig};
use pongate_testkit::{FakeSshServer, SshServerOptions};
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
        },
    )
}

fn input(server: &FakeSshServer, vars: Vars) -> RunInput {
    let mut device = Device::new("sw01", "127.0.0.1", "cisco_ios");
    device.ports.insert("ssh".to_owned(), server.port);
    RunInput {
        device,
        credential: Credential {
            name: "lab".to_owned(),
            kind: CredentialKind::Password {
                username: "admin".to_owned(),
                password: Secret::new("cisco"),
                enable: Some(Secret::new("enable123")),
            },
        },
        vars,
    }
}

const SCRIPT: &str = r#"
<vars>
  vlan = 120
  description = CUSTOMER_{{ device.name | upper }}
</vars>

<ssh as="ver">
show version
</ssh>

<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<ssh as="cfg" mode="config">
  vlan {{ vlan }}
   name {{ description }}
</ssh>

<ssh as="vlans">show vlan brief</ssh>

<log>{{ device.name }}: modelo {{ model }}, vlan {{ vars.vlan }}</log>
"#;

#[tokio::test]
async fn full_script_with_variables() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(SCRIPT).unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);

    let report = engine()
        .run(&script, &input(&server, Vars::new()), move |e| {
            sink.lock().unwrap().push(e)
        })
        .await
        .unwrap();

    assert!(report.all_ok());
    assert_eq!(report.blocks.len(), 3);
    assert_eq!(report.vars["model"], json!("WS-C3850-24T"));
    assert_eq!(report.vars["vlan"], json!(120));
    let vlans = report.vars["vlans"]["raw"].as_str().unwrap();
    assert!(vlans.contains("120  CUSTOMER_SW01"), "{vlans}");
    assert_eq!(
        report.vars["ver"]["lines"][0],
        json!("Cisco IOS XE Software, Version 16.12.04")
    );

    let commands = server.commands();
    assert!(commands.contains(&"vlan 120".to_owned()), "{commands:?}");
    assert!(
        commands.contains(&"name CUSTOMER_SW01".to_owned()),
        "{commands:?}"
    );

    let logs: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Log { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(logs, ["sw01: modelo WS-C3850-24T, vlan 120"]);
}

#[tokio::test]
async fn outside_vars_override_script_defaults() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(SCRIPT).unwrap();
    let mut vars = Vars::new();
    vars.insert("vlan".to_owned(), json!(300));
    let report = engine()
        .run(&script, &input(&server, vars), |_| {})
        .await
        .unwrap();
    assert_eq!(report.vars["vlan"], json!(300));
    assert!(server.commands().contains(&"vlan 300".to_owned()));
}

#[tokio::test]
async fn on_error_continue_keeps_going() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(
        r#"
<ssh as="bad" on_error="continue">show bogus</ssh>
<ssh as="clock">show clock</ssh>
"#,
    )
    .unwrap();
    let report = engine()
        .run(&script, &input(&server, Vars::new()), |_| {})
        .await
        .unwrap();
    assert!(!report.all_ok());
    assert_eq!(report.vars["bad"]["status"], json!("failed"));
    assert!(
        report.vars["bad"]["error"]
            .as_str()
            .unwrap()
            .contains("Invalid input")
    );
    assert_eq!(report.vars["clock"]["status"], json!("ok"));
}

#[tokio::test]
async fn failing_block_stops_the_script() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse("<ssh>show bogus</ssh>\n<ssh>show clock</ssh>\n").unwrap();
    let err = engine()
        .run(&script, &input(&server, Vars::new()), |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Block { line: 1, .. }), "{err}");
    assert!(!server.commands().contains(&"show clock".to_owned()));
}

#[tokio::test]
async fn retry_runs_the_block_again() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(r#"<ssh on_error="retry(2)">show bogus</ssh>"#).unwrap();
    let mut failures = Vec::new();
    let err = engine()
        .run(&script, &input(&server, Vars::new()), |e| {
            if let Event::BlockFailed { next, .. } = e {
                failures.push(next);
            }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Block { .. }));
    assert_eq!(failures, ["retry", "retry", "fail"]);
    let tries = server
        .commands()
        .iter()
        .filter(|c| *c == "show bogus")
        .count();
    assert_eq!(tries, 3);
}

#[tokio::test]
async fn unsupported_features_are_rejected_before_connecting() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse(
        "<ssh>show clock</ssh>\n<if cond=\"x\">\n<ssh>show version</ssh>\n</if>\n",
    )
    .unwrap();
    let err = engine()
        .run(&script, &input(&server, Vars::new()), |_| {})
        .await
        .unwrap_err();
    assert!(
        matches!(err, EngineError::Unsupported { line: 2, .. }),
        "{err}"
    );
    assert!(server.commands().is_empty());
}

#[tokio::test]
async fn undefined_variable_is_reported_with_line() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let script = pongate_script::parse("\n\n<ssh>vlan {{ vlna }}</ssh>\n").unwrap();
    let err = engine()
        .run(&script, &input(&server, Vars::new()), |_| {})
        .await
        .unwrap_err();
    assert!(
        matches!(err, EngineError::Template { line: 3, .. }),
        "{err}"
    );
}

#[tokio::test]
async fn reserved_names_are_rejected() {
    let script = pongate_script::parse(r#"<ssh as="device">show clock</ssh>"#).unwrap();
    let err = engine().check(&script).unwrap_err();
    assert!(err.to_string().contains("reservado"), "{err}");
}

#[test]
fn output_status_serializes_as_snake_case() {
    assert_eq!(
        serde_json::to_value(OutputStatus::Failed).unwrap(),
        json!("failed")
    );
}
