//! `<transaction>`: desfazer em ordem reversa, `<verify>`, NETCONF na
//! candidate com `commit confirmed`, backup e restauração.

#![allow(clippy::unwrap_used, clippy::expect_used)] // helpers de teste fora de #[test]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pongate_core::{Credential, CredentialKind, Device, Secret, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Engine, EngineConfig, EngineError, Event, RunInput, RunReport};
use pongate_testkit::{Call, MockLog, MockProtocol, Reply};

type Log = Arc<Mutex<MockLog>>;

/// Transporte que falha nos blocos com "falha" no corpo.
fn cli(log: &Log) -> MockProtocol {
    MockProtocol::new("ssh", log.clone(), |c: &Call| {
        if c.body.contains("falha") {
            Reply::Device(format!("% Invalid input: {}", c.body))
        } else {
            Reply::ok(format!("ok: {}", c.body))
        }
    })
}

fn engine(protocols: &[MockProtocol]) -> Engine {
    let mut engine = Engine::new(
        Arc::new(Drivers::builtin().unwrap()),
        EngineConfig::default(),
    );
    for p in protocols {
        let p = p.clone();
        let tag = p.session().name().to_owned();
        engine.register_transport(tag, Arc::new(move || p.session()));
    }
    engine
}

fn input() -> RunInput {
    RunInput {
        device: Device::new("sw01", "10.0.0.1", "cisco_ios"),
        credential: Credential {
            name: "lab".to_owned(),
            kind: CredentialKind::Password {
                username: "admin".to_owned(),
                password: Secret::new("cisco"),
                enable: Some(Secret::new("enable123")),
            },
        },
        credentials: BTreeMap::new(),
        vars: Vars::new(),
        backup: false,
    }
}

async fn run(engine: &Engine, source: &str) -> (Result<RunReport, EngineError>, Vec<Event>) {
    let script = pongate_script::parse(source).unwrap();
    let mut events = Vec::new();
    let result = engine.run(&script, &input(), |e| events.push(e)).await;
    (result, events)
}

fn bodies(log: &Log) -> Vec<String> {
    log.lock().unwrap().bodies()
}

fn tx_messages(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Transaction { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn failed_step_undoes_the_previous_ones_in_reverse() {
    let log = Log::default();
    let engine = engine(&[cli(&log)]);
    let (result, events) = run(
        &engine,
        r#"
<ssh>antes</ssh>
<transaction>
  <ssh mode="config">vlan 120</ssh>
  <rollback><ssh mode="config">no vlan 120</ssh></rollback>

  <ssh mode="config">interface Gi1/0/1</ssh>
  <rollback><ssh mode="config">default interface Gi1/0/1</ssh></rollback>

  <ssh>sem desfazer</ssh>
  <ssh mode="config">falha aqui</ssh>
  <rollback><ssh>nunca roda</ssh></rollback>
</transaction>
<ssh>depois</ssh>
"#,
    )
    .await;
    let err = result.unwrap_err();
    assert_eq!(err.rolled_back(), Some(true), "{err}");
    assert!(err.to_string().contains("falha aqui"), "{err}");
    assert!(err.to_string().contains("rolled back"), "{err}");
    assert_eq!(
        bodies(&log),
        [
            "antes",
            "vlan 120",
            "interface Gi1/0/1",
            "sem desfazer",
            "falha aqui",
            "default interface Gi1/0/1",
            "no vlan 120",
        ]
    );
    let messages = tx_messages(&events);
    assert_eq!(
        messages.first().map(String::as_str),
        Some("transaction started")
    );
    assert_eq!(
        messages.last().map(String::as_str),
        Some("transaction rolled back")
    );
    assert_eq!(
        messages
            .iter()
            .filter(|m| *m == "running <rollback>")
            .count(),
        2
    );
    log.lock().unwrap().assert_clean();
}

#[tokio::test]
async fn success_runs_verify_and_no_rollback() {
    let log = Log::default();
    let engine = engine(&[cli(&log)]);
    let (result, events) = run(
        &engine,
        r#"
<transaction>
  <ssh mode="config">vlan 120</ssh>
  <rollback><ssh mode="config">no vlan 120</ssh></rollback>
  <verify>
    <ssh as="check">show vlan 120</ssh>
  </verify>
</transaction>
"#,
    )
    .await;
    let report = result.unwrap();
    assert!(report.all_ok());
    assert_eq!(bodies(&log), ["vlan 120", "show vlan 120"]);
    assert!(tx_messages(&events).contains(&"transaction committed".to_owned()));
}

#[tokio::test]
async fn failed_verify_undoes_the_changes() {
    let log = Log::default();
    let engine = engine(&[cli(&log)]);
    let (result, _) = run(
        &engine,
        r#"
<transaction>
  <ssh mode="config">vlan 120</ssh>
  <rollback><ssh mode="config">no vlan 120</ssh></rollback>
  <verify>
    <ssh>show falha</ssh>
  </verify>
</transaction>
"#,
    )
    .await;
    assert_eq!(result.unwrap_err().rolled_back(), Some(true));
    assert_eq!(bodies(&log), ["vlan 120", "show falha", "no vlan 120"]);
}

#[tokio::test]
async fn continued_failure_registers_no_rollback() {
    let log = Log::default();
    let engine = engine(&[cli(&log)]);
    let (result, _) = run(
        &engine,
        r#"
<transaction>
  <ssh mode="config" on_error="continue">falha aceita</ssh>
  <rollback><ssh>desfaz o que falhou</ssh></rollback>
  <ssh mode="config">vlan 5</ssh>
  <rollback><ssh>no vlan 5</ssh></rollback>
  <ssh>falha de verdade</ssh>
</transaction>
"#,
    )
    .await;
    assert_eq!(result.unwrap_err().rolled_back(), Some(true));
    assert_eq!(
        bodies(&log),
        ["falha aceita", "vlan 5", "falha de verdade", "no vlan 5"]
    );
}

#[tokio::test]
async fn rollback_failure_is_reported_and_the_rest_still_runs() {
    let log = Log::default();
    let engine = engine(&[cli(&log)]);
    let (result, events) = run(
        &engine,
        r#"
<transaction>
  <ssh>a</ssh>
  <rollback><ssh>desfaz a</ssh></rollback>
  <ssh>b</ssh>
  <rollback><ssh>desfaz b com falha</ssh></rollback>
  <ssh>c falha</ssh>
</transaction>
"#,
    )
    .await;
    let err = result.unwrap_err();
    assert_eq!(err.rolled_back(), Some(false));
    assert!(err.to_string().contains("with failures"), "{err}");
    assert_eq!(
        bodies(&log),
        ["a", "b", "c falha", "desfaz b com falha", "desfaz a"]
    );
    assert_eq!(
        tx_messages(&events).last().map(String::as_str),
        Some("transaction rolled back with failures")
    );
}

#[tokio::test]
async fn transaction_rules_are_checked_before_connecting() {
    let log = Log::default();
    let engine = engine(&[cli(&log)]);
    for (source, expected) in [
        (
            "<wait timeout=\"5\"><transaction><ssh>a</ssh></transaction></wait>",
            "<transaction> inside <wait>",
        ),
        (
            "<transaction confirm_timeout=\"0\"><ssh>a</ssh></transaction>",
            "confirm_timeout",
        ),
        (
            "<transaction backup=\"sim\"><ssh>a</ssh></transaction>",
            "backup",
        ),
        (
            "<transaction name=\"x\"><ssh>a</ssh></transaction>",
            "does not recognize attribute `name`",
        ),
    ] {
        let script = pongate_script::parse(source).unwrap();
        let err = engine.check(&script).unwrap_err().to_string();
        assert!(err.contains(expected), "{source}: {err}");
    }
    assert!(bodies(&log).is_empty());
}

#[tokio::test]
async fn backup_without_a_capable_protocol_fails_before_changes() {
    let log = Log::default();
    let engine = engine(&[cli(&log)]);
    let (result, _) = run(
        &engine,
        r#"<transaction backup="true"><ssh>vlan 1</ssh></transaction>"#,
    )
    .await;
    let err = result.unwrap_err().to_string();
    assert!(err.contains("does not support backups"), "{err}");
    assert!(bodies(&log).is_empty());
}

// ---- NETCONF e SSH de verdade (servidores falsos) --------------------------

#[cfg(all(feature = "ssh", feature = "netconf"))]
mod real {
    use super::*;
    use pongate_netconf::NetconfConfig;
    use pongate_ssh::{HostKeyPolicy, SshConfig};
    use pongate_testkit::{FakeSshServer, NetconfOptions, SshServerOptions};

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
        let mut input = super::input();
        input.device.host = "127.0.0.1".to_owned();
        input.device.ports.insert("ssh".to_owned(), server.port);
        input.device.ports.insert("netconf".to_owned(), server.port);
        input
    }

    async fn server(netconf: NetconfOptions) -> FakeSshServer {
        FakeSshServer::start(SshServerOptions {
            netconf: Some(netconf),
            ..SshServerOptions::default()
        })
        .await
        .unwrap()
    }

    async fn run_on(
        server: &FakeSshServer,
        source: &str,
        backup: bool,
    ) -> (Result<RunReport, EngineError>, Vec<Event>) {
        let script = pongate_script::parse(source).unwrap();
        let mut input = input(server);
        input.backup = backup;
        let mut events = Vec::new();
        let result = engine().run(&script, &input, |e| events.push(e)).await;
        (result, events)
    }

    const DESCRIBE: &str = r#"
  <netconf op="edit-config">
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
      <interface><name>GigabitEthernet2</name><description>{{ desc }}</description></interface>
    </interfaces>
  </netconf>"#;

    async fn description(server: &FakeSshServer) -> String {
        let (result, _) = run_on(server, r#"<netconf op="get-config" as="cfg"/>"#, false).await;
        let report = result.unwrap();
        let cfg = &report.vars["cfg"]["structured"]["interfaces"]["interface"];
        cfg.as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "GigabitEthernet2")
            .map(|i| i["description"].as_str().unwrap_or_default().to_owned())
            .unwrap()
    }

    #[tokio::test]
    async fn netconf_commits_confirmed_and_confirms_after_verify() {
        let server = server(NetconfOptions::default()).await;
        let source = format!(
            r#"
<vars>
desc = acesso-120
</vars>
<transaction confirm_timeout="60">
{DESCRIBE}
  <verify>
    <netconf op="get-config" as="now"/>
  </verify>
</transaction>
"#
        );
        let (result, events) = run_on(&server, &source, false).await;
        let report = result.unwrap();
        assert!(report.all_ok());
        let rpcs = server.netconf_rpcs();
        assert_eq!(
            rpcs,
            [
                "lock",
                "lock",
                "discard-changes",
                "edit-config",
                "commit",
                "get-config",
                "commit",
                "unlock",
                "unlock",
                "close-session",
            ]
        );
        // O verify já enxerga a mudança (commit confirmado pendente).
        let now = &report.vars["now"]["raw"];
        assert!(now.as_str().unwrap().contains("acesso-120"));
        let messages = tx_messages(&events);
        assert!(
            messages
                .iter()
                .any(|m| m.contains("changes are staged in the candidate datastore")),
            "{messages:?}"
        );
        assert_eq!(description(&server).await, "acesso-120");
    }

    #[tokio::test]
    async fn netconf_failure_discards_and_cli_rollback_runs() {
        let server = server(NetconfOptions::default()).await;
        let source = format!(
            r#"
<vars>
desc = nunca-fica
</vars>
<transaction>
  <ssh mode="config">vlan 300
 name teste</ssh>
  <rollback><ssh mode="config">no vlan 300</ssh></rollback>
{DESCRIBE}
  <rollback><ssh>show nunca-roda</ssh></rollback>
  <netconf op="edit-config"><invalid/></netconf>
</transaction>
"#
        );
        let (result, events) = run_on(&server, &source, false).await;
        let err = result.unwrap_err();
        assert_eq!(err.rolled_back(), Some(true), "{err}");
        let rpcs = server.netconf_rpcs();
        assert!(rpcs.contains(&"discard-changes".to_owned()));
        assert!(!rpcs.contains(&"commit".to_owned()), "{rpcs:?}");
        let commands = server.commands();
        assert!(commands.contains(&"no vlan 300".to_owned()), "{commands:?}");
        assert!(!commands.iter().any(|c| c.contains("nunca-roda")));
        assert!(
            tx_messages(&events)
                .iter()
                .any(|m| m == "netconf: changes discarded")
        );
        assert_eq!(description(&server).await, "");
    }

    #[tokio::test]
    async fn failed_verify_cancels_the_confirmed_commit() {
        let server = server(NetconfOptions::default()).await;
        let source = format!(
            r#"
<vars>
desc = vai-voltar
</vars>
<transaction>
{DESCRIBE}
  <verify>
    <netconf op="get-config" as="now"/>
    <ssh>show interfaces falha</ssh>
  </verify>
</transaction>
"#
        );
        let (result, _) = run_on(&server, &source, false).await;
        assert_eq!(result.unwrap_err().rolled_back(), Some(true));
        assert!(server.netconf_rpcs().contains(&"cancel-commit".to_owned()));
        assert_eq!(description(&server).await, "");
    }

    #[tokio::test]
    async fn without_confirmed_commit_the_rollback_blocks_undo_netconf() {
        let server = server(NetconfOptions {
            confirmed_commit: false,
            ..NetconfOptions::default()
        })
        .await;
        let source = format!(
            r#"
<vars>
desc = sem-confirmed
</vars>
<transaction>
{DESCRIBE}
  <rollback>
    <netconf op="edit-config" target="running">
      <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
        <interface><name>GigabitEthernet2</name><description></description></interface>
      </interfaces>
    </netconf>
  </rollback>
  <verify>
    <ssh>show falha</ssh>
  </verify>
</transaction>
"#
        );
        let (result, events) = run_on(&server, &source, false).await;
        assert_eq!(result.unwrap_err().rolled_back(), Some(true));
        assert!(
            tx_messages(&events)
                .iter()
                .any(|m| m.contains("already committed")),
            "{:?}",
            tx_messages(&events)
        );
        assert_eq!(description(&server).await, "");
    }

    #[tokio::test]
    async fn netconf_op_commit_is_refused_inside_a_transaction() {
        let server = server(NetconfOptions::default()).await;
        let (result, _) = run_on(
            &server,
            r#"<transaction><netconf op="commit"/></transaction>"#,
            false,
        )
        .await;
        let err = result.unwrap_err().to_string();
        assert!(err.contains("commits and locks are automatic"), "{err}");
    }

    #[tokio::test]
    async fn backup_by_ssh_and_netconf() {
        let server = server(NetconfOptions::default()).await;
        let (result, events) = run_on(&server, "<ssh>show clock</ssh>", true).await;
        result.unwrap();
        let backups: Vec<(&String, &String)> = events
            .iter()
            .filter_map(|e| match e {
                Event::Backup {
                    protocol, config, ..
                } => Some((protocol, config)),
                _ => None,
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].0, "ssh");
        assert!(backups[0].1.contains("hostname"), "{}", backups[0].1);

        // Com NETCONF no script, o backup vai por ele (dá para restaurar).
        let source = format!(
            "<vars>\ndesc = x\n</vars>\n<transaction backup=\"true\">\n<ssh>show clock</ssh>\n{DESCRIBE}\n</transaction>"
        );
        let (result, events) = run_on(&server, &source, false).await;
        result.unwrap();
        let backup = events
            .iter()
            .find_map(|e| match e {
                Event::Backup {
                    protocol, config, ..
                } => Some((protocol.clone(), config.clone())),
                _ => None,
            })
            .unwrap();
        assert_eq!(backup.0, "netconf");
        assert!(backup.1.contains("<interfaces"), "{}", backup.1);
        assert!(!backup.1.contains("<data"), "{}", backup.1);
    }

    #[tokio::test]
    async fn restore_puts_the_backup_back() {
        let server = server(NetconfOptions::default()).await;
        let engine = engine();
        let input = input(&server);
        let before = engine.fetch_config(&input, "netconf").await.unwrap();

        let source =
            format!("<vars>\ndesc = mudou\n</vars>\n<transaction>{DESCRIBE}</transaction>");
        run_on(&server, &source, false).await.0.unwrap();
        assert_eq!(description(&server).await, "mudou");

        let mut events = Vec::new();
        let report = engine
            .restore_config(&input, "netconf", &before, |e| events.push(e))
            .await
            .unwrap();
        assert!(report.all_ok());
        assert_eq!(description(&server).await, "");
        // Antes de restaurar, guarda a configuração do momento.
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Backup { config, .. } if config.contains("mudou")
        )));
        assert_eq!(
            engine.fetch_config(&input, "netconf").await.unwrap(),
            before
        );

        let err = engine
            .restore_config(&input, "ssh", "hostname R1", |_| {})
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not support restoring"), "{err}");
    }
}
