//! `pongate adapter` de ponta a ponta com o adapter de exemplo
//! (`adapters/examples/texto`): instalar, listar, configurar, usar as tags
//! num script e conferir que o segredo some do histórico.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use std::path::Path;
use std::process::{Command, Output};

fn pongate(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pongate"));
    command
        .args(args)
        .env("PONGATE_DB", dir.join("inv.db"))
        .env("PONGATE_MASTER_KEY_FILE", dir.join("master.key"))
        .env("PONGATE_ADAPTERS_DIR", dir.join("adapters"))
        .env_remove("PONGATE_MASTER_KEY")
        .env_remove("PONGATE_PASSWORD")
        .env_remove("PONGATE_USERNAME");
    for (k, v) in envs {
        command.env(k, v);
    }
    command.output().unwrap()
}

fn ok(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> (String, String) {
    let out = pongate(dir, args, envs);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "{args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    (stdout, stderr)
}

fn fails(dir: &Path, args: &[&str]) -> String {
    let out = pongate(dir, args, &[]);
    assert!(!out.status.success(), "{args:?} deveria falhar");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn example() -> String {
    format!(
        "{}/../../adapters/examples/texto",
        env!("CARGO_MANIFEST_DIR")
    )
}

const SCRIPT: &str = r#"<texto as="up">show version</texto>
<texto op="count" as="c">a b
c</texto>
<eco as="e">token SEGREDO-123</eco>
<texto:texto op="secret" as="s"></texto:texto>
<texto op="prefix" as="p">linha</texto>
<log>{{ up.raw }} | {{ c.structured.words }} | {{ s.raw }} | {{ p.raw }}</log>
"#;

#[test]
fn install_configure_and_use_in_script() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let source = example();

    // Fora de um terminal, pedir rede/segredos exige --yes.
    let err = fails(d, &["adapter", "install", &source]);
    assert!(err.contains("--yes"), "{err}");
    let (stdout, stderr) = ok(d, &["adapter", "install", &source, "--yes"], &[]);
    assert!(stdout.contains("rede:      127.0.0.1:*"), "{stdout}");
    assert!(stderr.contains("texto 0.1.0 instalado"), "{stderr}");

    let (list, _) = ok(d, &["adapter", "list", "--json"], &[]);
    let list: serde_json::Value = serde_json::from_str(&list).unwrap();
    assert_eq!(list[0]["name"], "texto");
    assert_eq!(list[0]["enabled"], true);
    assert_eq!(list[0]["tags"], serde_json::json!(["texto", "eco"]));

    // O driver do adapter aparece junto dos embutidos.
    let (drivers, _) = ok(d, &["drivers"], &[]);
    assert!(drivers.contains("texto_cli"), "{drivers}");

    ok(d, &["adapter", "config", "texto", "prefixo=$ "], &[]);
    let (config, _) = ok(d, &["adapter", "config", "texto"], &[]);
    assert_eq!(config.trim(), "prefixo=$");
    let err = fails(d, &["adapter", "config", "texto", "nao_existe=1"]);
    assert!(err.contains("nao_existe"), "{err}");

    // O segredo liberado vem da credencial de mesmo nome no cofre.
    ok(d, &["vault", "init"], &[]);
    ok(
        d,
        &["credential", "add", "texto_token", "-u", "api"],
        &[("PONGATE_PASSWORD", "SEGREDO-123")],
    );

    let script = d.join("texto.pg");
    std::fs::write(&script, SCRIPT).unwrap();
    let script = script.to_string_lossy().into_owned();
    let run_args = [
        "run",
        script.as_str(),
        "--host",
        "192.0.2.10",
        "--name",
        "r1",
        "--platform",
        "texto_cli",
        "-u",
        "admin",
        "--json",
    ];
    let (stdout, stderr) = ok(d, &run_args, &[("PONGATE_PASSWORD", "x")]);
    assert!(
        stderr.contains("SHOW VERSION | 3 | segredo com 11 caracteres | $ linha"),
        "{stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["vars"]["e"]["raw"], "token SEGREDO-123");
    let id = report["history_id"].as_str().unwrap().to_owned();

    // No histórico o valor do segredo vira *** (fora o texto do script,
    // gravado como está).
    let (show, _) = ok(d, &["history", "show", &id, "--json"], &[]);
    let mut run: serde_json::Value = serde_json::from_str(&show).unwrap();
    run["script"]["source"] = serde_json::Value::Null;
    let show = run.to_string();
    assert!(!show.contains("SEGREDO-123"), "{show}");
    assert!(show.contains("token ***"), "{show}");

    // Desligado, a tag deixa de existir.
    ok(d, &["adapter", "disable", "texto"], &[]);
    let out = pongate(d, &run_args, &[("PONGATE_PASSWORD", "x")]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("texto"), "{err}");
    ok(d, &["adapter", "enable", "texto"], &[]);

    let err = fails(d, &["adapter", "remove", "texto"]);
    assert!(err.contains("--yes"), "{err}");
    ok(d, &["adapter", "remove", "texto", "--yes"], &[]);
    let (list, stderr) = ok(d, &["adapter", "list"], &[]);
    assert!(
        list.is_empty() && stderr.contains("nenhum adapter"),
        "{stderr}"
    );
    let err = fails(d, &["adapter", "show", "texto"]);
    assert!(err.contains("não está instalado"), "{err}");
}

#[test]
fn broken_component_is_not_installed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let source = d.join("quebrado");
    std::fs::create_dir_all(source.join("drivers")).unwrap();
    let example = example();
    let example = Path::new(&example);
    std::fs::copy(
        example.join("pongate-adapter.toml"),
        source.join("pongate-adapter.toml"),
    )
    .unwrap();
    std::fs::copy(
        example.join("drivers/texto_cli.toml"),
        source.join("drivers/texto_cli.toml"),
    )
    .unwrap();
    std::fs::write(source.join("adapter.wasm"), b"nada").unwrap();
    let err = fails(
        d,
        &["adapter", "install", &source.to_string_lossy(), "--yes"],
    );
    assert!(err.contains("inválido"), "{err}");
    let (list, _) = ok(d, &["adapter", "list", "--json"], &[]);
    assert_eq!(list.trim(), "[]");
}
