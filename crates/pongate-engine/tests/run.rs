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
            ..EngineConfig::default()
        },
    )
}

fn input(server: &FakeSshServer, vars: Vars) -> RunInput {
    let mut device = Device::new("sw01", "127.0.0.1", "cisco_ios");
    device.ports.insert("ssh".to_owned(), server.port);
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
        vars,
        credentials: Default::default(),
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
    assert!(err.to_string().contains("reserved"), "{err}");
}

#[test]
fn output_status_serializes_as_snake_case() {
    assert_eq!(
        serde_json::to_value(OutputStatus::Failed).unwrap(),
        json!("failed")
    );
}

fn wait_messages(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Wait { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

async fn run_script(
    server: &FakeSshServer,
    source: &str,
) -> (Result<pongate_engine::RunReport, EngineError>, Vec<Event>) {
    let script = pongate_script::parse(source).unwrap();
    let mut events = Vec::new();
    let result = engine()
        .run(&script, &input(server, Vars::new()), |e| events.push(e))
        .await;
    (result, events)
}

#[tokio::test]
async fn wait_until_text_after_config() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let (result, events) = run_script(
        &server,
        r#"
<ssh mode="config">
vlan 150
 name AGUARDADA
</ssh>
<wait until="AGUARDADA" timeout="10" interval="0.1" as="w">
  <ssh as="vlans">show vlan brief</ssh>
</wait>
<ssh as="clock">show clock</ssh>
"#,
    )
    .await;
    let report = result.unwrap();
    assert_eq!(report.vars["w"]["matched"], json!(true));
    assert_eq!(report.vars["w"]["attempts"], json!(1));
    assert!(
        report.vars["w"]["raw"]
            .as_str()
            .unwrap()
            .contains("AGUARDADA")
    );
    assert_eq!(report.vars["clock"]["status"], json!("ok"));
    assert!(wait_messages(&events)[0].starts_with("succeeded on attempt 1"));
}

#[tokio::test]
async fn wait_repeats_until_regex_matches_variable() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let (result, events) = run_script(
        &server,
        r#"
<vars>
  n = 0
</vars>
<wait from="n" regex="^3$" timeout="10" interval="0.05" as="w">
  <set var="n" value="{{ n + 1 }}" />
</wait>
"#,
    )
    .await;
    let report = result.unwrap();
    assert_eq!(report.vars["n"], json!(3));
    assert_eq!(report.vars["w"]["attempts"], json!(3));
    let messages = wait_messages(&events);
    assert_eq!(messages.len(), 3, "{messages:?}");
    assert!(
        messages[0].contains("does not yet match /^3$/"),
        "{messages:?}"
    );
}

#[tokio::test]
async fn wait_without_pattern_needs_only_a_reply() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let (result, _) = run_script(
        &server,
        r#"<wait timeout="5"><ssh as="c">show clock</ssh></wait>"#,
    )
    .await;
    assert_eq!(result.unwrap().vars["c"]["status"], json!("ok"));
}

#[tokio::test]
async fn wait_times_out_and_failures_become_retries() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();

    // Bloco com erro dentro do <wait>: não para o script, conta como
    // tentativa, e no fim o tempo esgota.
    let (result, events) = run_script(
        &server,
        r#"<wait timeout="0.5" interval="0.1"><ssh>show bogus</ssh></wait>"#,
    )
    .await;
    let err = result.unwrap_err();
    assert!(
        matches!(err, EngineError::WaitTimeout { line: 1, attempts, .. } if attempts >= 2),
        "{err}"
    );
    assert!(err.to_string().contains("Invalid input"), "{err}");
    let nexts: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::BlockFailed { next, .. } => Some(*next),
            _ => None,
        })
        .collect();
    assert!(nexts.iter().all(|n| *n == "wait"), "{nexts:?}");

    // Com on_error="continue" o script segue e a variável diz que não deu.
    let (result, _) = run_script(
        &server,
        r#"
<wait until="NUNCA" timeout="0.3" interval="0.1" on_error="continue" as="w">
  <ssh>show clock</ssh>
</wait>
<ssh as="depois">show clock</ssh>
"#,
    )
    .await;
    let report = result.unwrap();
    assert_eq!(report.vars["w"]["matched"], json!(false));
    assert!(report.vars["w"]["attempts"].as_u64().unwrap() >= 2);
    assert_eq!(report.vars["depois"]["status"], json!("ok"));
}

#[tokio::test]
async fn wait_seconds_pauses() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let (result, events) = run_script(&server, r#"<wait seconds="0.3"/>"#).await;
    result.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(wait_messages(&events), ["waiting 0.3s"]);
    assert!(
        server.commands().is_empty(),
        "pause does not open a connection"
    );
}

#[tokio::test]
async fn wait_attributes_are_checked_before_connecting() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    for (source, expected) in [
        (
            r#"<wait seconds="1" secs="3"/>"#,
            "does not recognize attribute `secs`",
        ),
        (r#"<wait seconds="-1"/>"#, "invalid seconds=\"-1\""),
        (r#"<wait regex="(" ><ssh>x</ssh></wait>"#, "invalid regex"),
        (
            r#"<wait on_error="retry(2)"><ssh>x</ssh></wait>"#,
            "use fail or continue",
        ),
    ] {
        let (result, _) = run_script(&server, source).await;
        let err = result.unwrap_err().to_string();
        assert!(err.contains(expected), "{source}: {err}");
    }
    assert!(server.commands().is_empty());
}
