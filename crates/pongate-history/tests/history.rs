//! Gravação e consulta do histórico num SQLite em memória, com eventos do
//! engine montados à mão.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::collections::BTreeMap;
use std::time::Duration;

use pongate_core::{Credential, CredentialKind, Device, Output, OutputStatus, Secret, Vars};
use pongate_engine::{BlockResult, Event, RunInput, RunReport};
use pongate_history::{History, HistoryError, Origin, Run, RunStatus, ScriptInfo, Trigger};
use pongate_store::RunFilter;
use serde_json::json;

fn input() -> RunInput {
    let mut credentials = BTreeMap::new();
    credentials.insert(
        "snmp".to_owned(),
        Credential {
            name: "snmp-ro".to_owned(),
            kind: CredentialKind::SnmpCommunity {
                community: Secret::new("comunidade-secreta"),
            },
        },
    );
    let mut vars = Vars::new();
    vars.insert("vlan".to_owned(), json!(120));
    RunInput {
        device: Device::new("sw01", "10.0.0.1", "cisco_ios"),
        credential: Credential {
            name: "noc".to_owned(),
            kind: CredentialKind::Password {
                username: "admin".to_owned(),
                password: Secret::new("senha-secreta"),
                enable: None,
            },
        },
        credentials,
        vars,
    }
}

fn script() -> ScriptInfo {
    ScriptInfo {
        name: "vlan.pg".to_owned(),
        path: Some("examples/vlan.pg".to_owned()),
        source: "<ssh as=\"ver\">show version</ssh>".to_owned(),
    }
}

fn origin(trigger: Trigger) -> Origin {
    Origin {
        trigger,
        trigger_name: None,
        batch: None,
        user: Some("pedro".to_owned()),
        machine: Some("noc-01".to_owned()),
    }
}

fn ok_output(raw: &str) -> Output {
    let mut output = Output::ok(raw, Duration::from_millis(15));
    output.structured = Some(json!({ "a": 1 }));
    output
}

#[tokio::test]
async fn records_steps_and_queries() {
    let history = History::connect("sqlite::memory:").await.unwrap();
    let mut run = Run::start(script(), &input(), origin(Trigger::Manual));
    history.begin(&run).await.unwrap();
    let saved = history.get(&run.id).await.unwrap();
    assert_eq!(saved.status, RunStatus::Running);

    let events = vec![
        Event::VarSet {
            line: 2,
            name: "vlan".to_owned(),
            value: json!(120),
        },
        Event::BlockStarted {
            line: 5,
            tag: "ssh".to_owned(),
            var: Some("ver".to_owned()),
            body: "show version".to_owned(),
            attrs: BTreeMap::from([("as".to_owned(), "ver".to_owned())]),
        },
        Event::BlockFailed {
            line: 5,
            tag: "ssh".to_owned(),
            error: "tempo esgotado".to_owned(),
            next: "retry",
        },
        Event::BlockFinished {
            line: 5,
            tag: "ssh".to_owned(),
            var: Some("ver".to_owned()),
            output: ok_output("Cisco IOS"),
        },
        Event::BlockStarted {
            line: 6,
            tag: "ssh".to_owned(),
            var: None,
            body: "show bogus".to_owned(),
            attrs: BTreeMap::new(),
        },
        Event::BlockFailed {
            line: 6,
            tag: "ssh".to_owned(),
            error: "% Invalid input".to_owned(),
            next: "continue",
        },
        Event::BlockFinished {
            line: 6,
            tag: "ssh".to_owned(),
            var: None,
            output: {
                let mut o = Output::ok("", Duration::ZERO);
                o.status = OutputStatus::Failed;
                o.structured = Some(json!({ "error": "% Invalid input" }));
                o
            },
        },
        Event::Log {
            line: 7,
            message: "pronto".to_owned(),
        },
    ];
    for event in &events {
        run.record(event);
    }
    let mut vars = Vars::new();
    vars.insert("ver".to_owned(), json!({ "raw": "Cisco IOS" }));
    vars.insert("model".to_owned(), json!("C3850"));
    vars.insert("device".to_owned(), json!({}));
    let report = RunReport {
        device: "sw01".to_owned(),
        blocks: vec![
            BlockResult {
                line: 5,
                tag: "ssh".to_owned(),
                var: Some("ver".to_owned()),
                output: ok_output("Cisco IOS"),
            },
            BlockResult {
                line: 6,
                tag: "ssh".to_owned(),
                var: None,
                output: {
                    let mut o = Output::ok("", Duration::ZERO);
                    o.status = OutputStatus::Failed;
                    o
                },
            },
        ],
        vars,
    };
    run.finish(&Ok(report));
    history.save(&run).await.unwrap();

    let saved = history.get(&run.id[..14]).await.unwrap();
    assert_eq!(saved, run);
    assert_eq!(saved.status, RunStatus::Failed);
    assert_eq!(saved.blocks.total, 2);
    assert_eq!(saved.blocks.ok, 1);
    assert_eq!(saved.blocks.failed, 1);
    assert_eq!(saved.credential, "noc");
    assert_eq!(saved.protocol_credentials["snmp"], "snmp-ro");
    assert_eq!(saved.vars, {
        let mut v = Vars::new();
        v.insert("model".to_owned(), json!("C3850"));
        v
    });
    let kinds: Vec<&str> = saved.steps.iter().map(|s| s.kind.as_str()).collect();
    assert_eq!(kinds, ["var", "block", "block", "log"]);
    let first = &saved.steps[1];
    assert_eq!(first.status, "ok");
    assert_eq!(first.request.as_deref(), Some("show version"));
    assert_eq!(first.failures, ["tempo esgotado"]);
    assert_eq!(first.output.as_ref().unwrap()["raw"], json!("Cisco IOS"));
    assert_eq!(saved.steps[2].error.as_deref(), Some("% Invalid input"));

    // Segredos não aparecem em lugar nenhum do registro.
    let text = serde_json::to_string(&saved).unwrap();
    assert!(!text.contains("senha-secreta") && !text.contains("comunidade-secreta"));

    // Outra execução, agendada e com erro do engine.
    let mut other = Run::start(script(), &input(), origin(Trigger::Schedule));
    history.begin(&other).await.unwrap();
    other.finish(&Err(pongate_engine::EngineError::Attr {
        line: 1,
        message: "x".to_owned(),
    }));
    history.save(&other).await.unwrap();

    let last = history.get("last").await.unwrap();
    assert_eq!(last.id, other.id);
    assert!(last.error.is_some());

    let scheduled = history
        .list(&RunFilter {
            trigger: Some("schedule".to_owned()),
            ..RunFilter::default()
        })
        .await
        .unwrap();
    assert_eq!(scheduled.len(), 1);
    assert_eq!(history.count(&RunFilter::default()).await.unwrap(), 2);

    assert!(matches!(
        history.get("zzzz").await.unwrap_err(),
        HistoryError::NotFound(_)
    ));
    // Os dois ids começam igual (mesmo milissegundo é raro, mas o prefixo
    // vazio sempre combina com os dois).
    assert!(matches!(
        history.get("0").await.unwrap_err(),
        HistoryError::Ambiguous { count: 2, .. }
    ));

    assert_eq!(history.prune(i64::MAX).await.unwrap(), 2);
}
