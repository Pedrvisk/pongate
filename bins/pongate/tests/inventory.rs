//! Inventário pela CLI: cofre, credencial, grupo, equipamento e
//! `pongate run --device` contra o SSH falso.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::path::Path;
use std::process::{Command, Output};

use pongate_testkit::{FakeSshServer, SshServerOptions};

fn pongate(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pongate"));
    command
        .args(args)
        .env("PONGATE_DB", dir.join("inv.db"))
        .env("PONGATE_MASTER_KEY_FILE", dir.join("master.key"))
        .env_remove("PONGATE_MASTER_KEY")
        .env_remove("PONGATE_PASSWORD")
        .env_remove("PONGATE_ENABLE_PASSWORD")
        .env_remove("PONGATE_USERNAME");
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
