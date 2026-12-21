//! Inventário pela CLI: cofre, credencial, grupo, equipamento e
//! `pongate run --device` contra o SSH falso.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::path::Path;
use std::process::{Command, Output};

use pongate_testkit::{FakeSnmpAgent, FakeSshServer, SnmpAgentOptions, SshServerOptions};

fn pongate(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pongate"));
    command
        .args(args)
        .env("PONGATE_DB", dir.join("inv.db"))
        .env("PONGATE_MASTER_KEY_FILE", dir.join("master.key"))
        .env_remove("PONGATE_MASTER_KEY")
        .env_remove("PONGATE_PASSWORD")
        .env_remove("PONGATE_ENABLE_PASSWORD")
        .env_remove("PONGATE_USERNAME")
        .env_remove("PONGATE_SNMP_COMMUNITY");
    for (k, v) in envs {
        command.env(k, v);
    }
    command.output().unwrap()
}

fn ok(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> String {
    let out = pongate(dir, args, envs);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "{args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stdout
}

fn fails(dir: &Path, args: &[&str]) -> String {
    let out = pongate(dir, args, &[]);
    assert!(!out.status.success(), "{args:?} deveria falhar");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn run_device_from_inventory() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let port = server.port.to_string();
    let dir = tempfile::tempdir().unwrap();
    let script = format!(
        "{}/../../examples/cisco_vlan.pg",
        env!("CARGO_MANIFEST_DIR")
    );
    let d = dir.path().to_owned();

    let (stdout, db) = tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        ok(d, &["vault", "init"], &[]);
        assert!(fails(d, &["vault", "init"]).contains("não será sobrescrita"));

        ok(
            d,
            &["credential", "add", "noc", "-u", "admin"],
            &[
                ("PONGATE_PASSWORD", "cisco"),
                ("PONGATE_ENABLE_PASSWORD", "enable123"),
            ],
        );
        ok(
            d,
            &[
                "group",
                "add",
                "lab",
                "--credential",
                "noc",
                "--var",
                "vlan=130",
            ],
            &[],
        );
        ok(
            d,
            &[
                "device",
                "add",
                "sw01",
                "--host",
                "127.0.0.1",
                "--platform",
                "cisco_ios",
                "--port",
                &format!("ssh={port}"),
                "--group",
                "lab",
            ],
            &[],
        );

        let show = ok(d, &["device", "show", "sw01", "--json"], &[]);
        let show: serde_json::Value = serde_json::from_str(&show).unwrap();
        assert_eq!(show["credential"], "noc");
        assert_eq!(show["credential_source"], "group:lab");
        assert_eq!(show["device"]["vars"]["vlan"], 130);

        // A variável do grupo chega no script como `device.vars.vlan`; a do
        // `--var` continua valendo para `vlan`.
        let stdout = ok(
            d,
            &[
                "run",
                &script,
                "--device",
                "sw01",
                "--host-key",
                "accept-any",
                "--var",
                "vlan=140",
                "--json",
            ],
            &[],
        );

        // Sem a chave certa o run não decifra a credencial.
        let wrong = pongate(
            d,
            &[
                "run",
                &script,
                "--device",
                "sw01",
                "--host-key",
                "accept-any",
            ],
            &[(
                "PONGATE_MASTER_KEY",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            )],
        );
        assert!(!wrong.status.success());
        assert!(String::from_utf8_lossy(&wrong.stderr).contains("não confere"));

        assert!(fails(d, &["group", "remove", "lab"]).contains("em uso"));
        assert!(
            fails(d, &["device", "add", "x", "--host", "h", "--group", "nada"])
                .contains("não existe")
        );

        let yaml = ok(d, &["inventory", "export"], &[]);
        assert!(
            yaml.contains("credential: noc") && !yaml.contains("cisco\n"),
            "{yaml}"
        );

        // Histórico: a execução com --device ficou gravada, com os passos.
        let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let id = report["history_id"].as_str().unwrap().to_owned();
        let list = ok(d, &["history", "list", "--device", "sw01"], &[]);
        assert!(
            list.contains(&id[..17]) && list.contains("cisco_vlan.pg"),
            "{list}"
        );
        assert!(ok(d, &["history", "list", "--status", "failed"], &[]).contains("nenhuma"));
        let show = ok(d, &["history", "show", &id[..17], "--json"], &[]);
        let run: serde_json::Value = serde_json::from_str(&show).unwrap();
        assert_eq!(run["id"], id.as_str());
        assert_eq!(run["status"], "ok");
        assert_eq!(run["trigger"], "manual");
        assert_eq!(run["device"]["name"], "sw01");
        assert_eq!(run["credential"], "noc");
        assert_eq!(run["input_vars"]["vlan"], 140);
        let steps = run["steps"].as_array().unwrap();
        let blocks: Vec<_> = steps.iter().filter(|s| s["kind"] == "block").collect();
        assert_eq!(
            blocks.len() as u64,
            run["blocks"]["total"].as_u64().unwrap()
        );
        assert!(blocks.iter().all(|b| b["status"] == "ok"));
        assert!(
            blocks
                .iter()
                .any(|b| b["request"].as_str().unwrap().contains("vlan 140"))
        );
        let text = ok(d, &["history", "show"], &[]);
        assert!(
            text.contains("status     ok") && text.contains("passos"),
            "{text}"
        );
        assert!(ok(d, &["history", "prune", "--older-than", "1d"], &[]).starts_with("0 "));

        (stdout, std::fs::read(d.join("inv.db")).unwrap())
    })
    .await
    .unwrap();

    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["device"], "sw01");
    assert_eq!(report["vars"]["vlan"], 140);
    assert!(
        report["vars"]["vlans"]["raw"]
            .as_str()
            .unwrap()
            .contains("140  CUSTOMER_SW01")
    );
    assert!(!stdout.contains("enable123"));
    assert!(!db.windows(9).any(|w| w == b"enable123"));
}

#[tokio::test(flavor = "multi_thread")]
async fn snmp_credential_per_protocol() {
    let ssh = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let agent = FakeSnmpAgent::start(SnmpAgentOptions::default())
        .await
        .unwrap();
    let (ssh_port, snmp_port) = (ssh.port, agent.port);
    let dir = tempfile::tempdir().unwrap();
    let script = format!("{}/../../examples/snmp.pg", env!("CARGO_MANIFEST_DIR"));
    let d = dir.path().to_owned();

    let (stdout, stderr) = tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        ok(d, &["vault", "init"], &[]);
        ok(
            d,
            &["credential", "add", "noc", "-u", "admin"],
            &[
                ("PONGATE_PASSWORD", "cisco"),
                ("PONGATE_ENABLE_PASSWORD", "enable123"),
            ],
        );
        ok(
            d,
            &["credential", "add", "snmp-rw", "--type", "snmp-community"],
            &[("PONGATE_SNMP_COMMUNITY", "private")],
        );
        ok(
            d,
            &["group", "add", "core", "--credential-for", "snmp=snmp-rw"],
            &[],
        );
        ok(
            d,
            &[
                "device",
                "add",
                "r1",
                "--host",
                "127.0.0.1",
                "--platform",
                "cisco_ios",
                "--credential",
                "noc",
                "--group",
                "core",
                "--port",
                &format!("ssh={ssh_port}"),
                "--port",
                &format!("snmp={snmp_port}"),
            ],
            &[],
        );
        let show = ok(d, &["device", "show", "r1", "--json"], &[]);
        let show: serde_json::Value = serde_json::from_str(&show).unwrap();
        assert_eq!(
            show["protocol_credentials"]["snmp"],
            serde_json::json!({ "credential": "snmp-rw", "source": "group:core" })
        );
        let list = ok(d, &["credential", "list", "--json"], &[]);
        assert!(list.contains("snmp-rw"), "{list}");
        assert!(
            fails(d, &["credential", "remove", "snmp-rw"]).contains("em uso"),
            "credencial usada só por protocolo também conta"
        );
        assert!(
            fails(
                d,
                &["device", "edit", "r1", "--credential-for", "snmp=nada"]
            )
            .contains("não existe")
        );

        let out = pongate(
            d,
            &[
                "run",
                &script,
                "--device",
                "r1",
                "--host-key",
                "accept-any",
                "--json",
            ],
            &[],
        );
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
        (stdout, stderr)
    })
    .await
    .unwrap();

    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        report["vars"]["sys"]["structured"]["values"]["1.3.6.1.2.1.1.5.0"],
        "R1"
    );
    assert!(
        stderr.contains("R1: 3 interfaces, uptime 86400 s"),
        "{stderr}"
    );
    assert!(
        ssh.commands()
            .contains(&"snmp-server location SP-DC1 (3 interfaces)".to_owned())
    );
    assert_eq!(
        agent.get("1.3.6.1.2.1.1.4.0"),
        Some(pongate_snmp::ber::Value::OctetString(
            b"noc@example.com".to_vec()
        ))
    );
    assert!(!stdout.contains("private") && !stderr.contains("private"));
}

#[test]
fn device_kinds_from_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();

    let list = ok(d, &["kind", "list"], &[]);
    for name in ["router", "switch", "olt", "firewall", "embutido"] {
        assert!(list.contains(name), "{list}");
    }

    ok(
        d,
        &[
            "kind",
            "add",
            "olt_xgs",
            "--label",
            "OLT XGS-PON",
            "--description",
            "10G",
        ],
        &[],
    );
    assert!(fails(d, &["kind", "add", "OLT", "--label", "x"]).contains("nome de tipo inválido"));
    assert!(fails(d, &["kind", "remove", "olt"]).contains("embutido"));
    ok(d, &["kind", "edit", "olt_xgs", "--label", "OLT 10G"], &[]);

    ok(d, &["group", "add", "olts", "--kind", "olt"], &[]);
    ok(
        d,
        &[
            "device", "add", "olt1", "--host", "10.0.0.1", "--group", "olts",
        ],
        &[],
    );
    ok(
        d,
        &[
            "device", "add", "olt2", "--host", "10.0.0.2", "--kind", "olt_xgs",
        ],
        &[],
    );
    ok(
        d,
        &[
            "device", "add", "r1", "--host", "10.0.0.3", "--kind", "router",
        ],
        &[],
    );
    assert!(
        fails(d, &["device", "add", "x", "--host", "x", "--kind", "nope"]).contains("não existe")
    );

    // Filtro pelo tipo efetivo (olt1 herda do grupo).
    let olts = ok(d, &["device", "list", "--kind", "olt"], &[]);
    assert!(
        olts.contains("olt1") && !olts.contains("olt2") && !olts.contains("r1"),
        "{olts}"
    );
    let json: serde_json::Value = serde_json::from_str(&ok(
        d,
        &["device", "list", "--kind", "olt_xgs", "--json"],
        &[],
    ))
    .unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1);
    assert!(fails(d, &["device", "list", "--kind", "nope"]).contains("não existe"));

    let show = ok(d, &["kind", "show", "olt_xgs"], &[]);
    assert!(
        show.contains("OLT 10G") && show.contains("equipamento olt2"),
        "{show}"
    );
    assert!(fails(d, &["kind", "remove", "olt_xgs"]).contains("em uso"));

    // Tirar o tipo próprio e trocar.
    ok(d, &["device", "edit", "olt2", "--unset-kind"], &[]);
    ok(d, &["kind", "remove", "olt_xgs"], &[]);
    ok(d, &["device", "edit", "r1", "--kind", "switch"], &[]);
    let show = ok(d, &["device", "show", "r1"], &[]);
    assert!(show.contains("switch"), "{show}");

    // Export/import levam tipos e o `kind` dos grupos.
    ok(d, &["kind", "add", "dwdm", "--label", "DWDM"], &[]);
    let exported = ok(d, &["inventory", "export"], &[]);
    assert!(
        exported.contains("dwdm") && exported.contains("kind: olt"),
        "{exported}"
    );
}

/// Id gravado no histórico, da linha `histórico: execução <id> (...)`.
fn history_id(stderr: &str) -> String {
    stderr
        .lines()
        .find_map(|l| l.strip_prefix("histórico: execução "))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn transaction_backup_and_rollback() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let port = server.port.to_string();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_owned();
    let change = d.join("change.pg");
    std::fs::write(
        &change,
        r#"<transaction backup="true">
  <netconf op="edit-config">
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
      <interface><name>GigabitEthernet2</name><description>{{ desc }}</description></interface>
    </interfaces>
  </netconf>
  <verify>
    <netconf op="get-config" as="now"/>
    <ssh>show {{ check }}</ssh>
  </verify>
</transaction>
"#,
    )
    .unwrap();
    let read = d.join("read.pg");
    std::fs::write(
        &read,
        r#"<netconf op="get-config" as="cfg"/>
<log>{{ cfg.raw }}</log>"#,
    )
    .unwrap();

    tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        let change = change.to_str().unwrap();
        let read = read.to_str().unwrap();
        ok(d, &["vault", "init"], &[]);
        ok(
            d,
            &["credential", "add", "noc", "-u", "admin"],
            &[
                ("PONGATE_PASSWORD", "cisco"),
                ("PONGATE_ENABLE_PASSWORD", "enable123"),
            ],
        );
        ok(
            d,
            &[
                "device",
                "add",
                "r1",
                "--host",
                "127.0.0.1",
                "--platform",
                "cisco_ios",
                "--port",
                &format!("ssh={port}"),
                "--port",
                &format!("netconf={port}"),
                "--credential",
                "noc",
            ],
            &[],
        );
        let host_key = ["--host-key", "accept-any"];
        let run = |vars: &[&str]| {
            let mut args = vec!["run", change, "--device", "r1"];
            args.extend(host_key);
            for v in vars {
                args.extend(["--var", v]);
            }
            pongate(d, &args, &[])
        };

        // A verificação falha: a transação volta e a execução fica desfeita.
        let failed = run(&["desc=errada", "check=interfaces falha"]);
        assert!(!failed.status.success());
        let stdout = String::from_utf8_lossy(&failed.stdout);
        let stderr = String::from_utf8_lossy(&failed.stderr);
        assert!(
            stdout.contains("<transaction> falhou, desfazendo"),
            "{stdout}\n{stderr}"
        );
        assert!(stderr.contains("(rolled_back)"), "{stderr}");
        let listed = ok(d, &["history", "list", "--status", "rolled_back"], &[]);
        assert!(listed.contains("desfeita"), "{listed}");

        // Agora dá certo, com backup antes.
        let applied = run(&["desc=uplink-novo", "check=clock"]);
        let stderr = String::from_utf8_lossy(&applied.stderr).into_owned();
        assert!(applied.status.success(), "{stderr}");
        let id = history_id(&stderr);
        let show = ok(d, &["history", "show", &id], &[]);
        assert!(show.contains("backup 1   via netconf"), "{show}");
        assert!(
            show.contains("<transaction> transação confirmada"),
            "{show}"
        );
        let backup = ok(d, &["history", "backup", &id], &[]);
        assert!(backup.contains("<interfaces"), "{backup}");
        assert!(!backup.contains("uplink-novo"), "{backup}");

        let mut args = vec!["rollback", id.as_str(), "--diff"];
        args.extend(host_key);
        let diff = ok(d, &args, &[]);
        assert!(diff.contains("uplink-novo"), "{diff}");
        assert!(diff.contains("linha(s) diferente(s)"), "{diff}");

        // Sem terminal e sem --yes, não mexe em nada.
        let mut args = vec!["rollback", id.as_str()];
        args.extend(host_key);
        let refused = pongate(d, &args, &[]);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));

        args.push("--yes");
        let restored = pongate(d, &args, &[]);
        let stdout = String::from_utf8_lossy(&restored.stdout);
        let stderr = String::from_utf8_lossy(&restored.stderr);
        assert!(restored.status.success(), "{stdout}\n{stderr}");
        assert!(
            stdout.contains("voltou à configuração do backup"),
            "{stdout}"
        );
        let rollback_id = history_id(&stderr);
        let show = ok(d, &["history", "show", &rollback_id], &[]);
        assert!(
            show.contains(&format!("rollback   da execução {id}")),
            "{show}"
        );

        let mut args = vec!["run", read, "--device", "r1"];
        args.extend(host_key);
        let now = ok(d, &args, &[]);
        assert!(!now.contains("uplink-novo"), "{now}");

        // Já igual ao backup: nada a fazer.
        let mut args = vec!["rollback", id.as_str(), "--yes"];
        args.extend(host_key);
        assert!(ok(d, &args, &[]).contains("nada a fazer"));
    })
    .await
    .unwrap();
}
