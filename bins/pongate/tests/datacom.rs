//! Adapter Datacom do catálogo contra o DmOS falso: instalar pelo nome,
//! rodar as receitas de `adapters/datacom/examples` e o commit recusado
//! (abort + rollback).

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::path::Path;
use std::process::{Command, Output};

use pongate_testkit::{DmosOptions, FakeSshServer, SshServerOptions};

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
async fn catalog_install_and_recipes() {
    let server = dmos().await;
    let port = server.port;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_owned();

    let out = tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        let (list, _) = ok(d, &["adapter", "available"]);
        assert!(
            list.contains("datacom") && list.contains("available"),
            "{list}"
        );

        // Sem rede nem segredos: instala sem pedir confirmação.
        let (_, stderr) = ok(d, &["adapter", "install", "datacom", "--bundled"]);
        assert!(stderr.contains("datacom 0.1.0 installed"), "{stderr}");
        let (list, _) = ok(d, &["adapter", "available", "--json"]);
        let list: serde_json::Value = serde_json::from_str(&list).unwrap();
        assert_eq!(list[0]["installed"], "0.1.0");
        let (drivers, _) = ok(d, &["drivers"]);
        assert!(drivers.contains("datacom_dmos"), "{drivers}");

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
    let server = dmos().await;
    let port = server.port;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_owned();

    let out = tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        ok(d, &["adapter", "install", "datacom", "--bundled"]);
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

/// O catálogo embutido é cópia de `adapters/datacom` (veja
/// `adapters/build-catalog.sh`): nada pode ficar para trás.
#[test]
fn catalog_matches_adapter_source() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in [
        "pongate-adapter.toml",
        "adapter.wasm",
        "drivers/datacom_dmos.toml",
    ] {
        let source = std::fs::read(root.join("../../adapters/datacom").join(file)).unwrap();
        let copy = std::fs::read(root.join("catalog/datacom").join(file)).unwrap();
        assert!(
            source == copy,
            "{file} difere; rode adapters/build-catalog.sh"
        );
    }
}
