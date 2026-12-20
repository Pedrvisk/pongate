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

    let mut child = Command::new(env!("CARGO_BIN_EXE_pongated"))
        .args(["--listen", "127.0.0.1:0"])
        .env("PONGATE_DB", &db)
        .env("PONGATE_MASTER_KEY_FILE", &key_file)
        .env("PONGATE_SCRIPTS_DIR", dir.path().join("scripts"))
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
        .strip_prefix("pongated escutando em http://")
        .and_then(|rest| rest.strip_suffix("/api/v1"))
        .unwrap_or_else(|| panic!("linha inesperada: {line}"))
        .to_owned();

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
    assert!(String::from_utf8_lossy(&out.stderr).contains("chave mestra"));
}
