//! Testes de ponta a ponta do host de adapters com o adapter de exemplo
//! `adapters/examples/texto` (o `adapter.wasm` já compilado fica no
//! repositório).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pongate_adapter_host::{AdapterError, Adapters, Limits, Registry, TagTransport};
use pongate_core::{BlockRequest, Credential, CredentialKind, Error, Secret, Target, Vars};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters/examples/texto")
}

fn installed() -> (tempfile::TempDir, Registry) {
    let dir = tempfile::tempdir().unwrap();
    let registry = Registry::new(dir.path().join("adapters"));
    registry.install(&example(), VERSION).unwrap();
    (dir, registry)
}

fn load(registry: &Registry) -> Adapters {
    Adapters::load(registry, VERSION, Limits::default()).unwrap()
}

fn transport(adapters: &Adapters, tag: &str) -> TagTransport {
    adapters
        .transports()
        .into_iter()
        .find(|t| t.tag == tag)
        .unwrap_or_else(|| panic!("tag {tag} não registrada"))
}

fn credential() -> Credential {
    Credential {
        name: "lab".into(),
        kind: CredentialKind::Password {
            username: "admin".into(),
            password: Secret::new("senha-do-lab"),
            enable: None,
        },
    }
}

fn target() -> Target {
    Target {
        host: "192.0.2.1".into(),
        port: 0,
        platform: "texto_cli".into(),
    }
}

fn block(body: &str, attrs: &[(&str, &str)]) -> BlockRequest {
    BlockRequest {
        body: body.into(),
        attrs: attrs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<BTreeMap<_, _>>(),
    }
}

async fn call(
    adapters: &Adapters,
    tag: &str,
    body: &str,
    attrs: &[(&str, &str)],
) -> pongate_core::Result<pongate_core::Output> {
    let mut session = (transport(adapters, tag).factory())();
    session.connect(&target(), &credential()).await?;
    let mut vars = Vars::new();
    vars.insert("device".into(), serde_json::json!({"name": "r1"}));
    session.execute(&block(body, attrs), &vars).await
}

#[tokio::test]
async fn tags_and_qualified_tags() {
    let (_dir, registry) = installed();
    let adapters = load(&registry);
    let mut tags: Vec<String> = adapters.transports().into_iter().map(|t| t.tag).collect();
    tags.sort();
    assert_eq!(tags, ["eco", "texto", "texto:eco", "texto:texto"]);
    assert_eq!(adapters.names(), [("texto".into(), "0.1.0".into())]);
    assert_eq!(adapters.driver_files().len(), 1);

    let out = call(&adapters, "texto", "show version", &[]).await.unwrap();
    assert_eq!(out.raw, "SHOW VERSION");
    let out = call(&adapters, "texto:eco", "igual", &[]).await.unwrap();
    assert_eq!(out.raw, "igual");
    let out = call(&adapters, "eco", "igual", &[]).await.unwrap();
    assert_eq!(out.raw, "igual");
}

#[tokio::test]
async fn structured_vars_and_config() {
    let (_dir, registry) = installed();
    let adapters = load(&registry);
    let out = call(&adapters, "texto", "a b\nc", &[("op", "count")])
        .await
        .unwrap();
    assert_eq!(out.raw, "2 linha(s), 3 palavra(s)");
    assert_eq!(
        out.structured,
        Some(serde_json::json!({"lines": 2, "words": 3}))
    );
    let out = call(&adapters, "texto", "", &[("op", "device")])
        .await
        .unwrap();
    assert_eq!(out.raw, "r1");
    // Padrão do manifesto.
    let out = call(&adapters, "texto", "x\ny", &[("op", "prefix")])
        .await
        .unwrap();
    assert_eq!(out.raw, ">> x\n>> y");
    // Configuração do admin vence o padrão.
    registry.set_config("texto", "prefixo", Some("# ")).unwrap();
    let adapters = load(&registry);
    let out = call(&adapters, "texto", "x", &[("op", "prefix")])
        .await
        .unwrap();
    assert_eq!(out.raw, "# x");
}

#[tokio::test]
async fn secrets_only_when_granted_and_given() {
    let (_dir, registry) = installed();
    let adapters = load(&registry);
    assert_eq!(
        adapters.wanted_secrets(),
        [("texto".into(), "texto_token".into())]
    );
    let err = call(&adapters, "texto", "", &[("op", "secret")])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("indisponível"), "{err}");
    adapters.set_secret("texto", "texto_token", "abc12345".into());
    let out = call(&adapters, "texto", "", &[("op", "secret")])
        .await
        .unwrap();
    assert_eq!(out.raw, "segredo com 8 caracteres");
    assert_eq!(adapters.secret_values(), ["abc12345"]);
    // Segredo fora do manifesto nunca chega ao adapter.
    adapters.set_secret("texto", "outro", "x".into());
    assert_eq!(adapters.secret_values(), ["abc12345"]);
}

/// Servidor HTTP de uma resposta só.
fn http_server(body: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    port
}

#[tokio::test]
async fn http_only_to_allowed_destinations() {
    let (_dir, registry) = installed();
    let adapters = load(&registry);
    let port = http_server("pong");
    let url = format!("http://127.0.0.1:{port}/ping");
    let out = call(&adapters, "texto", "", &[("op", "http"), ("url", &url)])
        .await
        .unwrap();
    assert_eq!(out.raw, "pong");
    assert_eq!(out.structured, Some(serde_json::json!({"status": 200})));

    // localhost não é 127.0.0.1 nas regras: negado sem abrir conexão.
    let url = format!("http://localhost:{port}/ping");
    let err = call(&adapters, "texto", "", &[("op", "http"), ("url", &url)])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("não liberado"), "{err}");
    let err = call(
        &adapters,
        "texto",
        "",
        &[("op", "http"), ("url", "ftp://127.0.0.1/x")],
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("não aceito"), "{err}");
}

#[tokio::test]
async fn device_errors_and_traps() {
    let (_dir, registry) = installed();
    let adapters = load(&registry);
    let err = call(&adapters, "texto", "porta caiu", &[("op", "fail")])
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::Device(ref m) if m == "porta caiu"),
        "{err}"
    );

    let err = call(&adapters, "texto", "", &[("op", "panic")])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("falhou"), "{err}");

    let err = call(&adapters, "texto", "", &[("op", "memory")])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("falhou"), "{err}");

    let started = std::time::Instant::now();
    let err = call(
        &adapters,
        "texto",
        "",
        &[("op", "loop"), ("timeout", "300ms")],
    )
    .await
    .unwrap_err();
    assert!(matches!(err, Error::Timeout(_)), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));

    let err = call(&adapters, "texto", "", &[("op", "nada")])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("desconhecida"), "{err}");
}

#[tokio::test]
async fn session_survives_device_error() {
    let (_dir, registry) = installed();
    let adapters = load(&registry);
    let mut session = (transport(&adapters, "texto").factory())();
    session.connect(&target(), &credential()).await.unwrap();
    let vars = Vars::new();
    assert!(
        session
            .execute(&block("x", &[("op", "fail")]), &vars)
            .await
            .is_err()
    );
    let out = session.execute(&block("ok", &[]), &vars).await.unwrap();
    assert_eq!(out.raw, "OK");
}

/// Cópia do exemplo com o manifesto alterado.
fn variant(dir: &Path, edit: impl Fn(String) -> String) -> PathBuf {
    let source = example();
    let target = dir.join("variante");
    std::fs::create_dir_all(target.join("drivers")).unwrap();
    for file in ["adapter.wasm", "drivers/texto_cli.toml"] {
        std::fs::copy(source.join(file), target.join(file)).unwrap();
    }
    let manifest = std::fs::read_to_string(source.join("pongate-adapter.toml")).unwrap();
    std::fs::write(target.join("pongate-adapter.toml"), edit(manifest)).unwrap();
    target
}

#[test]
fn incompatible_version_is_refused() {
    let (dir, registry) = installed();
    let err = registry.install(&example(), "0.14.0").unwrap_err();
    assert!(matches!(err, AdapterError::Incompatible { .. }), "{err}");
    let source = variant(dir.path(), |m| m.replace(">=0.15", ">=9.0"));
    let err = registry.install(&source, VERSION).unwrap_err();
    assert!(matches!(err, AdapterError::Incompatible { .. }), "{err}");
}

#[test]
fn tag_conflict_between_adapters() {
    let (dir, registry) = installed();
    let source = variant(dir.path(), |m| {
        m.replace("name = \"texto\"", "name = \"texto2\"")
            .replace("drivers = [\"texto_cli\"]", "drivers = []")
    });
    registry.install(&source, VERSION).unwrap();
    let err = Adapters::load(&registry, VERSION, Limits::default()).unwrap_err();
    assert!(matches!(err, AdapterError::TagConflict { .. }), "{err}");
    // Desligar um resolve.
    registry.set_enabled("texto2", false).unwrap();
    let adapters = load(&registry);
    assert_eq!(adapters.names().len(), 1);
}

#[test]
fn required_config_must_be_set() {
    let (dir, registry) = installed();
    let source = variant(dir.path(), |m| {
        m.replace("default = \">> \"", "required = true")
    });
    registry.install(&source, VERSION).unwrap();
    let err = Adapters::load(&registry, VERSION, Limits::default()).unwrap_err();
    assert!(err.to_string().contains("prefixo"), "{err}");
    registry.set_config("texto", "prefixo", Some("> ")).unwrap();
    load(&registry);
}

#[test]
fn update_keeps_state_and_remove_deletes() {
    let (_dir, registry) = installed();
    registry.set_config("texto", "prefixo", Some("$ ")).unwrap();
    registry.set_enabled("texto", false).unwrap();
    let again = registry.install(&example(), VERSION).unwrap();
    assert!(!again.state.enabled);
    assert_eq!(again.state.config.get("prefixo").unwrap(), "$ ");
    assert!(load(&registry).is_empty());
    registry.remove("texto").unwrap();
    assert!(registry.list().unwrap().is_empty());
    assert!(matches!(
        registry.remove("texto"),
        Err(AdapterError::NotFound(_))
    ));
}

#[test]
fn invalid_component_is_refused() {
    let (dir, registry) = installed();
    let source = variant(dir.path(), |m| m);
    std::fs::write(source.join("adapter.wasm"), b"\0asm nada").unwrap();
    let installed = registry.install(&source, VERSION).unwrap();
    let err = pongate_adapter_host::verify(&installed, Limits::default()).unwrap_err();
    assert!(matches!(err, AdapterError::Wasm { .. }), "{err}");
    let err = Adapters::load(&registry, VERSION, Limits::default()).unwrap_err();
    assert!(matches!(err, AdapterError::Wasm { .. }), "{err}");
}
