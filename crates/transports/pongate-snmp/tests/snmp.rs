//! Transporte SNMP de ponta a ponta contra o agente falso.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::collections::BTreeMap;
use std::time::Duration;

use pongate_core::{
    BlockRequest, Credential, CredentialKind, Error, Secret, Target, Transport, Vars,
};
use pongate_snmp::ber::Value;
use pongate_snmp::{SnmpConfig, SnmpTransport};
use pongate_testkit::{FakeSnmpAgent, SnmpAgentOptions};
use serde_json::json;

fn community(value: &str) -> Credential {
    Credential {
        name: "snmp".to_owned(),
        kind: CredentialKind::SnmpCommunity {
            community: Secret::new(value),
        },
    }
}

fn block(body: &str, attrs: &[(&str, &str)]) -> BlockRequest {
    BlockRequest {
        body: body.to_owned(),
        attrs: attrs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<BTreeMap<_, _>>(),
    }
}

async fn agent(opts: SnmpAgentOptions) -> FakeSnmpAgent {
    FakeSnmpAgent::start(opts).await.unwrap()
}

async fn connected(agent: &FakeSnmpAgent, value: &str) -> SnmpTransport {
    let mut snmp = SnmpTransport::new(SnmpConfig {
        timeout: Duration::from_millis(300),
        retries: 1,
        ..SnmpConfig::default()
    });
    snmp.connect(
        &Target {
            host: "127.0.0.1".to_owned(),
            port: agent.port,
            platform: "generic".to_owned(),
        },
        &community(value),
    )
    .await
    .unwrap();
    snmp
}

#[tokio::test]
async fn get_several_oids_v1_and_v2c() {
    let agent = agent(SnmpAgentOptions::default()).await;
    for version in ["1", "2c"] {
        let mut snmp = connected(&agent, "public").await;
        let out = snmp
            .execute(
                &block(
                    "1.3.6.1.2.1.1.5.0\n.1.3.6.1.2.1.1.3.0\n1.3.6.1.2.1.31.1.1.1.6.1",
                    &[("version", version)],
                ),
                &Vars::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            out.raw,
            "1.3.6.1.2.1.1.5.0 = STRING: \"R1\"\n\
             1.3.6.1.2.1.1.3.0 = Timeticks: (8640000) 1 day, 0:00:00.00\n\
             1.3.6.1.2.1.31.1.1.1.6.1 = Counter64: 4294967296"
        );
        let s = out.structured.unwrap();
        assert_eq!(s["values"]["1.3.6.1.2.1.1.5.0"], json!("R1"));
        assert_eq!(s["varbinds"][1]["type"], json!("Timeticks"));
        assert_eq!(s["varbinds"][1]["value"], json!(8_640_000));
        assert_eq!(s["varbinds"][2]["value"], json!(4_294_967_296u64));
        assert!(s.get("value").is_none());
    }
}

#[tokio::test]
async fn single_get_has_value_and_missing_oid() {
    let agent = agent(SnmpAgentOptions::default()).await;
    let mut snmp = connected(&agent, "public").await;
    let out = snmp
        .execute(&block("1.3.6.1.2.1.1.5.0", &[]), &Vars::new())
        .await
        .unwrap();
    assert_eq!(out.structured.unwrap()["value"], json!("R1"));

    // v2c: OID inexistente vem como marcador, sem erro.
    let out = snmp
        .execute(&block("1.3.6.1.2.1.1.5.7", &[]), &Vars::new())
        .await
        .unwrap();
    let s = out.structured.unwrap();
    assert_eq!(s["varbinds"][0]["type"], json!("noSuchInstance"));
    assert_eq!(s["value"], json!(null));

    // v1: o mesmo vira erro do equipamento.
    let err = snmp
        .execute(
            &block("1.3.6.1.2.1.1.5.7", &[("version", "1")]),
            &Vars::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "device returned an error: noSuchName at OID 1.3.6.1.2.1.1.5.7"
    );
}

#[tokio::test]
async fn walk_and_bulk_walk_a_table() {
    let agent = agent(SnmpAgentOptions::default()).await;
    let mut snmp = connected(&agent, "public").await;
    for (op, version, request) in [
        ("walk", "1", "get-next"),
        ("walk", "2c", "get-next"),
        ("bulk-walk", "2c", "get-bulk"),
    ] {
        let out = snmp
            .execute(
                &block(
                    "1.3.6.1.2.1.2.2.1.2",
                    &[("op", op), ("version", version), ("max_repetitions", "2")],
                ),
                &Vars::new(),
            )
            .await
            .unwrap();
        let s = out.structured.unwrap();
        assert_eq!(
            s["by_index"],
            json!({ "1": "GigabitEthernet1", "2": "GigabitEthernet2", "3": "GigabitEthernet3" }),
            "{op} v{version}"
        );
        assert_eq!(s["varbinds"].as_array().unwrap().len(), 3);
        assert!(agent.requests().contains(&request.to_owned()));
    }

    // Walk num escalar devolve ele mesmo; MAC vira Hex-STRING.
    let out = snmp
        .execute(
            &block("1.3.6.1.2.1.1.5.0\n1.3.6.1.2.1.2.2.1.6", &[("op", "walk")]),
            &Vars::new(),
        )
        .await
        .unwrap();
    let s = out.structured.unwrap();
    assert_eq!(s["values"]["1.3.6.1.2.1.1.5.0"], json!("R1"));
    assert_eq!(
        s["values"]["1.3.6.1.2.1.2.2.1.6.2"],
        json!("00 1A 2B 3C 4D 02")
    );
    assert_eq!(s["varbinds"][0]["index"], json!(""));

    // max_rows corta o walk.
    let out = snmp
        .execute(
            &block("1.3.6.1.2.1.2", &[("op", "bulk-walk"), ("max_rows", "4")]),
            &Vars::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.raw.lines().count(), 4);
}

#[tokio::test]
async fn set_needs_write_community() {
    let agent = agent(SnmpAgentOptions::default()).await;
    let body = "1.3.6.1.2.1.1.5.0 s \"R1-NOVO\"\n1.3.6.1.2.1.2.2.1.7.2 i 2";

    let mut read_only = connected(&agent, "public").await;
    let err = read_only
        .execute(&block(body, &[("op", "set")]), &Vars::new())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("noAccess"), "{err}");

    let mut rw = connected(&agent, "private").await;
    let out = rw
        .execute(&block(body, &[("op", "set")]), &Vars::new())
        .await
        .unwrap();
    assert!(out.raw.contains("R1-NOVO"));
    assert_eq!(
        agent.get("1.3.6.1.2.1.1.5.0"),
        Some(Value::OctetString(b"R1-NOVO".to_vec()))
    );
    assert_eq!(agent.get("1.3.6.1.2.1.2.2.1.7.2"), Some(Value::Integer(2)));

    let err = rw
        .execute(
            &block("1.3.6.1.2.1.1.3.0 t 1", &[("op", "set")]),
            &Vars::new(),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("notWritable at OID 1.3.6.1.2.1.1.3.0"),
        "{err}"
    );
}

#[tokio::test]
async fn lost_packets_are_retried_and_wrong_community_times_out() {
    let agent = agent(SnmpAgentOptions {
        drop_first: 1,
        ..SnmpAgentOptions::default()
    })
    .await;
    let mut snmp = connected(&agent, "public").await;
    let out = snmp
        .execute(&block("1.3.6.1.2.1.1.5.0", &[]), &Vars::new())
        .await
        .unwrap();
    assert!(out.raw.contains("R1"));

    let mut wrong = connected(&agent, "errada").await;
    let err = wrong
        .execute(
            &block(
                "1.3.6.1.2.1.1.5.0",
                &[("timeout", "100ms"), ("retries", "0")],
            ),
            &Vars::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err}");
}

#[tokio::test]
async fn invalid_blocks_and_credentials() {
    let agent = agent(SnmpAgentOptions::default()).await;
    let mut snmp = connected(&agent, "public").await;
    for (body, attrs, expected) in [
        ("", vec![], "requires at least one OID"),
        ("1.3.x", vec![], "invalid OID"),
        ("1.3.6.1", vec![("op", "explode")], "unknown op"),
        (
            "1.3.6.1",
            vec![("op", "bulk-walk"), ("version", "1")],
            "v2c",
        ),
        ("1.3.6.1", vec![("version", "3")], "SNMPv3"),
        ("1.3.6.1", vec![("community", "x")], "`community`"),
    ] {
        let err = snmp
            .execute(&block(body, &attrs), &Vars::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains(expected), "{err}");
    }

    let mut other = SnmpTransport::new(SnmpConfig::default());
    let err = other
        .connect(
            &Target {
                host: "127.0.0.1".to_owned(),
                port: agent.port,
                platform: "generic".to_owned(),
            },
            &Credential {
                name: "noc".to_owned(),
                kind: CredentialKind::Password {
                    username: "a".to_owned(),
                    password: Secret::new("b"),
                    enable: None,
                },
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
    assert!(!other.is_connected());
}
