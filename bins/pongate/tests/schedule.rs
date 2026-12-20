//! Agendamentos pela CLI contra o SSH falso: alvos por tipo e plataforma,
//! paralelismo limitado, falha isolada, histórico e o daemon.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Output};

use pongate_testkit::{FakeSshServer, SshServerOptions};
use serde_json::Value;

fn pongate(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pongate"))
        .args(args)
        .env("PONGATE_DB", dir.join("inv.db"))
        .env("PONGATE_MASTER_KEY_FILE", dir.join("master.key"))
        .env("PONGATE_PASSWORD", "cisco")
        .env("PONGATE_ENABLE_PASSWORD", "enable123")
        .env_remove("PONGATE_MASTER_KEY")
        .env_remove("PONGATE_USERNAME")
        .env_remove("PONGATE_SNMP_COMMUNITY")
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

fn fails(dir: &Path, args: &[&str]) -> (String, String) {
    let out = pongate(dir, args);
    assert!(!out.status.success(), "{args:?} deveria falhar");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Inventário com 6 OLTs (4 "huawei", 2 "zte") e 1 switch, todos no SSH
/// falso. As OLTs herdam o tipo do grupo.
fn inventory(d: &Path, port: u16) {
    ok(d, &["vault", "init"]);
    ok(d, &["credential", "add", "noc", "-u", "admin"]);
    ok(
        d,
        &[
            "group",
            "add",
            "olts",
            "--kind",
            "olt",
            "--credential",
            "noc",
        ],
    );
    let port = format!("ssh={port}");
    for (name, platform) in [
        ("olt-1", "huawei_smartax"),
        ("olt-2", "huawei_smartax"),
        ("olt-3", "huawei_smartax"),
        ("olt-4", "huawei_smartax"),
        ("olt-5", "zte_c600"),
        ("olt-6", "zte_c600"),
    ] {
        // Plataformas de mentira para o seletor; o SSH falso responde
        // como Cisco, então o driver usado é o do equipamento editado.
        ok(
            d,
            &[
                "device",
                "add",
                name,
                "--host",
                "127.0.0.1",
                "--platform",
                platform,
                "--port",
                &port,
                "--group",
                "olts",
            ],
        );
    }
    ok(
        d,
        &[
            "device",
            "add",
            "sw-1",
            "--host",
            "127.0.0.1",
            "--platform",
            "cisco_ios",
            "--kind",
            "switch",
            "--credential",
            "noc",
            "--port",
            &port,
        ],
    );
}

fn script(d: &Path) -> String {
    let path = d.join("coleta.pg");
    std::fs::write(
        &path,
        "<ssh as=\"version\">show version</ssh>\n<wait seconds=\"1\"/>\n<log>{{ device.name }} {{ device.kind }}</log>\n",
    )
    .unwrap();
    path.display().to_string()
}

/// Quantas execuções estavam rodando ao mesmo tempo, no máximo.
fn peak_overlap(runs: &[Value]) -> usize {
    let mut points: Vec<(i64, i32)> = Vec::new();
    for r in runs {
        points.push((r["started_at_ms"].as_i64().unwrap(), 1));
        points.push((r["finished_at_ms"].as_i64().unwrap(), -1));
    }
    // No mesmo instante, quem termina sai antes de quem entra.
    points.sort();
    let (mut now, mut peak) = (0i32, 0i32);
    for (_, delta) in points {
        now += delta;
        peak = peak.max(now);
    }
    peak as usize
}

#[tokio::test(flavor = "multi_thread")]
async fn schedule_runs_matching_devices_with_bounded_parallelism() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let port = server.port;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_owned();

    tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        inventory(d, port);
        // O SSH falso fala Cisco: as OLTs "huawei" usam o driver cisco_ios
        // de verdade, e as "zte" ficam com uma plataforma que não existe
        // (falham sem atrapalhar as outras).
        for n in 1..=4 {
            ok(
                d,
                &[
                    "device",
                    "edit",
                    &format!("olt-{n}"),
                    "--platform",
                    "cisco_ios",
                ],
            );
            ok(
                d,
                &["device", "edit", &format!("olt-{n}"), "--add-tag", "huawei"],
            );
        }
        let script = script(d);

        // Erros de cadastro aparecem na hora.
        let (_, err) = fails(
            d,
            &[
                "schedule",
                "add",
                "x",
                "--script",
                &script,
                "--cron",
                "0 3 * * *",
            ],
        );
        assert!(err.contains("diga em quais equipamentos"), "{err}");
        let (_, err) = fails(
            d,
            &[
                "schedule",
                "add",
                "x",
                "--script",
                &script,
                "--cron",
                "0 3 * * *",
                "--kind",
                "oltt",
            ],
        );
        assert!(err.contains("não existe"), "{err}");
        let (_, err) = fails(
            d,
            &[
                "schedule",
                "add",
                "x",
                "--script",
                &script,
                "--cron",
                "99 * * * *",
                "--kind",
                "olt",
            ],
        );
        assert!(err.contains("cron"), "{err}");
        let (_, err) = fails(
            d,
            &[
                "schedule",
                "add",
                "x",
                "--script",
                "nao-existe.pg",
                "--cron",
                "0 3 * * *",
                "--kind",
                "olt",
            ],
        );
        assert!(err.contains("não achei o script"), "{err}");

        // Só as OLTs com tag huawei, 2 por vez.
        let out = ok(
            d,
            &[
                "schedule",
                "add",
                "coleta-huawei",
                "--script",
                &script,
                "--cron",
                "0 3 * * *",
                "--timezone",
                "America/Sao_Paulo",
                "--kind",
                "olt",
                "--tag",
                "huawei",
                "--max-parallel",
                "2",
                "--host-key",
                "accept-any",
                "--var",
                "janela=madrugada",
            ],
        );
        assert!(out.contains("4 equipamento(s)"), "{out}");
        let dry = ok(d, &["schedule", "run-now", "coleta-huawei", "--dry-run"]);
        assert!(
            dry.contains("olt-1") && dry.contains("olt-4") && !dry.contains("olt-5"),
            "{dry}"
        );
        assert!(!dry.contains("sw-1"), "{dry}");

        let report: Value =
            serde_json::from_str(&ok(d, &["schedule", "run-now", "coleta-huawei", "--json"]))
                .unwrap();
        assert_eq!(report["total"], 4);
        assert_eq!(report["ok"], 4);
        assert_eq!(report["max_parallel"], 2);
        let batch = report["batch"].as_str().unwrap().to_owned();

        // Histórico: 4 execuções agendadas, mesma rodada, nunca mais de 2
        // ao mesmo tempo (cada uma espera 1 s, então se sobrepõem).
        let list: Value = serde_json::from_str(&ok(
            d,
            &["history", "list", "--trigger", "schedule", "--json"],
        ))
        .unwrap();
        let ids: Vec<String> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ids.len(), 4);
        let runs: Vec<Value> = ids
            .iter()
            .map(|id| serde_json::from_str(&ok(d, &["history", "show", id, "--json"])).unwrap())
            .collect();
        for run in &runs {
            assert_eq!(run["trigger"], "schedule");
            assert_eq!(run["trigger_name"], "coleta-huawei");
            assert_eq!(run["batch"], batch.as_str());
            assert_eq!(run["status"], "ok");
            assert_eq!(run["input_vars"]["janela"], "madrugada");
            assert_eq!(run["device"]["kind"], "olt");
        }
        assert_eq!(peak_overlap(&runs), 2, "{runs:#?}");

        // Resumo gravado no agendamento.
        let show: Value =
            serde_json::from_str(&ok(d, &["schedule", "show", "coleta-huawei", "--json"])).unwrap();
        assert_eq!(show["last_run"]["ok"], 4);
        assert_eq!(show["last_run"]["batch"], batch.as_str());
        assert_eq!(show["devices"].as_array().unwrap().len(), 4);
        assert_eq!(show["upcoming"].as_array().unwrap().len(), 5);
        let list = ok(d, &["schedule", "list"]);
        assert!(
            list.contains("coleta-huawei") && list.contains("4/4 ok"),
            "{list}"
        );

        // Todas as OLTs: as "zte" falham (plataforma desconhecida), as
        // outras seguem; a saída é falha.
        ok(
            d,
            &[
                "schedule",
                "edit",
                "coleta-huawei",
                "--kind",
                "olt",
                "--max-parallel",
                "3",
            ],
        );
        let (stdout, stderr) = fails(d, &["schedule", "run-now", "coleta-huawei", "--json"]);
        let report: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["total"], 6);
        assert_eq!(report["ok"], 4);
        assert_eq!(report["failed"], 2);
        assert!(
            stderr.contains("[olt-5] falhou: plataforma desconhecida"),
            "{stderr}"
        );
        assert!(!stdout.contains("cisco\"") && !stderr.contains("enable123"));

        // Ligar, desligar, remover.
        ok(d, &["schedule", "disable", "coleta-huawei"]);
        assert!(ok(d, &["schedule", "list"]).contains("desligado"));
        ok(d, &["schedule", "enable", "coleta-huawei"]);
        ok(d, &["schedule", "remove", "coleta-huawei"]);
        assert!(
            fails(d, &["schedule", "show", "coleta-huawei"])
                .1
                .contains("não existe")
        );
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_fires_on_time() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let port = server.port;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_owned();

    tokio::task::spawn_blocking(move || {
        let d = d.as_path();
        inventory(d, port);
        let script = script(d);
        // De segundo em segundo (6 campos), só o switch.
        ok(
            d,
            &[
                "schedule",
                "add",
                "sw",
                "--script",
                &script,
                "--cron",
                "* * * * * *",
                "--kind",
                "switch",
                "--host-key",
                "accept-any",
            ],
        );
        // Desligado não dispara.
        ok(
            d,
            &[
                "schedule",
                "add",
                "parado",
                "--script",
                &script,
                "--cron",
                "* * * * * *",
                "--kind",
                "olt",
                "--disabled",
            ],
        );
        let started = std::time::Instant::now();
        let out = pongate(d, &["schedule", "daemon", "--max-rounds", "1"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{stderr}");
        assert!(started.elapsed().as_secs() < 30, "{stderr}");
        assert!(stderr.contains("[sw-1] ok"), "{stderr}");
        assert!(!stderr.contains("olt-"), "{stderr}");

        let list: Value = serde_json::from_str(&ok(
            d,
            &["history", "list", "--trigger", "schedule", "--json"],
        ))
        .unwrap();
        let runs = list.as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["device"]["name"], "sw-1");
    })
    .await
    .unwrap();
}
