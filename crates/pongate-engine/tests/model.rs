//! Teste baseado em modelo: scripts aleatórios com respostas aleatórias
//! (ok, erro do equipamento, tempo esgotado, queda) e `on_error` aleatório.
//! Um modelo simples, escrito à parte, diz o que deveria acontecer; o
//! engine tem de bater com ele em tudo: blocos enviados, na ordem, quantas
//! conexões, variáveis, status e onde o script para.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use pongate_core::{Credential, CredentialKind, Device, Secret, Vars};
use pongate_drivers::Drivers;
use pongate_engine::{Engine, EngineConfig, EngineError, RunInput};
use pongate_testkit::{MockLog, MockProtocol, Reply};
use proptest::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Ok,
    Device,
    Timeout,
    Drop,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum OnError {
    Fail,
    Continue,
    Retry(u32),
}

#[derive(Debug, Clone)]
struct BlockPlan {
    protocol: &'static str,
    on_error: OnError,
    /// Resposta de cada tentativa; depois do fim, sempre ok.
    replies: Vec<Kind>,
    /// Usa a saída do bloco anterior no corpo.
    uses_previous: bool,
}

fn kind() -> impl Strategy<Value = Kind> {
    prop_oneof![
        3 => Just(Kind::Ok),
        1 => Just(Kind::Device),
        1 => Just(Kind::Timeout),
        1 => Just(Kind::Drop),
    ]
}

fn plan() -> impl Strategy<Value = BlockPlan> {
    (
        prop::sample::select(&["ssh", "snmp", "netconf"][..]),
        prop_oneof![
            Just(OnError::Fail),
            Just(OnError::Continue),
            (1u32..4).prop_map(OnError::Retry),
        ],
        prop::collection::vec(kind(), 0..5),
        any::<bool>(),
    )
        .prop_map(|(protocol, on_error, replies, uses_previous)| BlockPlan {
            protocol,
            on_error,
            replies,
            uses_previous,
        })
}

/// O que o modelo espera.
#[derive(Debug, Default)]
struct Expected {
    bodies: Vec<String>,
    connects: BTreeMap<&'static str, usize>,
    /// Bloco (índice) onde o script para com erro.
    stops_at: Option<usize>,
    /// Bloco -> ok?
    status: Vec<bool>,
}

fn body(i: usize, plans: &[BlockPlan], status: &[bool]) -> String {
    if plans[i].uses_previous && i > 0 {
        // O bloco anterior respondeu `r<i-1>` se deu certo, ou nada.
        let prev = if status[i - 1] {
            format!("r{}", i - 1)
        } else {
            String::new()
        };
        format!("b{i} [{prev}]")
    } else {
        format!("b{i}")
    }
}

fn model(plans: &[BlockPlan]) -> Expected {
    let mut exp = Expected::default();
    let mut open: BTreeMap<&str, bool> = BTreeMap::new();
    for (i, p) in plans.iter().enumerate() {
        let attempts = match p.on_error {
            OnError::Retry(n) => n + 1,
            _ => 1,
        };
        let mut ok = false;
        for a in 0..attempts as usize {
            if !open.get(p.protocol).copied().unwrap_or(false) {
                *exp.connects.entry(p.protocol).or_default() += 1;
                open.insert(p.protocol, true);
            }
            exp.bodies.push(body(i, plans, &exp.status));
            match p.replies.get(a).copied().unwrap_or(Kind::Ok) {
                Kind::Ok => {
                    ok = true;
                    break;
                }
                Kind::Device => {}
                Kind::Timeout | Kind::Drop => {
                    open.insert(p.protocol, false);
                }
            }
        }
        exp.status.push(ok);
        if !ok && p.on_error != OnError::Continue {
            exp.stops_at = Some(i);
            break;
        }
    }
    exp
}

fn script(plans: &[BlockPlan]) -> String {
    let mut out = String::new();
    for (i, p) in plans.iter().enumerate() {
        let on_error = match p.on_error {
            OnError::Fail => String::new(),
            OnError::Continue => " on_error=\"continue\"".to_owned(),
            OnError::Retry(n) => format!(" on_error=\"retry({n})\""),
        };
        let content = if p.uses_previous && i > 0 {
            format!("b{i} [{{{{ v{}.raw }}}}]", i - 1)
        } else {
            format!("b{i}")
        };
        out.push_str(&format!(
            "<{tag} as=\"v{i}\"{on_error}>{content}</{tag}>\n",
            tag = p.protocol
        ));
    }
    out
}

fn input() -> RunInput {
    RunInput {
        backup: false,
        device: Device::new("r1", "192.0.2.1", "generic"),
        credential: Credential {
            name: "c".to_owned(),
            kind: CredentialKind::Password {
                username: "u".to_owned(),
                password: Secret::new("p"),
                enable: None,
            },
        },
        credentials: BTreeMap::new(),
        vars: Vars::new(),
    }
}

fn drivers() -> Arc<Drivers> {
    static DRIVERS: std::sync::OnceLock<Arc<Drivers>> = std::sync::OnceLock::new();
    DRIVERS
        .get_or_init(|| Arc::new(Drivers::builtin().unwrap()))
        .clone()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(
        std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(400)
    ))]

    #[test]
    fn engine_matches_model(plans in prop::collection::vec(plan(), 1..12)) {
        let expected = model(&plans);
        let source = script(&plans);

        let log = Arc::new(Mutex::new(MockLog::default()));
        let attempts: Arc<Mutex<BTreeMap<usize, usize>>> = Arc::default();
        let mut engine = Engine::new(drivers(), EngineConfig::default());
        for tag in ["ssh", "snmp", "netconf"] {
            let plans = plans.clone();
            let attempts = attempts.clone();
            let proto = MockProtocol::new(tag, log.clone(), move |c| {
                let i: usize = c.body[1..].split(' ').next().unwrap().parse().unwrap();
                let mut a = attempts.lock().unwrap();
                let n = a.entry(i).or_default();
                let kind = plans[i].replies.get(*n).copied().unwrap_or(Kind::Ok);
                *n += 1;
                match kind {
                    Kind::Ok => Reply::ok(format!("r{i}")),
                    Kind::Device => Reply::Device("% erro".to_owned()),
                    Kind::Timeout => Reply::Timeout,
                    Kind::Drop => Reply::Drop,
                }
            });
            engine.register_transport(tag, Arc::new(move || proto.session()));
        }

        let parsed = pongate_script::parse(&source).unwrap();
        let input = input();
        let result = runtime().block_on(engine.run(&parsed, &input, |_| {}));

        let log = log.lock().unwrap();
        log.assert_clean();
        prop_assert_eq!(log.bodies(), expected.bodies.clone(), "script:\n{}", source);
        for tag in ["ssh", "snmp", "netconf"] {
            prop_assert_eq!(
                log.connects(tag),
                expected.connects.get(tag).copied().unwrap_or(0),
                "{} connections in:\n{}", tag, source
            );
            prop_assert_eq!(log.connects(tag), log.closes(tag));
        }
        match (result, expected.stops_at) {
            (Ok(report), None) => {
                prop_assert_eq!(report.blocks.len(), plans.len());
                for (i, ok) in expected.status.iter().enumerate() {
                    let v = &report.vars[&format!("v{i}")];
                    if *ok {
                        prop_assert_eq!(&v["raw"], &serde_json::json!(format!("r{i}")));
                        prop_assert_eq!(&v["status"], "ok");
                    } else {
                        prop_assert_eq!(&v["status"], "failed");
                        prop_assert!(v["error"].is_string());
                    }
                }
                prop_assert_eq!(report.all_ok(), expected.status.iter().all(|s| *s));
            }
            (Err(EngineError::Block { line, .. }), Some(i)) => {
                prop_assert_eq!(line, i + 1, "script:\n{}", source);
            }
            (other, stops) => {
                prop_assert!(false, "engine: {:?}, model stops at {:?}\n{}", other.map(|r| r.blocks.len()), stops, source);
            }
        }
    }
}
