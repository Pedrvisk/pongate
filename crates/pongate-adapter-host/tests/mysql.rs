#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use pongate_adapter_host::{Adapters, Limits, Permissions, Registry, TagTransport};
use pongate_core::{BlockRequest, Credential, CredentialKind, Secret, Target, Vars};

const VERSION: &str = env!("CARGO_PKG_VERSION");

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
    assert!(
        registry
            .install_with_trust(package.path(), VERSION, false)
            .is_err()
    );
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
