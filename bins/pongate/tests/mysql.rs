//! Adapter MySQL do catálogo pela CLI: instalar, liberar banco e
//! credencial, consultar e gravar num script e conferir que nenhuma senha
//! fica no histórico.
//!
//! O teste com banco de verdade só roda com
//! `PONGATE_TEST_MYSQL=mysql://root:senha@127.0.0.1:3306/banco`.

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

#[test]
fn install_allow_and_deny() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // Nada liberado no manifesto: instala sem perguntar.
    let (_, stderr) = ok(d, &["adapter", "install", "mysql"], &[]);
    assert!(stderr.contains("mysql 0.1.0 instalado"), "{stderr}");

    let out = pongate(d, &["adapter", "allow", "mysql"], &[]);
    assert!(!out.status.success());
    let out = pongate(d, &["adapter", "allow", "mysql", "--db", "sem-porta"], &[]);
    assert!(!out.status.success());

    let (_, stderr) = ok(
        d,
        &[
            "adapter",
            "allow",
            "mysql",
            "--db",
            "10.0.0.5:3306",
            "--db",
            "*.db.lab:3306",
            "--secret",
            "banco",
        ],
        &[],
    );
    assert!(
        stderr.contains("bancos 10.0.0.5:3306, *.db.lab:3306; segredos banco"),
        "{stderr}"
    );
    let (show, _) = ok(d, &["adapter", "show", "mysql"], &[]);
    assert!(show.contains("liberado depois"), "{show}");
    let (json, _) = ok(d, &["adapter", "list", "--json"], &[]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        json[0]["permissions"]["db"],
        serde_json::json!(["10.0.0.5:3306", "*.db.lab:3306"])
    );

    let (_, stderr) = ok(
        d,
        &["adapter", "deny", "mysql", "--db", "10.0.0.5:3306"],
        &[],
    );
    assert!(stderr.contains("bancos *.db.lab:3306;"), "{stderr}");
}

/// O catálogo embutido é cópia de `adapters/mysql` (veja
/// `adapters/build-catalog.sh`).
#[test]
fn catalog_matches_adapter_source() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in ["pongate-adapter.toml", "adapter.wasm"] {
        let source = std::fs::read(root.join("../../adapters/mysql").join(file)).unwrap();
        let copy = std::fs::read(root.join("catalog/mysql").join(file)).unwrap();
        assert!(
            source == copy,
            "{file} difere; rode adapters/build-catalog.sh mysql"
        );
    }
}

/// (usuário, senha, host:porta) do MySQL de teste.
fn test_mysql() -> Option<(String, String, String)> {
    let url = std::env::var("PONGATE_TEST_MYSQL").ok()?;
    let rest = url.strip_prefix("mysql://")?;
    let (login, place) = rest.rsplit_once('@')?;
    let (user, password) = login.split_once(':')?;
    Some((
        user.to_owned(),
        password.to_owned(),
        place.split('/').next()?.to_owned(),
    ))
}

const URL_PASSWORD: &str = "Url-Senha-987";

#[test]
fn script_reads_and_writes_real_mysql() {
    let Some((user, password, host_port)) = test_mysql() else {
        eprintln!("PONGATE_TEST_MYSQL não definido; pulando");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(d, &["adapter", "install", "mysql"], &[]);
    ok(
        d,
        &[
            "adapter", "allow", "mysql", "--db", &host_port, "--secret", "banco",
        ],
        &[],
    );
    ok(d, &["vault", "init"], &[]);
    ok(
        d,
        &["credential", "add", "banco", "-u", &user],
        &[("PONGATE_PASSWORD", password.as_str())],
    );

    let run = |name: &str, script: String, extra: &[&str]| {
        let path = d.join(name);
        std::fs::write(&path, script).unwrap();
        let path = path.to_string_lossy().into_owned();
        let mut args = vec![
            "run",
            path.as_str(),
            "--host",
            "192.0.2.10",
            "--name",
            "olt-1",
            "--platform",
            "cisco_ios",
            "-u",
            "admin",
        ];
        args.extend_from_slice(extra);
        ok(d, &args, &[("PONGATE_PASSWORD", "x")])
    };

    // Preparação com a credencial do cofre: base, tabela e um usuário que
    // depois entra com a senha escrita na URL.
    let admin = format!("url=\"mysql://{host_port}/mysql\" credential=\"banco\"");
    let setup = format!(
        "<mysql {admin}>CREATE DATABASE IF NOT EXISTS pgcli</mysql>\n\
         <mysql {admin}>DROP TABLE IF EXISTS pgcli.onus</mysql>\n\
         <mysql {admin}>DROP TABLE IF EXISTS pgcli.pongate_coletas</mysql>\n\
         <mysql {admin}>CREATE TABLE pgcli.onus (id INT AUTO_INCREMENT PRIMARY KEY, olt VARCHAR(32), serial VARCHAR(32))</mysql>\n\
         <mysql {admin}>CREATE USER IF NOT EXISTS 'pgcli'@'%' IDENTIFIED BY '{URL_PASSWORD}'</mysql>\n\
         <mysql {admin}>GRANT ALL ON pgcli.* TO 'pgcli'@'%'</mysql>\n"
    );
    run("setup.pg", setup, &["--no-history"]);

    let script = format!(
        "<mysql url=\"mysql://pgcli:{URL_PASSWORD}@{host_port}/pgcli\" p1=\"{{{{ device.name }}}}\" p2=\"DACM0001\" as=\"ins\">\n\
         INSERT INTO onus (olt, serial) VALUES (?, ?)\n\
         </mysql>\n\
         <mysql url=\"mysql://{host_port}/pgcli\" user=\"pgcli\" password=\"{URL_PASSWORD}\" p1=\"{{{{ device.name }}}}\" as=\"rows\">\n\
         SELECT olt, serial FROM onus WHERE olt = ?\n\
         </mysql>\n\
         <log>{{{{ ins.structured.affected }}}} | {{{{ rows.structured.count }}}} | {{{{ rows.structured.first.serial }}}}</log>\n"
    );
    let (stdout, stderr) = run("onus.pg", script, &["--json"]);
    assert!(stderr.contains("1 | 1 | DACM0001"), "{stderr}");
    assert!(!stderr.contains(URL_PASSWORD), "{stderr}");
    assert!(!stdout.contains(URL_PASSWORD), "{stdout}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let id = report["history_id"].as_str().unwrap().to_owned();

    // No histórico (inclusive o texto do script) a senha vira ***.
    let (show, _) = ok(d, &["history", "show", &id, "--json"], &[]);
    assert!(!show.contains(URL_PASSWORD), "{show}");
    assert!(show.contains("pgcli:***@"), "{show}");

    // A receita do adapter, com a URL e a credencial padrão.
    ok(
        d,
        &[
            "adapter",
            "config",
            "mysql",
            &format!("url=mysql://{host_port}/pgcli"),
            "credential=banco",
        ],
        &[],
    );
    let recipe = format!(
        "{}/../../adapters/mysql/examples/coleta.pg",
        env!("CARGO_MANIFEST_DIR")
    );
    let recipe = std::fs::read_to_string(recipe).unwrap();
    let (stdout, _) = run("coleta.pg", recipe.clone(), &["--var", "nota=placa nova"]);
    assert!(stdout.contains("olt-1: coleta 1 gravada"), "{stdout}");
    assert!(stdout.contains("placa nova"), "{stdout}");
    let (stdout, _) = run("coleta.pg", recipe, &["--no-history"]);
    assert!(stdout.contains("2 coleta(s) recente(s)"), "{stdout}");

    // Banco fora da lista: recusado antes de conectar.
    let path = d.join("fora.pg");
    std::fs::write(
        &path,
        "<mysql url=\"mysql://192.0.2.99:3306/x\" credential=\"banco\">SELECT 1</mysql>\n",
    )
    .unwrap();
    let path = path.to_string_lossy().into_owned();
    let out = pongate(
        d,
        &[
            "run",
            &path,
            "--host",
            "192.0.2.10",
            "--platform",
            "cisco_ios",
            "-u",
            "admin",
            "--no-history",
        ],
        &[("PONGATE_PASSWORD", "x")],
    );
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("não liberado"), "{err}");
}
