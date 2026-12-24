//! `pongated` de verdade: sobe, responde a API com chave e para.

#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

use pongate_auth::{ApiKeys, Scope};
use pongate_inventory::MasterKey;

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn http(address: &str, request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(address).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap();
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// Só o teste de SIGTERM (Unix) usa.
#[cfg(unix)]
fn post(address: &str, path: &str, key: &str, body: &str) -> (u16, String) {
    http(
        address,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {key}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        ),
    )
}

/// Sobe o `pongated` numa porta livre e devolve o endereço.
fn start(
    dir: &std::path::Path,
    db: &std::path::Path,
    key_file: &std::path::Path,
) -> (Daemon, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pongated"))
        .args(["--listen", "127.0.0.1:0"])
        .env("PONGATE_DB", db)
        .env("PONGATE_MASTER_KEY_FILE", key_file)
        .env("PONGATE_SCRIPTS_DIR", dir.join("scripts"))
        .env_remove("PONGATE_MASTER_KEY")
        .env_remove("PONGATE_LISTEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let daemon = Daemon(child);
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line).unwrap();
    let address = line
        .trim()
        .strip_prefix("pongated listening on http://")
        .and_then(|rest| rest.strip_suffix("/api/v1"))
        .unwrap_or_else(|| panic!("linha inesperada: {line}"))
        .to_owned();
    (daemon, address)
}

fn get(address: &str, path: &str, key: Option<&str>) -> (u16, String) {
    let auth = key
        .map(|k| format!("Authorization: Bearer {k}\r\n"))
        .unwrap_or_default();
    http(
        address,
        &format!("GET {path} HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n"),
    )
}

#[test]
fn cli_and_daemon_help_are_in_english() {
    let cases: [(&str, &[&str], &str); 2] = [
        (
            env!("CARGO_BIN_EXE_pongate"),
            &["run", "--help"],
            "Run a .pg script on a device",
        ),
        (
            env!("CARGO_BIN_EXE_pongated"),
            &["--help"],
            "pongated daemon with a REST API and scheduler",
        ),
    ];
    for (binary, args, expected) in cases {
        let output = Command::new(binary).args(args).output().unwrap();
        assert!(output.status.success());
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(help.contains(expected), "{help}");
    }
}

#[test]
fn serves_api_with_keys() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("d.db");
    let key_file = dir.path().join("master.key");
    MasterKey::generate().write_new(&key_file).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let secret = runtime.block_on(async {
        let keys = ApiKeys::connect(&db.display().to_string()).await.unwrap();
        keys.create("smoke", Scope::Read, None, None)
            .await
            .unwrap()
            .1
    });

    let (daemon, address) = start(dir.path(), &db, &key_file);

    let (status, body) = get(&address, "/api/v1/health", None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"ok\""));
    let (status, _) = get(&address, "/api/v1/devices", None);
    assert_eq!(status, 401);
    let (status, body) = get(&address, "/api/v1/me", Some(&secret));
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("smoke") && body.contains("read"));
    let (status, _) = get(&address, "/api/v1/kinds", Some(&secret));
    assert_eq!(status, 200);
    assert!(dir.path().join("scripts").is_dir());
    drop(daemon);
}

#[test]
fn refuses_wrong_master_key() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_pongated"))
        .args(["--listen", "127.0.0.1:0"])
        .env("PONGATE_DB", dir.path().join("d.db"))
        .env("PONGATE_MASTER_KEY_FILE", dir.path().join("nao-existe.key"))
        .env_remove("PONGATE_MASTER_KEY")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("master key not found"));
}

/// Regressão: o SIGTERM (systemd, Docker, `kill`) para o `pongated` com
/// calma: as rodadas disparadas pela API vão até o fim e ficam gravadas.
#[cfg(unix)]
#[test]
fn sigterm_waits_for_api_runs() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("d.db");
    let key_file = dir.path().join("master.key");
    MasterKey::generate().write_new(&key_file).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let admin = runtime.block_on(async {
        let keys = ApiKeys::connect(&db.display().to_string()).await.unwrap();
        keys.create("ops", Scope::Admin, None, None)
            .await
            .unwrap()
            .1
    });
    let (mut daemon, address) = start(dir.path(), &db, &key_file);
    let (status, body) = post(
        &address,
        "/api/v1/credentials",
        &admin,
        r#"{"name":"noc","type":"password","username":"u","password":"p"}"#,
    );
    assert_eq!(status, 201, "{body}");
    let (status, body) = post(
        &address,
        "/api/v1/devices",
        &admin,
        r#"{"name":"a","host":"127.0.0.1","platform":"cisco_ios","credential":"noc"}"#,
    );
    assert_eq!(status, 201, "{body}");
    let (status, body) = post(
        &address,
        "/api/v1/runs",
        &admin,
        r#"{"source":"<wait seconds=\"2\"/>\n<log>fim</log>\n","devices":["a"]}"#,
    );
    assert_eq!(status, 202, "{body}");
    std::thread::sleep(std::time::Duration::from_millis(300));

    let pid = daemon.0.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success()
    );
    let mut exit = None;
    for _ in 0..150 {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            exit = Some(status);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let exit = exit.expect("o pongated não parou depois do SIGTERM");
    assert!(exit.success(), "{exit:?}");

    let runs = runtime.block_on(async {
        let history = pongate_history::History::connect(&db.display().to_string())
            .await
            .unwrap();
        history
            .list(&pongate_store::RunFilter::default())
            .await
            .unwrap()
    });
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].status,
        pongate_history::RunStatus::Ok,
        "{:?}",
        runs[0].error
    );
}
