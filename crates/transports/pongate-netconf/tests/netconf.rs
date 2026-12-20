//! Transporte NETCONF de ponta a ponta contra o servidor falso (subsistema
//! `netconf` do servidor SSH do testkit).

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::collections::BTreeMap;
use std::time::Duration;

use pongate_core::{
    BlockRequest, Credential, CredentialKind, Error, Secret, Target, Transport, Vars,
};
use pongate_netconf::{NetconfConfig, NetconfTransport};
use pongate_ssh::{HostKeyPolicy, SshConfig};
use pongate_testkit::{FakeSshServer, NetconfOptions, SshServerOptions};
use serde_json::json;

fn credential(pass: &str) -> Credential {
    Credential {
        name: "lab".to_owned(),
        kind: CredentialKind::Password {
            username: "admin".to_owned(),
            password: Secret::new(pass),
            enable: None,
        },
    }
}

fn target(server: &FakeSshServer) -> Target {
    Target {
        host: "127.0.0.1".to_owned(),
        port: server.port,
        platform: "generic".to_owned(),
    }
}

fn transport() -> NetconfTransport {
    NetconfTransport::new(NetconfConfig {
        ssh: SshConfig {
            connect_timeout: Duration::from_secs(10),
            command_timeout: Duration::from_secs(10),
            host_key: HostKeyPolicy::AcceptAny,
        },
        rpc_timeout: Duration::from_secs(10),
    })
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

async fn server(netconf: NetconfOptions) -> FakeSshServer {
    FakeSshServer::start(SshServerOptions {
        netconf: Some(netconf),
        ..SshServerOptions::default()
    })
    .await
    .unwrap()
}

async fn connected(server: &FakeSshServer) -> NetconfTransport {
    let mut nc = transport();
    nc.connect(&target(server), &credential("cisco"))
        .await
        .unwrap();
    nc
}

const IFACES: &str = r#"<interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces"/>"#;

#[tokio::test]
async fn get_config_returns_structured_data() {
    for base_11 in [true, false] {
        let server = server(NetconfOptions {
            base_11,
            ..NetconfOptions::default()
        })
        .await;
        let mut nc = connected(&server).await;
        assert!(
            nc.capabilities()
                .iter()
                .any(|c| c.contains("candidate:1.0"))
        );

        let out = nc
            .execute(&block(IFACES, &[("op", "get-config")]), &Vars::new())
            .await
            .unwrap();
        assert!(out.raw.starts_with("<?xml"), "{}", out.raw);
        assert!(out.raw.contains("<rpc-reply"));
        let data = out.structured.unwrap();
        assert_eq!(data["system"]["hostname"], json!("R1"), "{data}");
        assert_eq!(
            data["interfaces"]["interface"][0]["name"],
            json!("GigabitEthernet1")
        );
        assert_eq!(
            data["interfaces"]["interface"][0]["description"],
            json!("uplink")
        );
        nc.close().await.unwrap();
        assert!(!nc.is_connected());
        assert_eq!(server.netconf_rpcs(), ["get-config", "close-session"]);
    }
}

#[tokio::test]
async fn candidate_edit_commit_and_get() {
    let server = server(NetconfOptions::default()).await;
    let mut nc = connected(&server).await;
    let run =
        |body: &'static str, attrs: &'static [(&'static str, &'static str)]| block(body, attrs);

    let ok = nc
        .execute(
            &run("", &[("op", "lock"), ("target", "candidate")]),
            &Vars::new(),
        )
        .await
        .unwrap();
    assert_eq!(ok.structured, Some(json!({ "ok": true })));

    nc.execute(
        &run(
            r#"<interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
                 <interface><name>GigabitEthernet3</name><description>cliente &amp; cia</description></interface>
               </interfaces>"#,
            &[("op", "edit-config"), ("target", "candidate")],
        ),
        &Vars::new(),
    )
    .await
    .unwrap();

    // Ainda não está no running.
    let running = nc
        .execute(&run("", &[("op", "get-config")]), &Vars::new())
        .await
        .unwrap();
    assert!(!running.raw.contains("GigabitEthernet3"));

    nc.execute(&run("", &[("op", "validate")]), &Vars::new())
        .await
        .unwrap();
    nc.execute(&run("", &[("op", "commit")]), &Vars::new())
        .await
        .unwrap();
    nc.execute(
        &run("", &[("op", "unlock"), ("target", "candidate")]),
        &Vars::new(),
    )
    .await
    .unwrap();

    let state = nc
        .execute(&run("", &[("op", "get")]), &Vars::new())
        .await
        .unwrap();
    let data = state.structured.unwrap();
    assert_eq!(data["system-state"]["uptime"], json!("86400"));
    let ifaces = data["interfaces"]["interface"].as_array().unwrap();
    assert!(
        ifaces
            .iter()
            .any(|i| i["name"] == "GigabitEthernet3" && i["description"] == "cliente & cia"),
        "{ifaces:?}"
    );
}

#[tokio::test]
async fn rpc_error_is_device_error_and_session_survives() {
    let server = server(NetconfOptions::default()).await;
    let mut first = connected(&server).await;
    let mut second = connected(&server).await;

    first
        .execute(&block("", &[("op", "lock")]), &Vars::new())
        .await
        .unwrap();
    let err = second
        .execute(&block("", &[("op", "lock")]), &Vars::new())
        .await
        .unwrap_err();
    match &err {
        Error::Device(msg) => assert!(msg.starts_with("lock-denied: Lock failed"), "{msg}"),
        other => panic!("{other}"),
    }
    assert!(second.is_connected());

    let err = second
        .execute(&block("<invalid/>", &[("op", "edit-config")]), &Vars::new())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Device(_)), "{err}");

    // Fechar a primeira sessão solta o lock.
    first.close().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    second
        .execute(&block("", &[("op", "lock")]), &Vars::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn free_rpc_and_capabilities() {
    let server = server(NetconfOptions::default()).await;
    let mut nc = connected(&server).await;
    let out = nc
        .execute(
            &block(r#"<echo xmlns="urn:example">oi</echo>"#, &[]),
            &Vars::new(),
        )
        .await
        .unwrap();
    assert_eq!(out.structured, Some(json!({ "echoed": "oi" })));

    let caps = nc
        .execute(&block("", &[("op", "capabilities")]), &Vars::new())
        .await
        .unwrap();
    let caps = caps.structured.unwrap();
    assert_eq!(caps["session_id"], json!("1"));
    assert!(
        caps["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("urn:ietf:params:netconf:base:1.1"))
    );

    let err = nc
        .execute(&block("<reboot/>", &[]), &Vars::new())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("operation-not-supported"), "{err}");

    let err = nc
        .execute(&block("", &[("op", "get"), ("modo", "x")]), &Vars::new())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("`modo`"), "{err}");
}

#[tokio::test]
async fn wrong_password_and_missing_subsystem() {
    let server = server(NetconfOptions::default()).await;
    let mut nc = transport();
    let err = nc
        .connect(&target(&server), &credential("errada"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Auth { .. }), "{err}");

    let no_netconf = FakeSshServer::start(SshServerOptions {
        netconf: None,
        ..SshServerOptions::default()
    })
    .await
    .unwrap();
    let mut nc = NetconfTransport::new(NetconfConfig {
        ssh: SshConfig {
            connect_timeout: Duration::from_secs(2),
            command_timeout: Duration::from_secs(2),
            host_key: HostKeyPolicy::AcceptAny,
        },
        rpc_timeout: Duration::from_secs(2),
    });
    let err = nc
        .connect(&target(&no_netconf), &credential("cisco"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err}");
    assert!(!nc.is_connected());
}
