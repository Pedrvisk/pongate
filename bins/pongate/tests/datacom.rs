//! Native Datacom recipes against fake DmOS, including rollback after a refused commit.
//! Set `PONGATE_NATIVE_DATACOM_BIN` to the prebuilt worker path.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use pongate_runner::pongate_adapter_host::Registry;
use pongate_testkit::{DmosOptions, FakeSshServer, SshServerOptions};

fn worker() -> Option<PathBuf> {
    let binary = std::env::var_os("PONGATE_NATIVE_DATACOM_BIN");
    if binary.is_none() {
        eprintln!("Skipping Datacom CLI test: PONGATE_NATIVE_DATACOM_BIN is not set");
    }
    binary.map(PathBuf::from)
}

fn stage_datacom(dir: &Path, worker: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters/datacom");
    let package = dir.join("package");
    let driver = "drivers/datacom_dmos.toml";
    std::fs::create_dir_all(package.join("drivers")).unwrap();
    std::fs::copy(source.join(driver), package.join(driver)).unwrap();
    let manifest = if cfg!(windows) {
        "pongate-adapter.windows.toml"
    } else {
        "pongate-adapter.toml"
    };
    let binary = format!("pongate-datacom{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(source.join(manifest), package.join("pongate-adapter.toml")).unwrap();
    std::fs::copy(worker, package.join(binary)).unwrap();
    // The CLI itself requires a real terminal for native install approval.
    Registry::new(dir.join("adapters"))
        .install_with_trust(&package, env!("CARGO_PKG_VERSION"), true)
        .unwrap();
}

fn pongate(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pongate"))
        .args(args)
        .env("PONGATE_DB", dir.join("inv.db"))
        .env("PONGATE_MASTER_KEY_FILE", dir.join("master.key"))
        .env("PONGATE_ADAPTERS_DIR", dir.join("adapters"))
        .env("PONGATE_PASSWORD", "cisco")
        .env_remove("PONGATE_MASTER_KEY")
        .env_remove("PONGATE_ENABLE_PASSWORD")
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> (String, String) {
    let out = pongate(dir, args);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "{args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    (stdout, stderr)
}

fn recipe(name: &str) -> String {
    format!(
        "{}/../../adapters/datacom/examples/{name}",
        env!("CARGO_MANIFEST_DIR")
    )
}

async fn dmos() -> FakeSshServer {
    FakeSshServer::start(SshServerOptions {
        dmos: Some(DmosOptions::default()),
        ..SshServerOptions::default()
    })
    .await
    .unwrap()
}

/// `pongate run <receita>` no DmOS falso; devolve stdout e stderr.
fn run(dir: &Path, port: u16, script: &str, extra: &[&str]) -> Output {
    let port = port.to_string();
    let script = recipe(script);
    let mut args = vec![
        "run",
        script.as_str(),
        "--host",
        "127.0.0.1",
        "--port",
        port.as_str(),
        "--netconf-port",
        port.as_str(),
        "--name",
        "olt-lab",
        "--platform",
        "datacom_dmos",
        "-u",
        "admin",
        "--host-key",
        "accept-any",
    ];
    args.extend_from_slice(extra);
    pongate(dir, &args)
}

fn text(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn installed_worker_runs_recipes() {
    let Some(worker) = worker() else { return };
    let server = dmos().await;
    let port = server.port;
    let dir = tempfile::tempdir().unwrap();
    stage_datacom(dir.path(), &worker);
    let d = dir.path().to_owned();

    let out = tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        let (list, _) = ok(d, &["adapter", "list", "--json"]);
        let list: serde_json::Value = serde_json::from_str(&list).unwrap();
        assert_eq!(list[0]["name"], "datacom");
        assert_eq!(list[0]["enabled"], true);
        let (drivers, _) = ok(d, &["drivers"]);
        assert!(drivers.contains("datacom_dmos"), "{drivers}");
        ok(d, &["adapter", "disable", "datacom"]);
        let (drivers, _) = ok(d, &["drivers"]);
        assert!(!drivers.contains("datacom_dmos"), "{drivers}");
        ok(d, &["adapter", "enable", "datacom"]);

        let mut all = String::new();
        for (script, extra) in [
            ("onus.pg", vec!["--no-history"]),
            ("onu.pg", vec!["--no-history", "--var", "onu=2"]),
            ("saude.pg", vec!["--no-history"]),
            ("netconf.pg", vec!["--no-history"]),
            (
                "descricao.pg",
                vec!["--backup", "--var", "descricao=CLIENTE-X"],
            ),
        ] {
            let out = run(d, port, script, &extra);
            let text = text(&out);
            assert!(out.status.success(), "{script}:\n{text}");
            all.push_str(&text);
        }
        // O resultado do adapter não traz o Password da ONU (a saída crua
        // do equipamento traz, e fica com quem rodou o comando).
        let out = run(d, port, "onu.pg", &["--no-history", "--json"]);
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let info = &report["vars"]["info"]["structured"];
        assert_eq!(info["serial_number"], "DACM00001A01");
        assert!(info.get("password").is_none(), "{info}");
        all
    })
    .await
    .unwrap();

    // onus.pg
    assert!(
        out.contains("olt-lab 1/1/1: 3 ONU(s): 2 up, 1 fora"),
        "{out}"
    );
    assert!(
        out.contains("Down: ONU 1 DACM00001A02 (cliente maria), reason: Dying gasp"),
        "{out}"
    );
    // onu.pg
    assert!(
        out.contains(
            "ONU ZTEG00C0FFEE (F601): Up, 1 [km], RX at ONU -23.8 dBm, RX at OLT -22.29 dBm"
        ),
        "{out}"
    );
    // saude.pg
    assert!(
        out.contains("Active firmware: 12.6.0, platform items: 3, 2 alarme(s), 1 crítico(s)"),
        "{out}"
    );
    assert!(
        out.contains("CRITICAL gpon-1/1/1/1 GPON_DGi: Dying gasp of ONU"),
        "{out}"
    );
    // descricao.pg
    assert!(
        out.contains("gigabit-ethernet 1/1/1 has description CLIENTE-X: true"),
        "{out}"
    );

    let sent = server.commands();
    assert!(sent.contains(&"paginate false".to_owned()), "{sent:?}");
    assert!(sent.contains(&"commit".to_owned()), "{sent:?}");
    assert!(!sent.contains(&"abort".to_owned()), "{sent:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_commit_aborts_and_rolls_back() {
    let Some(worker) = worker() else { return };
    let server = dmos().await;
    let port = server.port;
    let dir = tempfile::tempdir().unwrap();
    stage_datacom(dir.path(), &worker);
    let d = dir.path().to_owned();

    let out = tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        let out = run(
            d,
            port,
            "descricao.pg",
            &["--no-history", "--var", "descricao=INVALIDO-1"],
        );
        assert!(!out.status.success());
        text(&out)
    })
    .await
    .unwrap();
    assert!(out.contains("Aborted:"), "{out}");
    let sent = server.commands();
    // O commit recusado vira abort, sem passar pelo "end" (que perguntaria
    // se grava).
    let commit = sent.iter().position(|c| c == "commit").unwrap();
    assert_eq!(sent[commit + 1], "abort", "{sent:?}");
}
