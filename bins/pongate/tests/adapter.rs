//! CLI trust gate and installed adapter management with an isolated registry.

#![allow(clippy::unwrap_used)] // Test helpers fail immediately on invalid fixtures.

use std::path::Path;
use std::process::{Command, Output};

use pongate_runner::pongate_adapter_host::Registry;

fn stage_worker(source: &Path) {
    let worker = source.join("sample.exe");
    std::fs::write(&worker, b"metadata fixture").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(worker, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn pongate(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pongate"))
        .args(args)
        .env("PONGATE_ADAPTERS_DIR", dir.join("adapters"))
        .env("PONGATE_DB", dir.join("inventory.db"))
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = pongate(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn native_install_requires_a_terminal_and_leaves_registry_empty() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let source = d.join("package");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(
        source.join("pongate-adapter.toml"),
        "[adapter]\nname = 'sample'\nversion = '1.0.0'\nnative = 'sample.exe'\n[provides]\ntags = ['sample']\n",
    )
    .unwrap();
    // The terminal check must reject the package before trying to execute it.
    stage_worker(&source);
    let out = pongate(d, &["adapter", "install", source.to_str().unwrap()]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("interactive terminal"), "{err}");
    assert_eq!(ok(d, &["adapter", "list", "--json"]).trim(), "[]");
}

#[test]
fn configure_disable_and_remove_trusted_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let source = d.join("package");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(
        source.join("pongate-adapter.toml"),
        "[adapter]\nname = 'sample'\nversion = '1.0.0'\nnative = 'sample.exe'\n[provides]\ntags = ['sample']\n[config.prefix]\ntype = 'string'\n",
    )
    .unwrap();
    // Management commands do not launch the fixture.
    stage_worker(&source);
    Registry::new(d.join("adapters"))
        .install_with_trust(&source, env!("CARGO_PKG_VERSION"), true)
        .unwrap();

    let show = |d: &Path| -> serde_json::Value {
        serde_json::from_str(&ok(d, &["adapter", "show", "sample", "--json"])).unwrap()
    };
    assert_eq!(show(d)["enabled"], true);
    ok(
        d,
        &["adapter", "allow", "sample", "--net", "api.example.com:443"],
    );
    assert_eq!(show(d)["permissions"]["db"], serde_json::json!([]));
    ok(
        d,
        &[
            "--db",
            "inventory.db",
            "adapter",
            "deny",
            "sample",
            "--net",
            "api.example.com:443",
        ],
    );
    assert_eq!(show(d)["permissions"]["net"], serde_json::json!([]));
    ok(
        d,
        &["adapter", "allow", "sample", "--db", "db.example.com:3306"],
    );
    assert_eq!(
        show(d)["permissions"]["db"],
        serde_json::json!(["db.example.com:3306"])
    );
    ok(
        d,
        &["adapter", "deny", "sample", "--db", "db.example.com:3306"],
    );
    assert_eq!(show(d)["permissions"]["db"], serde_json::json!([]));
    assert_eq!(show(d)["tags"], serde_json::json!(["sample"]));
    ok(d, &["adapter", "config", "sample", "prefix=$"]);
    assert_eq!(show(d)["config"]["prefix"], "$");
    let out = pongate(d, &["adapter", "config", "sample", "unknown=1"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown"));

    ok(d, &["adapter", "disable", "sample"]);
    assert_eq!(show(d)["enabled"], false);
    let out = pongate(d, &["adapter", "remove", "sample"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--yes"));
    ok(d, &["adapter", "remove", "sample", "--yes"]);
    assert_eq!(ok(d, &["adapter", "list", "--json"]).trim(), "[]");
}
