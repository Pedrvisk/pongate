//! `pongate apikey`: a chave aparece uma vez, o banco guarda só o hash.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Output};

fn pongate(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pongate"))
        .args(args)
        .env("PONGATE_DB", dir.join("inv.db"))
        .env_remove("PONGATE_MASTER_KEY")
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = pongate(dir, args);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{args:?}\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

#[test]
fn create_list_revoke_delete() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let secret = ok(
        d,
        &[
            "apikey",
            "create",
            "grafana",
            "--scope",
            "read",
            "--expires",
            "30d",
            "--description",
            "painel do NOC",
        ],
    );
    let secret = secret.trim();
    assert!(secret.starts_with("pgk_"), "{secret}");
    assert_eq!(secret.lines().count(), 1, "só a chave no stdout");

    let out = pongate(d, &["apikey", "create", "grafana"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("already exists"));
    let out = pongate(d, &["apikey", "create", "x", "--scope", "root"]);
    assert!(!out.status.success());
    let out = pongate(d, &["apikey", "create", "x", "--expires", "ontem"]);
    assert!(!out.status.success());

    ok(d, &["apikey", "create", "ci", "--scope", "run"]);
    let list = ok(d, &["apikey", "list"]);
    assert!(list.contains("grafana") && list.contains("ci"), "{list}");
    assert!(list.contains("active"));
    assert!(!list.contains(secret));
    let json = ok(d, &["apikey", "list", "--json"]);
    assert!(!json.contains(secret) && !json.contains("hash"), "{json}");
    let show = ok(d, &["apikey", "show", "grafana"]);
    assert!(
        show.contains("painel do NOC") && show.contains("read"),
        "{show}"
    );

    // O banco não tem a chave em texto.
    let db = std::fs::read(d.join("inv.db")).unwrap();
    let raw = String::from_utf8_lossy(&db);
    let secret_part = secret.rsplit('_').next().unwrap();
    assert!(!raw.contains(secret_part));

    ok(d, &["apikey", "revoke", "grafana"]);
    assert!(ok(d, &["apikey", "show", "grafana"]).contains("revoked"));
    ok(d, &["apikey", "delete", "grafana"]);
    assert!(!pongate(d, &["apikey", "show", "grafana"]).status.success());
}
