//! `pongate run` de ponta a ponta: binário real contra o SSH falso.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::process::Command;

use pongate_testkit::{
    FakeSnmpAgent, FakeSshServer, FakeTelnetServer, SnmpAgentOptions, SshServerOptions,
    TelnetServerOptions,
};

fn example(name: &str) -> String {
    format!("{}/../../examples/{name}", env!("CARGO_MANIFEST_DIR"))
}

#[tokio::test(flavor = "multi_thread")]
async fn run_example_against_fake_cisco() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let port = server.port.to_string();
    let script = example("cisco_vlan.pg");

    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_pongate"))
            .args([
                "run",
                &script,
                "--no-history",
                "--host",
                "127.0.0.1",
                "--port",
                &port,
                "--name",
                "sw01",
                "--platform",
                "cisco_ios",
                "-u",
                "admin",
                "--host-key",
                "accept-any",
                "--var",
                "vlan=120",
                "--json",
            ])
            .env("PONGATE_PASSWORD", "cisco")
            .env("PONGATE_ENABLE_PASSWORD", "enable123")
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["device"], "sw01");
    assert_eq!(report["vars"]["model"], "WS-C3850-24T");
    assert!(
        report["vars"]["vlans"]["raw"]
            .as_str()
            .unwrap()
            .contains("120  CUSTOMER_SW01")
    );
    assert!(
        stderr.contains("sw01 (WS-C3850-24T): VLAN 120 criada"),
        "{stderr}"
    );
    assert!(!stdout.contains("enable123") && !stderr.contains("enable123"));
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_exits_with_failure() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let port = server.port.to_string();
    let script = example("cisco_vlan.pg");

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("hist.db");

    let (output, history) = tokio::task::spawn_blocking(move || {
        let output = Command::new(env!("CARGO_BIN_EXE_pongate"))
            .args([
                "run",
                &script,
                "--host",
                "127.0.0.1",
                "--port",
                &port,
                "--platform",
                "cisco_ios",
                "-u",
                "admin",
                "--host-key",
                "accept-any",
                "--trigger",
                "schedule",
                "--trigger-name",
                "noturno",
            ])
            .env("PONGATE_PASSWORD", "errada")
            .env("PONGATE_DB", &db)
            .output()
            .unwrap();
        let history = Command::new(env!("CARGO_BIN_EXE_pongate"))
            .args(["history", "show", "last", "--json"])
            .env("PONGATE_DB", &db)
            .output()
            .unwrap();
        (output, history)
    })
    .await
    .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("falha de autenticação"), "{stderr}");
    assert!(!stderr.contains("errada"));

    // A falha também fica no histórico, com a origem informada.
    let stdout = String::from_utf8_lossy(&history.stdout);
    assert!(history.status.success(), "{stdout}");
    assert!(!stdout.contains("errada"));
    let run: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(run["status"], "failed");
    assert_eq!(run["trigger"], "schedule");
    assert_eq!(run["trigger_name"], "noturno");
    assert_eq!(run["script"]["name"], "cisco_vlan.pg");
    assert!(
        run["error"]
            .as_str()
            .unwrap()
            .contains("falha de autenticação")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ssh_and_telnet_in_the_same_script() {
    let ssh = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let telnet = FakeTelnetServer::start(TelnetServerOptions::default())
        .await
        .unwrap();
    let (ssh_port, telnet_port) = (ssh.port.to_string(), telnet.port.to_string());
    let script = example("telnet_ssh.pg");

    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_pongate"))
            .args([
                "run",
                &script,
                "--no-history",
                "--host",
                "127.0.0.1",
                "--port",
                &ssh_port,
                "--telnet-port",
                &telnet_port,
                "--name",
                "sw01",
                "--platform",
                "cisco_ios",
                "-u",
                "admin",
                "--host-key",
                "accept-any",
                "--var",
                "vlan=130",
                "--json",
            ])
            .env("PONGATE_PASSWORD", "cisco")
            .env("PONGATE_ENABLE_PASSWORD", "enable123")
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(
        report["vars"]["vlans"]["raw"]
            .as_str()
            .unwrap()
            .contains("130  WS_C3850_24T")
    );
    assert!(telnet.commands().contains(&"vlan 130".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn netconf_example_against_fake_server() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let port = server.port.to_string();
    let script = example("netconf.pg");

    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_pongate"))
            .args([
                "run",
                &script,
                "--no-history",
                "--host",
                "127.0.0.1",
                "--port",
                &port,
                "--netconf-port",
                &port,
                "--name",
                "r1",
                "--platform",
                "cisco_ios",
                "-u",
                "admin",
                "--host-key",
                "accept-any",
                "--var",
                "iface=GigabitEthernet2",
                "--json",
            ])
            .env("PONGATE_PASSWORD", "cisco")
            .output()
            .unwrap()
    })
    .await
    .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let ifaces = report["vars"]["cfg"]["structured"]["interfaces"]["interface"]
        .as_array()
        .unwrap();
    assert!(ifaces.iter().any(|i| i["name"] == "GigabitEthernet2"
        && i["description"] == "gerenciado pelo pongate (WS-C3850-24T)"));
    assert!(stderr.contains("r1: 2 interfaces; hostname R1"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn snmp_only_script_with_community_from_env() {
    let agent = FakeSnmpAgent::start(SnmpAgentOptions::default())
        .await
        .unwrap();
    let port = agent.port.to_string();
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("snmp.pg");
    std::fs::write(
        &script,
        "<snmp op=\"walk\" as=\"ifaces\">1.3.6.1.2.1.2.2.1.2</snmp>\n",
    )
    .unwrap();
    let script = script.to_string_lossy().into_owned();

    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_pongate"))
            .args([
                "run",
                &script,
                "--host",
                "127.0.0.1",
                "--snmp-port",
                &port,
                "--json",
            ])
            .env("PONGATE_SNMP_COMMUNITY", "public")
            .env("PONGATE_DB", dir.path().join("inv.db"))
            .env_remove("PONGATE_USERNAME")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        report["vars"]["ifaces"]["structured"]["by_index"]["2"],
        "GigabitEthernet2"
    );
    assert!(
        stderr.contains("1.3.6.1.2.1.2.2.1.2.3 = STRING: \"GigabitEthernet3\""),
        "{stderr}"
    );
}

/// Senha escrita no script: vai para o equipamento, mas nunca aparece no
/// terminal, no relatório JSON, no histórico (nem no texto do script
/// guardado) ou nos erros.
#[tokio::test(flavor = "multi_thread")]
async fn passwords_in_the_script_never_show_up() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let port = server.port.to_string();
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("senhas.pg");
    std::fs::write(
        &script,
        r#"<secrets>
  api = Tok3n-API-1
</secrets>
<vars>
  snmp_community = C0mmunity-RW
</vars>
<ssh as="ver" password="Login-P4ss">show version</ssh>
<log>community {{ snmp_community }} token {{ api }}</log>
<set var="eco" value="{{ api }}"/>
<ssh>show {{ snmp_community }}</ssh>
"#,
    )
    .unwrap();
    let script = script.to_string_lossy().into_owned();
    let db = dir.path().join("h.db");

    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_pongate"))
            .args([
                "run",
                &script,
                "--host",
                "127.0.0.1",
                "--port",
                &port,
                "--name",
                "sw01",
                "--platform",
                "cisco_ios",
                "-u",
                "admin",
                "--host-key",
                "accept-any",
                "--json",
            ])
            .env("PONGATE_DB", &db)
            .env("PONGATE_ADAPTERS_DIR", db.with_file_name("adapters"))
            .env("PONGATE_PASSWORD", "cisco")
            .env("PONGATE_ENABLE_PASSWORD", "enable123")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("community *** token ***"),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let id = stderr
        .lines()
        .find_map(|l| l.strip_prefix("histórico: execução "))
        .and_then(|l| l.split_whitespace().next())
        .unwrap()
        .to_owned();
    let show = Command::new(env!("CARGO_BIN_EXE_pongate"))
        .args(["history", "show", &id, "--json"])
        .env("PONGATE_DB", dir.path().join("h.db"))
        .output()
        .unwrap();
    let history = String::from_utf8_lossy(&show.stdout).into_owned();
    assert!(history.contains("community *** token ***"), "{history}");
    // A senha de login do servidor falso ("cisco") aparece no `show version`
    // como nome do fabricante, então fica de fora da conferência.
    for secret in ["Tok3n-API-1", "C0mmunity-RW", "Login-P4ss", "enable123"] {
        assert!(!stdout.contains(secret), "{secret} no stdout:\n{stdout}");
        assert!(!stderr.contains(secret), "{secret} no stderr:\n{stderr}");
        assert!(
            !history.contains(secret),
            "{secret} no histórico:\n{history}"
        );
    }
}
