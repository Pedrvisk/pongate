//! Engine contra transportes de mentira: todos os caminhos de erro,
//! reconexão, `<wait>`, variáveis entre protocolos, eventos e execuções
//! simultâneas, sem rede e sem tempo de espera real.

#![allow(clippy::unwrap_used, clippy::expect_used)] // helpers de teste fora de #[test]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pongate_core::{Credential, CredentialKind, Device, Error, OutputStatus, Secret, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Engine, EngineConfig, EngineError, Event, RunInput, RunReport};
use pongate_testkit::{Call, MockEvent, MockLog, MockProtocol, Reply};
use serde_json::json;

type Log = Arc<Mutex<MockLog>>;

fn new_log() -> Log {
    Arc::new(Mutex::new(MockLog::default()))
}

/// Engine com os protocolos dados no lugar dos de verdade.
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

fn credential(name: &str) -> Credential {
    Credential {
        name: name.to_owned(),
        kind: CredentialKind::Password {
            username: "admin".to_owned(),
            password: Secret::new("segredo"),
            enable: None,
        },
    }
}

fn input(vars: Vars) -> RunInput {
    let mut device = Device::new("sw01", "10.0.0.1", "cisco_ios");
    device.vars.insert("site".to_owned(), json!("sp"));
    RunInput {
        backup: false,
        device,
        credential: credential("geral"),
        credentials: BTreeMap::new(),
        vars,
    }
}

async fn run_with(
    engine: &Engine,
    source: &str,
    input: &RunInput,
) -> (Result<RunReport, EngineError>, Vec<Event>) {
    let script = pongate_script::parse(source).unwrap();
    let mut events = Vec::new();
    let result = engine.run(&script, input, |e| events.push(e)).await;
    check_event_order(&events);
    (result, events)
}

async fn run(
    protocols: &[MockProtocol],
    source: &str,
) -> (Result<RunReport, EngineError>, Vec<Event>) {
    run_with(&engine(protocols), source, &input(Vars::new())).await
}

/// Todo BlockStarted termina com um BlockFinished ou com um BlockFailed
/// que não seja `retry`, antes do próximo bloco começar.
fn check_event_order(events: &[Event]) {
    let mut open: Option<usize> = None;
    for event in events {
        match event {
            Event::BlockStarted { line, .. } => {
                assert!(
                    open.is_none(),
                    "bloco começou com outro aberto: {events:#?}"
                );
                open = Some(*line);
            }
            Event::BlockFinished { line, .. } => {
                assert_eq!(open.take(), Some(*line), "{events:#?}");
            }
            Event::BlockFailed { line, next, .. } => {
                assert_eq!(open, Some(*line), "{events:#?}");
                if *next != "retry" {
                    // `continue` ainda gera BlockFinished.
                    if *next != "continue" {
                        open = None;
                    }
                }
            }
            _ => {}
        }
    }
    assert!(open.is_none(), "bloco sem fim: {events:#?}");
}

fn failed_next(events: &[Event]) -> Vec<&'static str> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::BlockFailed { next, .. } => Some(*next),
            _ => None,
        })
        .collect()
}

fn echo(log: &Log, name: &str) -> MockProtocol {
    MockProtocol::new(name, log.clone(), |c: &Call| {
        Reply::ok(format!("eco: {}", c.body))
    })
}

// ---------------------------------------------------------------------------

#[tokio::test]
async fn variables_flow_between_protocols() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| match c.body.as_str() {
        "show version" => Reply::ok("Cisco IOS XE\nModel number : C9300-48P\nuptime 5 days"),
        other => Reply::ok(format!("ok {other}")),
    });
    let netconf = MockProtocol::new("netconf", log.clone(), |c| {
        Reply::Structured(
            "<rpc-reply/>".to_owned(),
            json!({ "interfaces": { "interface": [
                { "name": "Gi1/0/1", "enabled": "true" },
                { "name": "Gi1/0/2", "enabled": "false" },
            ]}, "echo": c.body }),
        )
    });
    let snmp = MockProtocol::new("snmp", log.clone(), |c| {
        Reply::Structured(
            format!("{} = STRING: \"edge\"", c.body),
            json!({ "value": "edge-01" }),
        )
    });
    let (result, _) = run(
        &[ssh, netconf, snmp],
        r#"
<vars>
  vlan = 120
  prefix = CLI_{{ device.vars.site | upper }}
</vars>
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />
<netconf op="get" as="ifs" filter="{{ model }}">
  <interfaces><description>{{ prefix }}-{{ model }}</description></interfaces>
</netconf>
<snmp op="get" as="name" community-hint="{{ ifs.structured.interfaces.interface[1].name }}">1.3.6.1.2.1.1.5.0</snmp>
<ssh mode="config">
  interface {{ ifs.structured.interfaces.interface[1].name }}
   description {{ name.structured.value }} vlan {{ vlan }}
</ssh>
<log>{{ model }} / {{ ifs.structured.interfaces.interface | length }} / {{ name.structured.value }}</log>
"#,
    )
    .await;
    let report = result.unwrap();
    assert!(report.all_ok());
    assert_eq!(report.vars["model"], "C9300-48P");
    assert_eq!(report.vars["ver"]["lines"][1], "Model number : C9300-48P");
    assert_eq!(report.vars["ver"]["status"], "ok");

    let log = log.lock().unwrap();
    log.assert_clean();
    let calls = log.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        calls[1].body,
        "<interfaces><description>CLI_SP-C9300-48P</description></interfaces>"
    );
    assert_eq!(calls[1].attrs["filter"], "C9300-48P");
    assert_eq!(calls[2].attrs["community-hint"], "Gi1/0/2");
    assert_eq!(
        calls[3].body,
        "interface Gi1/0/2\n description edge-01 vlan 120"
    );
    // Uma sessão por protocolo, reaproveitada.
    assert_eq!(
        (
            log.connects("ssh"),
            log.connects("netconf"),
            log.connects("snmp")
        ),
        (1, 1, 1)
    );
}

#[tokio::test]
async fn sessions_use_device_port_and_protocol_credential() {
    let log = new_log();
    let ssh = echo(&log, "ssh").port(22);
    let snmp = echo(&log, "snmp").port(161);
    let engine = engine(&[ssh, snmp]);
    let mut input = input(Vars::new());
    input.device.ports.insert("ssh".to_owned(), 2222);
    input
        .credentials
        .insert("snmp".to_owned(), credential("comunidade-ro"));
    let (result, _) = run_with(
        &engine,
        "<ssh>a</ssh><snmp>1.3</snmp><ssh>b</ssh><snmp>1.4</snmp>",
        &input,
    )
    .await;
    result.unwrap();
    let log = log.lock().unwrap();
    log.assert_clean();
    let connects: Vec<(String, u16, String)> = log
        .events
        .iter()
        .filter_map(|e| match e {
            MockEvent::Connect {
                protocol,
                port,
                credential,
                host,
                ..
            } => {
                assert_eq!(host, "10.0.0.1");
                Some((protocol.clone(), *port, credential.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        connects,
        [
            ("ssh".to_owned(), 2222, "geral".to_owned()),
            ("snmp".to_owned(), 161, "comunidade-ro".to_owned()),
        ]
    );
}

#[tokio::test]
async fn on_error_continue_records_the_failure_and_goes_on() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| match c.body.as_str() {
        "show bogus" => Reply::Device("% Invalid input detected".to_owned()),
        "show slow" => Reply::Timeout,
        other => Reply::ok(other),
    });
    let (result, events) = run(
        &[ssh],
        r#"
<ssh as="a">show a</ssh>
<ssh as="bad" on_error="continue">show bogus</ssh>
<ssh as="slow" on_error="continue">show slow</ssh>
<ssh as="b">status {{ bad.status }} / {{ slow.status }}</ssh>
<log>{{ bad.error }}</log>
"#,
    )
    .await;
    let report = result.unwrap();
    assert!(!report.all_ok());
    assert_eq!(report.blocks.len(), 4);
    assert_eq!(report.vars["bad"]["status"], "failed");
    assert_eq!(report.vars["bad"]["raw"], "");
    assert!(
        report.vars["bad"]["error"]
            .as_str()
            .unwrap()
            .contains("% Invalid input")
    );
    assert_eq!(report.vars["b"]["raw"], "status failed / failed");
    assert_eq!(failed_next(&events), ["continue", "continue"]);
    let log = log.lock().unwrap();
    log.assert_clean();
    // Erro do equipamento mantém a sessão; o tempo esgotado derruba e o
    // bloco seguinte reconecta.
    assert_eq!(log.connects("ssh"), 2);
}

#[tokio::test]
async fn retry_reconnects_after_timeout_and_drop() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| match c.index {
        0 => Reply::Timeout,
        1 => Reply::Drop,
        2 => Reply::Device("% busy".to_owned()),
        _ => Reply::ok("finalmente"),
    });
    let (result, events) = run(&[ssh], r#"<ssh as="x" on_error="retry(3)">show x</ssh>"#).await;
    let report = result.unwrap();
    assert_eq!(report.vars["x"]["raw"], "finalmente");
    assert_eq!(failed_next(&events), ["retry", "retry", "retry"]);
    let log = log.lock().unwrap();
    log.assert_clean();
    let connections: Vec<u32> = log.calls().iter().map(|c| c.connection).collect();
    // Timeout e queda pedem conexão nova; erro do equipamento não.
    assert_eq!(connections, [1, 2, 3, 3]);
}

#[tokio::test]
async fn retry_gives_up_after_n_attempts() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| {
        if c.body == "show b" {
            Reply::Timeout
        } else {
            Reply::ok("ok")
        }
    });
    let (result, events) = run(
        &[ssh],
        "<ssh>show a</ssh>\n<ssh on_error=\"retry(2)\">show b</ssh>\n<ssh>nunca</ssh>",
    )
    .await;
    match result.unwrap_err() {
        EngineError::Block { line, tag, source } => {
            assert_eq!((line, tag.as_str()), (2, "ssh"));
            assert!(matches!(source, Error::Timeout(_)));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(failed_next(&events), ["retry", "retry", "fail"]);
    let log = log.lock().unwrap();
    log.assert_clean();
    assert_eq!(log.bodies(), ["show a", "show b", "show b", "show b"]);
}

#[tokio::test]
async fn retry_counts_exactly() {
    for n in [1u32, 2, 5, 20] {
        let log = new_log();
        let ssh = MockProtocol::new("ssh", log.clone(), |_| Reply::Drop);
        let (result, events) = run(&[ssh], &format!("<ssh on_error=\"retry({n})\">x</ssh>")).await;
        assert!(result.is_err());
        let next = failed_next(&events);
        assert_eq!(next.len() as u32, n + 1);
        assert_eq!(next.last(), Some(&"fail"));
        let log = log.lock().unwrap();
        log.assert_clean();
        assert_eq!(log.calls().len() as u32, n + 1);
        assert_eq!(log.connects("ssh") as u32, n + 1);
    }
}

#[tokio::test]
async fn connection_drop_mid_script_and_reconnect() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| {
        if c.body == "reload" {
            Reply::Drop
        } else {
            Reply::ok(format!("conexão {}", c.connection))
        }
    });
    let (result, _) = run(
        &[ssh],
        r#"
<ssh as="a">show a</ssh>
<ssh on_error="continue">reload</ssh>
<ssh as="b">show b</ssh>
<ssh as="c">show c</ssh>
"#,
    )
    .await;
    let report = result.unwrap();
    assert_eq!(report.vars["a"]["raw"], "conexão 1");
    assert_eq!(report.vars["b"]["raw"], "conexão 2");
    assert_eq!(report.vars["c"]["raw"], "conexão 2");
    log.lock().unwrap().assert_clean();
}

#[tokio::test]
async fn connect_failure_is_a_block_failure() {
    let log = new_log();
    let ssh = echo(&log, "ssh").on_connect(|n| {
        if n < 3 {
            Err(Error::Connect {
                target: "10.0.0.1:22".to_owned(),
                reason: "Connection refused".to_owned(),
            })
        } else {
            Ok(())
        }
    });
    // Sem retry: para no primeiro bloco, sem executar nada.
    let (result, _) = run(std::slice::from_ref(&ssh), "<ssh>a</ssh>").await;
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("linha 1") && err.contains("Connection refused"),
        "{err}"
    );
    assert!(log.lock().unwrap().calls().is_empty());
    // Com retry: a terceira tentativa conecta.
    let (result, events) = run(&[ssh], "<ssh as=\"x\" on_error=\"retry(5)\">a</ssh>").await;
    assert_eq!(result.unwrap().vars["x"]["raw"], "eco: a");
    assert_eq!(failed_next(&events), ["retry"]);
    log.lock().unwrap().assert_clean();
}

#[tokio::test]
async fn every_session_is_closed_on_any_ending() {
    let scripts = [
        // fim normal
        "<ssh>a</ssh><netconf>b</netconf><snmp>c</snmp>",
        // bloco falhou
        "<ssh>a</ssh><netconf>b</netconf><snmp>FAIL</snmp><ssh>nunca</ssh>",
        // erro de template no meio
        "<ssh>a</ssh><netconf>b</netconf><ssh>{{ nao_existe }}</ssh>",
        // <set> de variável que não existe
        "<ssh>a</ssh><netconf>b</netconf><set var=\"x\" from=\"nada\"/>",
        // <wait> que esgota
        "<ssh>a</ssh><netconf>b</netconf><wait until=\"nunca\" timeout=\"0.05\" interval=\"0.01\"><snmp>c</snmp></wait>",
    ];
    for source in scripts {
        let log = new_log();
        let reply = |c: &Call| {
            if c.body == "FAIL" {
                Reply::Device("erro".to_owned())
            } else {
                Reply::ok("ok")
            }
        };
        let protocols = [
            MockProtocol::new("ssh", log.clone(), reply),
            MockProtocol::new("netconf", log.clone(), reply),
            MockProtocol::new("snmp", log.clone(), reply),
        ];
        let _ = run(&protocols, source).await;
        let log = log.lock().unwrap();
        log.assert_clean();
        for p in ["ssh", "netconf", "snmp"] {
            assert_eq!(log.connects(p), log.closes(p), "{p} em {source}");
        }
    }
}

#[tokio::test]
async fn template_errors_point_to_the_line_and_stop_before_sending() {
    let log = new_log();
    let (result, _) = run(
        &[echo(&log, "ssh")],
        "<ssh>show a</ssh>\n\n<ssh>vlan {{ vlna }}</ssh>\n<ssh>show c</ssh>",
    )
    .await;
    match result.unwrap_err() {
        EngineError::Template { line, source } => {
            assert_eq!(line, 3);
            assert!(source.to_string().contains("undefined"), "{source}");
        }
        other => panic!("{other:?}"),
    }
    {
        let log = log.lock().unwrap();
        assert_eq!(log.bodies(), ["show a"]);
        log.assert_clean();
    }
    // Erro de template em atributo também.
    let log2 = new_log();
    let (result, _) = run(&[echo(&log2, "ssh")], "<ssh timeout=\"{{ t }}\">x</ssh>").await;
    assert!(matches!(result, Err(EngineError::Template { line: 1, .. })));
    assert!(log2.lock().unwrap().calls().is_empty());
}

#[tokio::test]
async fn set_node_variants() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |_| {
        Reply::ok("Gi1/0/1 up\nGi1/0/2 down\nuptime 12 days")
    });
    let (result, _) = run(
        &[ssh],
        r#"
<ssh as="out">show int</ssh>
<set var="first_down" from="out" regex="(\S+) down" />
<set var="whole" from="out" regex="\d+ days" />
<set var="optional" from="out" regex="(?:vlan (\d+))?uptime" />
<set var="missing" from="out" regex="nada (\d+)" />
<set var="text" from="out.lines.2" />
<set var="n" value="{{ 40 + 2 }}" />
<set var="pin" value="007" />
<set var="ratio" value="0.75" />
<set var="copy" from="first_down" />
"#,
    )
    .await;
    let vars = result.unwrap().vars;
    assert_eq!(vars["first_down"], "Gi1/0/2");
    assert_eq!(vars["whole"], "12 days");
    // Grupo opcional que não participou: nulo, não o trecho inteiro.
    assert_eq!(vars["optional"], serde_json::Value::Null);
    assert_eq!(vars["missing"], serde_json::Value::Null);
    assert_eq!(vars["text"], "uptime 12 days");
    assert_eq!(vars["n"], 42);
    assert_eq!(vars["pin"], "007");
    assert_eq!(vars["ratio"], 0.75);
    assert_eq!(vars["copy"], "Gi1/0/2");
}

#[tokio::test]
async fn outside_vars_win_and_vars_namespace() {
    let log = new_log();
    let mut outside = Vars::new();
    outside.insert("vlan".to_owned(), json!(300));
    let engine = engine(&[echo(&log, "ssh")]);
    let (result, _) = run_with(
        &engine,
        "<vars>\n vlan = 100\n name = V{{ vlan }}\n</vars>\n<ssh as=\"x\">{{ vars.vlan }} {{ vars.name }} {{ name }}</ssh>",
        &input(outside),
    )
    .await;
    assert_eq!(result.unwrap().vars["x"]["raw"], "eco: 300 V300 V300");
}

#[tokio::test]
async fn wait_polls_until_the_text_shows_up() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| {
        if c.body == "show status" {
            match c.index {
                0 | 1 => Reply::ok("state: syncing"),
                2 => Reply::Drop,
                _ => Reply::ok("state: READY"),
            }
        } else {
            Reply::ok("ok")
        }
    });
    let (result, events) = run(
        &[ssh],
        r#"
<wait until="READY" interval="0.01" timeout="5" as="w">
  <ssh as="st">show status</ssh>
</wait>
<ssh>depois {{ w.attempts }} {{ w.matched }}</ssh>
"#,
    )
    .await;
    let report = result.unwrap();
    assert_eq!(report.vars["w"]["attempts"], 4);
    assert_eq!(report.vars["w"]["matched"], true);
    assert_eq!(report.vars["st"]["raw"], "state: READY");
    assert_eq!(failed_next(&events), ["wait"]);
    let log = log.lock().unwrap();
    log.assert_clean();
    assert_eq!(log.bodies().last().unwrap(), "depois 4 true");
    assert_eq!(log.connects("ssh"), 2, "reconectou depois da queda");
}

#[tokio::test]
async fn wait_from_variable_with_regex_and_template() {
    let log = new_log();
    let counter = Arc::new(Mutex::new(0));
    let c2 = counter.clone();
    let snmp = MockProtocol::new("snmp", log.clone(), move |_| {
        let mut n = c2.lock().unwrap();
        *n += 1;
        Reply::Structured(format!("n={n}"), json!({ "value": *n }))
    });
    let (result, _) = run(
        &[snmp],
        r#"
<vars>
  target = 3
</vars>
<wait from="v.structured.value" regex="^{{ target }}$" interval="0" timeout="5" as="w">
  <snmp as="v">1.3.6</snmp>
</wait>
"#,
    )
    .await;
    let report = result.unwrap();
    assert_eq!(report.vars["w"]["raw"], "3");
    assert_eq!(*counter.lock().unwrap(), 3);
}

#[tokio::test]
async fn wait_timeout_fail_and_continue() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |_| Reply::ok("ainda não"));
    let (result, events) = run(
        std::slice::from_ref(&ssh),
        r#"<wait until="pronto" timeout="0.05" interval="0.01"><ssh>x</ssh></wait><ssh>nunca</ssh>"#,
    )
    .await;
    match result.unwrap_err() {
        EngineError::WaitTimeout {
            line,
            attempts,
            reason,
            ..
        } => {
            assert_eq!(line, 1);
            assert!(attempts >= 2, "{attempts}");
            assert!(reason.contains("pronto"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    assert!(
        events.iter().any(
            |e| matches!(e, Event::Wait { message, .. } if message.contains("tempo esgotado"))
        )
    );
    assert!(!log.lock().unwrap().bodies().contains(&"nunca".to_owned()));

    let (result, _) = run(
        &[ssh],
        r#"<wait until="pronto" timeout="0.05" interval="0.01" on_error="continue" as="w"><ssh>x</ssh></wait><ssh as="d">depois</ssh>"#,
    )
    .await;
    let report = result.unwrap();
    assert_eq!(report.vars["w"]["matched"], false);
    assert_eq!(report.vars["d"]["raw"], "ainda não");
    log.lock().unwrap().assert_clean();
}

#[tokio::test]
async fn wait_inside_wait_and_on_error_continue_inside_wait() {
    let log = new_log();
    let calls = Arc::new(Mutex::new(BTreeMap::<String, u32>::new()));
    let c2 = calls.clone();
    let ssh = MockProtocol::new("ssh", log.clone(), move |c| {
        let mut m = c2.lock().unwrap();
        let n = m.entry(c.body.clone()).or_default();
        *n += 1;
        match (c.body.as_str(), *n) {
            ("inner", 1) => Reply::ok("not yet"),
            ("inner", _) => Reply::ok("inner ok"),
            ("flaky", _) => Reply::Device("% falhou".to_owned()),
            ("outer", 1) => Reply::ok("outer pending"),
            ("outer", _) => Reply::ok("outer DONE"),
            _ => Reply::ok("?"),
        }
    });
    let (result, _) = run(
        &[ssh],
        r#"
<wait until="DONE" interval="0" timeout="5" as="outer_w">
  <wait until="inner ok" interval="0" timeout="5">
    <ssh>inner</ssh>
  </wait>
  <ssh on_error="continue">flaky</ssh>
  <ssh as="o">outer</ssh>
</wait>
"#,
    )
    .await;
    // O <ssh on_error="continue"> falha em toda volta, mas a falha foi
    // aceita pelo autor: a volta vale pelo último bloco.
    let report = result.unwrap();
    assert_eq!(report.vars["outer_w"]["attempts"], 2);
    assert_eq!(report.vars["o"]["raw"], "outer DONE");
    {
        let calls = calls.lock().unwrap();
        // Primeira volta de fora: inner 2x (not yet, ok). Segunda: 1x.
        assert_eq!(calls["inner"], 3);
        assert_eq!(calls["flaky"], 2);
    }
    log.lock().unwrap().assert_clean();

    // Mas se o último bloco da volta falhou, ela não vale.
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| {
        if c.index < 2 {
            Reply::Device("% ainda não".to_owned())
        } else {
            Reply::ok("pronto")
        }
    });
    let (result, _) = run(
        &[ssh],
        r#"<wait interval="0" timeout="5" as="w"><ssh on_error="continue">x</ssh></wait>"#,
    )
    .await;
    assert_eq!(result.unwrap().vars["w"]["attempts"], 3);
}

#[tokio::test]
async fn wait_seconds_from_template_and_validation() {
    let log = new_log();
    let (result, events) = run(
        &[echo(&log, "ssh")],
        "<vars>\n p = 0.01\n</vars>\n<wait seconds=\"{{ p }}\"/>\n<ssh>x</ssh>",
    )
    .await;
    result.unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Wait { message, .. } if message.contains("aguardando")))
    );
    // Valor inválido vindo de template: erro na hora de rodar, com a linha.
    let (result, _) = run(
        &[echo(&log, "ssh")],
        "<vars>\n p = muito\n</vars>\n<ssh>a</ssh>\n<wait seconds=\"{{ p }}\"/>",
    )
    .await;
    let err = result.unwrap_err().to_string();
    assert!(err.contains("linha 5") && err.contains("seconds"), "{err}");
    log.lock().unwrap().assert_clean();
}

#[tokio::test]
async fn static_checks_happen_before_any_connection() {
    let log = new_log();
    let cases = [
        ("<ssh>a</ssh><zabbix:ack>x</zabbix:ack>", "<zabbix:ack>"),
        ("<ssh>a</ssh><if cond=\"x\"><ssh>b</ssh></if>", "<if>"),
        ("<ssh>a</ssh><ssh on_error=\"retry(0)\">b</ssh>", "retry"),
        ("<ssh>a</ssh><ssh on_error=\"retry(21)\">b</ssh>", "retry"),
        ("<ssh>a</ssh><ssh on_error=\"talvez\">b</ssh>", "on_error"),
        ("<ssh>a</ssh><ssh as=\"device\">b</ssh>", "reservado"),
        ("<ssh>a</ssh><set var=\"x\" />", "<set/>"),
        (
            "<ssh>a</ssh><set var=\"x\" from=\"a\" value=\"b\"/>",
            "<set/>",
        ),
        (
            "<ssh>a</ssh><set var=\"x\" from=\"a\" regex=\"(\"/>",
            "regex",
        ),
        ("<ssh>a</ssh><wait seconds=\"-1\"/>", "seconds"),
        ("<ssh>a</ssh><wait seconds=\"86401\"/>", "seconds"),
        (
            "<ssh>a</ssh><wait until=\"x\" foo=\"1\"><ssh>b</ssh></wait>",
            "foo",
        ),
        (
            "<ssh>a</ssh><wait until=\"x\" on_error=\"retry(2)\"><ssh>b</ssh></wait>",
            "on_error",
        ),
        (
            "<ssh>a</ssh><wait until=\"x\"><ssh>b</ssh><mikrotik>c</mikrotik></wait>",
            "<mikrotik>",
        ),
        ("<ssh>a</ssh><ssh device=\"sw02\">b</ssh>", "device"),
        ("<ssh>a</ssh><rhai>1+1</rhai>", "<rhai>"),
    ];
    for (source, needle) in cases {
        let (result, events) = run(&[echo(&log, "ssh")], source).await;
        let err = result.expect_err(source).to_string();
        assert!(err.contains(needle), "{source}: {err}");
        assert!(events.is_empty(), "{source}: {events:?}");
    }
    assert!(log.lock().unwrap().events.is_empty());
}

#[tokio::test]
async fn adapter_tags_run_once_registered() {
    let log = new_log();
    let zabbix = MockProtocol::new("zabbix:ack", log.clone(), |c| {
        Reply::Structured(String::new(), json!({ "acked": c.body }))
    });
    let (result, _) = run(
        &[zabbix, echo(&log, "ssh")],
        "<ssh as=\"v\">show version</ssh><zabbix:ack as=\"z\">evento {{ v.raw }}</zabbix:ack>",
    )
    .await;
    assert_eq!(
        result.unwrap().vars["z"]["structured"]["acked"],
        "evento eco: show version"
    );
    log.lock().unwrap().assert_clean();
}

#[tokio::test]
async fn outputs_are_not_rendered_again() {
    // Saída do equipamento com `{{` não pode virar template no próximo
    // bloco (seria injeção de template).
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| {
        if c.body == "show banner" {
            Reply::ok("Bem-vindo {{ device.name }} {% if 1 %}x{% endif %}")
        } else {
            Reply::ok("ok")
        }
    });
    let (result, _) = run(
        &[ssh],
        "<ssh as=\"b\">show banner</ssh><ssh>banner {{ b.raw }}</ssh>",
    )
    .await;
    result.unwrap();
    assert_eq!(
        log.lock().unwrap().bodies()[1],
        "banner Bem-vindo {{ device.name }} {% if 1 %}x{% endif %}"
    );
}

#[tokio::test]
async fn huge_outputs_and_many_blocks() {
    let log = new_log();
    let big = "linha de saída com texto\n".repeat(200_000);
    let big2 = big.clone();
    let ssh = MockProtocol::new("ssh", log.clone(), move |c| {
        if c.body == "big" {
            Reply::ok(big2.clone())
        } else {
            Reply::ok(c.body.clone())
        }
    });
    let mut source = String::from(
        "<ssh as=\"out\">big</ssh>\n<set var=\"n\" value=\"{{ out.lines | length }}\"/>\n",
    );
    for i in 0..2_000 {
        source.push_str(&format!(
            "<ssh as=\"v{}\">cmd {i} {{{{ n }}}}</ssh>\n",
            i % 10
        ));
    }
    let (result, events) = run(&[ssh], &source).await;
    let report = result.unwrap();
    assert_eq!(report.vars["n"], 200_000);
    assert_eq!(report.blocks.len(), 2_001);
    assert_eq!(report.vars["v9"]["raw"], "cmd 1999 200000");
    assert_eq!(report.vars["out"]["raw"].as_str().unwrap().len(), big.len());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::BlockStarted { .. }))
            .count(),
        2_001
    );
    let log = log.lock().unwrap();
    log.assert_clean();
    assert_eq!(log.connects("ssh"), 1);
}

#[tokio::test]
async fn output_status_values() {
    let log = new_log();
    let ssh = MockProtocol::new("ssh", log.clone(), |c| {
        if c.body == "bad" {
            Reply::Device("x".to_owned())
        } else {
            Reply::ok("")
        }
    });
    let (result, _) = run(
        &[ssh],
        "<ssh as=\"a\"></ssh><ssh as=\"b\" on_error=\"continue\">bad</ssh>",
    )
    .await;
    let report = result.unwrap();
    assert_eq!(report.blocks[0].output.status, OutputStatus::Ok);
    assert_eq!(report.vars["a"]["raw"], "");
    assert_eq!(report.vars["a"]["lines"], json!([]));
    assert_eq!(report.blocks[1].output.status, OutputStatus::Failed);
}

#[tokio::test]
async fn slow_device_does_not_block_other_runs() {
    // Um equipamento lento (pausa de 300 ms) e 30 rápidos ao mesmo tempo,
    // no mesmo Engine: os rápidos terminam antes do lento.
    let engine_log = new_log();
    let ssh = MockProtocol::new("ssh", engine_log.clone(), |c| {
        let name = c.vars["device"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if name == "lento" {
            Reply::After(Duration::from_millis(300), Box::new(Reply::ok("lento")))
        } else {
            Reply::ok(format!("{name} {}", c.body))
        }
    });
    let engine = Arc::new(engine(&[ssh]));
    let script = Arc::new(
        pongate_script::parse("<vars>\n x = 1\n</vars>\n<ssh as=\"a\">show {{ device.name }}</ssh>\n<ssh as=\"b\">again {{ a.raw }}</ssh>").unwrap(),
    );
    let started = std::time::Instant::now();
    let mut tasks = Vec::new();
    for i in 0..31 {
        let engine = engine.clone();
        let script = script.clone();
        tasks.push(tokio::spawn(async move {
            let mut input = input(Vars::new());
            input.device.name = if i == 0 {
                "lento".to_owned()
            } else {
                format!("sw{i:02}")
            };
            let report = engine.run(&script, &input, |_| {}).await.unwrap();
            (i, report, started.elapsed())
        }));
    }
    let mut slow = Duration::ZERO;
    let mut fastest_max = Duration::ZERO;
    for task in tasks {
        let (i, report, at) = task.await.unwrap();
        if i == 0 {
            slow = at;
            assert_eq!(report.vars["b"]["raw"], "lento");
        } else {
            fastest_max = fastest_max.max(at);
            let name = format!("sw{i:02}");
            // Cada execução só vê as próprias variáveis.
            assert_eq!(
                report.vars["b"]["raw"],
                format!("{name} again {name} show {name}")
            );
        }
    }
    assert!(
        fastest_max < slow,
        "rápidos {fastest_max:?}, lento {slow:?}"
    );
    let log = engine_log.lock().unwrap();
    log.assert_clean();
    assert_eq!(log.connects("ssh"), 31);
}

/// Regressão: um valor com quebra de linha não pode virar um comando a mais
/// no equipamento, e no NETCONF o valor é escapado.
#[tokio::test]
async fn variables_cannot_inject_commands_or_xml() {
    let log = new_log();
    let protocols = [echo(&log, "ssh"), echo(&log, "netconf")];
    let mut vars = Vars::new();
    vars.insert("vlan".to_owned(), json!("10\nreload"));
    vars.insert("desc".to_owned(), json!("</config><kill-session/>"));
    let engine = engine(&protocols);

    let (result, _) = run_with(
        &engine,
        "<ssh mode=\"config\">vlan {{ vlan }}</ssh>\n",
        &input(vars.clone()),
    )
    .await;
    let err = result.unwrap_err().to_string();
    assert!(err.contains("| safe"), "{err}");
    assert!(
        log.lock().unwrap().calls().is_empty(),
        "nada pode ser enviado"
    );

    let (result, _) = run_with(
        &engine,
        "<netconf>{{ desc }}</netconf>\n<ssh>{{ vlan | safe }}</ssh>\n",
        &input(vars),
    )
    .await;
    assert!(result.unwrap().all_ok());
    let log = log.lock().unwrap();
    let calls = log.calls();
    assert_eq!(calls[0].body, "&lt;/config&gt;&lt;kill-session/&gt;");
    // `| safe` libera de propósito.
    assert_eq!(calls[1].body, "10\nreload");
}

/// Senha escrita no script (em `<secrets>`, em `<vars>` com nome de senha,
/// em atributo `password`/`community`, em `<set>`) vai para o equipamento
/// como está e fica guardada para ser mascarada em todo lugar.
#[tokio::test]
async fn passwords_written_in_the_script_are_remembered() {
    let log = new_log();
    let source = r#"<secrets>
  api = Tok3n-API-1
</secrets>
<vars>
  snmp_community = C0mmunity-RW
  vlan = 120
</vars>
<set var="enable_pass" value="En4ble-{{ vlan }}"/>
<ssh as="out" password="Login-P4ss">snmp-server community {{ snmp_community }} RO
token {{ api }} {{ enable_pass }}</ssh>
"#;
    let script = pongate_script::parse(source).unwrap();
    let static_secrets = pongate_engine::script_secrets(&script);
    assert_eq!(
        static_secrets,
        ["C0mmunity-RW", "Login-P4ss", "Tok3n-API-1"],
        "valores com {{{{ }}}} ficam para a execução"
    );

    let engine = engine(&[echo(&log, "ssh")]);
    let (result, _) = run_with(&engine, source, &input(Vars::new())).await;
    result.unwrap();
    // O equipamento recebeu os valores de verdade.
    let log = log.lock().unwrap();
    assert_eq!(
        log.calls()[0].body,
        "snmp-server community C0mmunity-RW RO\ntoken Tok3n-API-1 En4ble-120"
    );
    let secrets = engine.secrets();
    for value in ["Tok3n-API-1", "C0mmunity-RW", "En4ble-120", "Login-P4ss"] {
        assert!(secrets.iter().any(|s| s == value), "{value} em {secrets:?}");
    }
    assert!(!secrets.iter().any(|s| s == "120"), "vlan não é segredo");
}

#[test]
fn secret_names() {
    use pongate_core::is_secret_name;
    for name in [
        "password",
        "senha",
        "senha_admin",
        "snmpCommunity",
        "api_token",
        "enable_pass",
        "pass",
        "db-password",
        "private_key",
    ] {
        assert!(is_secret_name(name), "{name}");
    }
    for name in ["vlan", "passo", "compass_id", "host", "description", "keys"] {
        assert!(!is_secret_name(name), "{name}");
    }
}
