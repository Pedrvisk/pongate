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
        backup: false,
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

/// SQLite em arquivo e, se as variáveis existirem, os outros bancos.
fn backends(dir: &tempfile::TempDir) -> Vec<String> {
    let mut urls = vec![dir.path().join("h.db").display().to_string()];
    for var in [
        "PONGATE_TEST_POSTGRES",
        "PONGATE_TEST_MYSQL",
        "PONGATE_TEST_MONGODB",
    ] {
        if let Ok(url) = std::env::var(var)
            && !url.trim().is_empty()
        {
            urls.push(url);
        }
    }
    urls
}

/// Regressão: uma execução com muitas saídas grandes passava de 16 MB e o
/// MongoDB recusava. Agora ela é cortada para caber em todos os bancos.
#[tokio::test]
async fn huge_runs_fit_in_every_backend() {
    let dir = tempfile::tempdir().unwrap();
    let big = "x".repeat(pongate_history::MAX_OUTPUT_BYTES + 10);
    let mut run = Run::start(script(), &input(), origin(Trigger::Manual));
    for line in 1..=20 {
        run.record(&Event::BlockStarted {
            line,
            tag: "ssh".to_owned(),
            var: None,
            body: "show running-config".to_owned(),
            attrs: BTreeMap::new(),
        });
        let mut output = Output::ok(big.clone(), Duration::ZERO);
        output.structured = Some(json!({ "lines": [big.clone()] }));
        run.record(&Event::BlockFinished {
            line,
            tag: "ssh".to_owned(),
            var: None,
            output,
        });
    }
    run.record(&Event::VarSet {
        line: 21,
        name: "tudo".to_owned(),
        value: json!(big.repeat(3)),
    });
    for url in backends(&dir) {
        let history = History::connect(&url).await.unwrap();
        history.save(&run).await.unwrap();
        let saved = history.get(&run.id).await.unwrap();
        let size = serde_json::to_vec(&saved).unwrap().len();
        assert!(
            size <= pongate_history::MAX_RUN_BYTES,
            "{url}: {size} bytes"
        );
        assert_eq!(saved.steps.len(), 21, "{url}");
        assert_eq!(saved.blocks.total, 20, "{url}");
        let cut = saved
            .steps
            .iter()
            .filter(|s| s.output.as_ref().is_some_and(|o| o["truncated"] == true))
            .count();
        assert!(cut > 0, "{url}");
        history.prune(i64::MAX).await.unwrap();
    }
    // Execução pequena não muda.
    let history = History::connect("sqlite::memory:").await.unwrap();
    let small = Run::start(script(), &input(), origin(Trigger::Manual));
    history.save(&small).await.unwrap();
    assert_eq!(history.get(&small.id).await.unwrap(), small);
}

/// Execuções da API que ficaram `running` (o processo caiu) são fechadas
/// ao subir; as de outra máquina, de outra origem ou novas ficam.
#[tokio::test]
async fn orphan_runs_are_closed() {
    let history = History::connect("sqlite::memory:").await.unwrap();
    let mut api = origin(Trigger::Api);
    api.machine = Some("srv".to_owned());
    let orphan = Run::start(script(), &input(), api.clone());
    history.begin(&orphan).await.unwrap();
    let mut other = api.clone();
    other.machine = Some("outra".to_owned());
    let elsewhere = Run::start(script(), &input(), other);
    history.begin(&elsewhere).await.unwrap();
    let mut manual = origin(Trigger::Manual);
    manual.machine = Some("srv".to_owned());
    let cli = Run::start(script(), &input(), manual);
    history.begin(&cli).await.unwrap();

    let now = orphan.started_at_ms + 1;
    let closed = history
        .close_orphans(Trigger::Api, Some("srv"), now)
        .await
        .unwrap();
    assert_eq!(closed, 1);
    let saved = history.get(&orphan.id).await.unwrap();
    assert_eq!(saved.status, RunStatus::Failed);
    assert!(saved.error.unwrap().contains("interrompida"));
    assert!(saved.finished_at.is_some());
    for id in [&elsewhere.id, &cli.id] {
        assert_eq!(history.get(id).await.unwrap().status, RunStatus::Running);
    }
    // Começadas depois do instante dado (deste processo) ficam.
    let fresh = Run::start(script(), &input(), api);
    history.begin(&fresh).await.unwrap();
    history
        .close_orphans(Trigger::Api, Some("srv"), fresh.started_at_ms)
        .await
        .unwrap();
    assert_eq!(
        history.get(&fresh.id).await.unwrap().status,
        RunStatus::Running
    );
}

/// Variáveis secretas e valores de `| secret` não chegam ao banco: nem na
/// entrada, nem no comando enviado, na saída, nos erros ou nas variáveis.
#[tokio::test]
async fn secrets_are_masked() {
    let mut input = input();
    input
        .vars
        .insert("community".to_owned(), json!("c0mmun1ty"));
    let mut run = Run::start(script(), &input, origin(Trigger::Api));
    run.hide_vars(["community"]);
    run.add_secrets(["t0ken-xyz".to_owned()]);
    run.record(&Event::BlockStarted {
        line: 3,
        tag: "ssh".to_owned(),
        var: Some("out".to_owned()),
        body: "snmp-server community c0mmun1ty RO\napi t0ken-xyz".to_owned(),
        attrs: BTreeMap::new(),
    });
    run.record(&Event::BlockFailed {
        line: 3,
        tag: "ssh".to_owned(),
        error: "recusou c0mmun1ty".to_owned(),
        next: "retry",
    });
    run.record(&Event::BlockFinished {
        line: 3,
        tag: "ssh".to_owned(),
        var: Some("out".to_owned()),
        output: ok_output(
            "snmp-server community c0mmun1ty RO\nsnmp-server community comunidade-secreta RW",
        ),
    });
    run.record(&Event::VarSet {
        line: 4,
        name: "copia".to_owned(),
        value: json!({ "c0mmun1ty": ["x c0mmun1ty"] }),
    });
    let history = History::connect("sqlite::memory:").await.unwrap();
    history.begin(&run).await.unwrap();
    history.save(&run).await.unwrap();
    let saved = history.get(&run.id).await.unwrap();
    let text = serde_json::to_string(&saved).unwrap();
    assert!(!text.contains("c0mmun1ty"), "{text}");
    assert!(!text.contains("t0ken-xyz"), "{text}");
    // Segredos das credenciais usadas também (a community do cofre que
    // aparece no show running-config).
    assert!(!text.contains("comunidade-secreta"), "{text}");
    assert!(text.contains("snmp-server community *** RW"), "{text}");
    assert_eq!(saved.input_vars["community"], json!("***"));
    assert_eq!(saved.input_vars["vlan"], json!(120));
    assert_eq!(saved.secret_vars, vec!["community".to_owned()]);
    assert_eq!(
        saved.steps[0].request.as_deref(),
        Some("snmp-server community *** RO\napi ***")
    );
    // A execução na memória continua com os valores (só o banco é mascarado).
    assert!(run.input_vars["community"] == json!("c0mmun1ty"));
}

#[tokio::test]
async fn rolled_back_transactions_and_backups() {
    let history = History::connect("sqlite::memory:").await.unwrap();
    let mut run = Run::start(script(), &input(), origin(Trigger::Manual));
    run.record(&Event::Backup {
        line: 2,
        protocol: "ssh".to_owned(),
        config: "hostname R1\nsnmp-server community comunidade-secreta RO\n".to_owned(),
    });
    run.record(&Event::Transaction {
        line: 2,
        message: "início da transação".to_owned(),
    });
    let cause = pongate_engine::EngineError::Attr {
        line: 5,
        message: "falhou".to_owned(),
    };
    run.finish(&Err(pongate_engine::EngineError::RolledBack {
        line: 2,
        cause: Box::new(cause),
        failures: Vec::new(),
    }));
    assert_eq!(run.status, RunStatus::RolledBack);
    history.begin(&run).await.unwrap();
    history.save(&run).await.unwrap();

    let saved = history.get(&run.id).await.unwrap();
    assert_eq!(saved.status, RunStatus::RolledBack);
    assert_eq!(saved.backups.len(), 1);
    assert_eq!(saved.backups[0].protocol, "ssh");
    assert!(saved.backups[0].config.starts_with("hostname R1"));
    // O backup também passa pela máscara de segredos.
    assert!(
        saved.backups[0]
            .config
            .contains("snmp-server community *** RO")
    );
    assert_eq!(saved.steps[0].kind, "backup");
    assert_eq!(saved.steps[1].kind, "transaction");
    let filter = RunFilter {
        status: Some("rolled_back".to_owned()),
        ..RunFilter::default()
    };
    assert_eq!(history.list(&filter).await.unwrap().len(), 1);

    // Com falha ao desfazer, fica `failed`.
    let mut run = Run::start(script(), &input(), origin(Trigger::Manual));
    run.finish(&Err(pongate_engine::EngineError::RolledBack {
        line: 2,
        cause: Box::new(pongate_engine::EngineError::Attr {
            line: 5,
            message: "falhou".to_owned(),
        }),
        failures: vec!["<rollback> da linha 7: caiu".to_owned()],
    }));
    assert_eq!(run.status, RunStatus::Failed);
    assert!(run.error.as_deref().unwrap().contains("mas com falhas"));
}
