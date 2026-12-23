#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pongate_adapter_host::{Adapters, Limits, Permissions, Registry, TagTransport};
use pongate_core::{BlockRequest, Credential, CredentialKind, Secret, Target, Vars};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters/mysql")
}

fn installed() -> (tempfile::TempDir, Registry) {
    let dir = tempfile::tempdir().unwrap();
    let registry = Registry::new(dir.path().join("adapters"));
    registry.install(&source(), VERSION).unwrap();
    (dir, registry)
}

fn load(registry: &Registry) -> Adapters {
    Adapters::load(registry, VERSION, Limits::default()).unwrap()
}

fn transport(adapters: &Adapters) -> TagTransport {
    adapters
        .transports()
        .into_iter()
        .find(|t| t.tag == "mysql")
        .expect("tag mysql")
}

async fn call(
    adapters: &Adapters,
    body: &str,
    attrs: &[(&str, &str)],
) -> pongate_core::Result<pongate_core::Output> {
    let mut session = (transport(adapters).factory())();
    let credential = Credential {
        name: "lab".into(),
        kind: CredentialKind::Password {
            username: "x".into(),
            password: Secret::new("y"),
            enable: None,
        },
    };
    let target = Target {
        host: "localhost".into(),
        port: 0,
        platform: String::new(),
    };
    session.connect(&target, &credential).await?;
    let request = BlockRequest {
        body: body.into(),
        attrs: attrs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<BTreeMap<_, _>>(),
    };
    session.execute(&request, &Vars::new()).await
}

fn db(rules: &[&str]) -> Permissions {
    Permissions {
        db: rules.iter().map(|r| (*r).to_owned()).collect(),
        ..Permissions::default()
    }
}

#[tokio::test]
async fn database_must_be_allowed() {
    let (_dir, registry) = installed();
    let adapters = load(&registry);
    let err = call(
        &adapters,
        "SELECT 1",
        &[("url", "mysql://192.0.2.10:3306/x")],
    )
    .await
    .unwrap_err();
    let text = err.to_string();
    assert!(text.contains("not allowed"), "{text}");
    assert!(text.contains("--db 192.0.2.10:3306"), "{text}");

    registry.allow("mysql", &db(&["192.0.2.11:3306"])).unwrap();
    let adapters = load(&registry);
    let err = call(&adapters, "SELECT 1", &[("url", "mysql://192.0.2.10/x")])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not allowed"), "{err}");

    let err = call(
        &adapters,
        "SELECT 1",
        &[("url", "mysql://192.0.2.11/x"), ("credential", "banco")],
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("--secret banco"), "{err}");
}

#[test]
fn allow_and_deny_keep_the_manifest() {
    let (_dir, registry) = installed();
    let extra = Permissions {
        net: vec!["*.exemplo.com:443".into()],
        secrets: vec!["banco".into()],
        db: vec!["10.0.0.5:3306".into()],
    };
    let installed = registry.allow("mysql", &extra).unwrap();
    assert_eq!(installed.permissions(), extra);
    let installed = registry.allow("mysql", &extra).unwrap();
    assert_eq!(installed.permissions().db, ["10.0.0.5:3306"]);
    assert!(registry.allow("mysql", &db(&["sem-porta"])).is_err());
    registry.install(&source(), VERSION).unwrap();
    assert_eq!(registry.get("mysql").unwrap().permissions(), extra);
    let installed = registry.deny("mysql", &db(&["10.0.0.5:3306"])).unwrap();
    assert!(installed.permissions().db.is_empty());
    assert_eq!(installed.permissions().secrets, ["banco"]);
}

fn test_mysql() -> Option<(String, String, String, String)> {
    let url = std::env::var("PONGATE_TEST_MYSQL").ok()?;
    let rest = url.strip_prefix("mysql://")?;
    let (login, place) = rest.rsplit_once('@')?;
    let (user, password) = login.split_once(':')?;
    let host = place.split('/').next()?;
    let host_port = if host.contains(':') {
        host.to_owned()
    } else {
        format!("{host}:3306")
    };
    Some((
        format!("mysql://{place}"),
        user.to_owned(),
        password.to_owned(),
        host_port,
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn queries_and_writes_on_real_mysql() {
    let Some((url, user, password, host_port)) = test_mysql() else {
        eprintln!("PONGATE_TEST_MYSQL not set; skipping");
        return;
    };
    let (_dir, registry) = installed();
    registry
        .allow(
            "mysql",
            &Permissions {
                db: vec![host_port],
                secrets: vec!["banco".into()],
                ..Permissions::default()
            },
        )
        .unwrap();
    let adapters = load(&registry);
    adapters.set_credential("mysql", "banco", Some(user.clone()), password.clone());
    let cred = [("url", url.as_str()), ("credential", "banco")];

    let out = call(&adapters, "DROP TABLE IF EXISTS pg_onus", &cred).await;
    out.unwrap();
    let out = call(
        &adapters,
        "CREATE TABLE pg_onus (id INT AUTO_INCREMENT PRIMARY KEY, serial VARCHAR(32), \
         rx DECIMAL(5,2), visto DATETIME, extra JSON, ativa BOOLEAN)",
        &cred,
    )
    .await
    .unwrap();
    assert_eq!(out.raw, "0 linha(s) afetada(s)");

    let insert = "INSERT INTO pg_onus (serial, rx, visto, extra, ativa) VALUES (?, ?, ?, ?, ?)";
    let mut attrs = cred.to_vec();
    attrs.extend([
        ("p1", "DACM0001"),
        ("p2", "-21.5"),
        ("p3", "2026-12-21 10:00:00"),
        ("p4", r#"{"porta":"1/1/1"}"#),
        ("p5", "1"),
    ]);
    let out = call(&adapters, insert, &attrs).await.unwrap();
    assert_eq!(out.raw, "1 linha(s) afetada(s)");
    assert_eq!(
        out.structured,
        Some(serde_json::json!({"affected": 1, "last_insert_id": 1}))
    );
    let mut attrs = cred.to_vec();
    attrs.extend([
        ("p1", "x'); DROP TABLE pg_onus; --"),
        ("p2", "0"),
        ("p3", "2026-12-21 11:00:00"),
        ("p4", ""),
        ("p5", "0"),
    ]);
    call(&adapters, insert, &attrs).await.unwrap();

    let attrs = [
        ("url", url.as_str()),
        ("user", user.as_str()),
        ("password", password.as_str()),
    ];
    let out = call(
        &adapters,
        "SELECT id, serial, rx, visto, extra, ativa FROM pg_onus ORDER BY id",
        &attrs,
    )
    .await
    .unwrap();
    let data = out.structured.unwrap();
    assert_eq!(data["count"], 2);
    assert_eq!(data["truncated"], false);
    assert_eq!(data["first"]["serial"], "DACM0001");
    assert_eq!(data["first"]["rx"], "-21.50");
    assert_eq!(data["first"]["visto"], "2026-12-21 10:00:00");
    assert_eq!(data["first"]["extra"]["porta"], "1/1/1");
    assert_eq!(data["first"]["ativa"], 1);
    assert_eq!(data["rows"][1]["serial"], "x'); DROP TABLE pg_onus; --");
    assert!(out.raw.starts_with("id | serial"), "{}", out.raw);

    let mut attrs = cred.to_vec();
    attrs.push(("limit", "1"));
    let out = call(&adapters, "SELECT serial FROM pg_onus", &attrs)
        .await
        .unwrap();
    let data = out.structured.unwrap();
    assert_eq!(data["count"], 1);
    assert_eq!(data["truncated"], true);

    let attrs = [
        ("url", url.as_str()),
        ("user", user.as_str()),
        ("password", "senha-errada-123"),
    ];
    let err = call(&adapters, "SELECT 1", &attrs).await.unwrap_err();
    assert!(!err.to_string().contains("senha-errada-123"), "{err}");

    let err = call(&adapters, "SELECT * FROM nao_existe", &cred)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("nao_existe"), "{err}");

    call(&adapters, "DROP TABLE pg_onus", &cred).await.unwrap();
}

#[tokio::test]
async fn native_queries_and_writes_on_real_mysql() {
    let (Some(binary), Some((url, user, password, host_port))) =
        (std::env::var_os("PONGATE_NATIVE_MYSQL_BIN"), test_mysql())
    else {
        return;
    };
    let package = tempfile::tempdir().unwrap();
    let executable = if cfg!(windows) { "mysql.exe" } else { "mysql" };
    std::fs::copy(binary, package.path().join(executable)).unwrap();
    std::fs::write(package.path().join("pongate-adapter.toml"), format!(
        "[adapter]\nname = 'mysql'\nversion = '0.1.0'\nnative = '{executable}'\n[provides]\ntags = ['mysql']\n"
    )).unwrap();
    let installed = tempfile::tempdir().unwrap();
    let registry = Registry::new(installed.path());
    assert!(registry.install(package.path(), VERSION).is_err());
    registry
        .install_with_trust(package.path(), VERSION, true)
        .unwrap();
    registry
        .allow(
            "mysql",
            &Permissions {
                db: vec![host_port],
                secrets: vec!["mysql-test".into()],
                ..Permissions::default()
            },
        )
        .unwrap();
    let adapters = load(&registry);
    adapters.set_credential("mysql", "mysql-test", Some(user), password);
    let attrs = [("url", url.as_str()), ("credential", "mysql-test")];
    call(&adapters, "DROP TABLE IF EXISTS pg_native_test", &attrs)
        .await
        .unwrap();
    call(
        &adapters,
        "CREATE TABLE pg_native_test (v INT NOT NULL)",
        &attrs,
    )
    .await
    .unwrap();
    let mut insert = attrs.to_vec();
    insert.push(("p1", "42"));
    assert_eq!(
        call(&adapters, "INSERT INTO pg_native_test VALUES (?)", &insert)
            .await
            .unwrap()
            .structured
            .unwrap()["affected"],
        1
    );
    assert_eq!(
        call(&adapters, "SELECT v FROM pg_native_test", &attrs)
            .await
            .unwrap()
            .structured
            .unwrap()["first"]["v"],
        42
    );
    call(&adapters, "DROP TABLE pg_native_test", &attrs)
        .await
        .unwrap();
}
