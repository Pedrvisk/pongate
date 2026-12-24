//! Agendamentos: validação, cron com fuso, banco, paralelismo e disparos.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use pongate_inventory::Selector;
use pongate_schedule::{LastRun, Schedule, ScheduleError, Schedules, due, run_bounded};

fn olts() -> Selector {
    Selector {
        kinds: vec!["olt".to_owned()],
        platforms: vec!["huawei*".to_owned()],
        ..Selector::default()
    }
}

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

#[test]
fn validation() {
    let ok = Schedule::new("backup-olts", "/x/backup.pg", "0 3 * * *", olts());
    ok.validate().unwrap();

    let check = |f: &dyn Fn(&mut Schedule), expected: &str| {
        let mut s = ok.clone();
        f(&mut s);
        let err = s.validate().unwrap_err().to_string();
        assert!(err.contains(expected), "esperava {expected:?}: {err}");
    };
    check(&|s| s.cron = "61 * * * *".to_owned(), "cron");
    check(&|s| s.cron = "amanhã".to_owned(), "cron");
    check(
        &|s| s.timezone = Some("Marte/Olympus".to_owned()),
        "unknown time zone",
    );
    check(&|s| s.max_parallel = 0, "max_parallel");
    check(&|s| s.max_parallel = 65, "max_parallel");
    check(&|s| s.targets = Selector::default(), "no targets");
    check(&|s| s.name = "com espaço".to_owned(), "name");
    check(&|s| s.script = " ".to_owned(), "script");
    check(&|s| s.host_key = Some("talvez".to_owned()), "host_key");

    for cron in ["@daily", "*/5 * * * *", "0 0 3 * * MON-FRI", "30 2 * * 1#1"] {
        let mut s = ok.clone();
        s.cron = cron.to_owned();
        s.validate().unwrap();
    }
}

#[test]
fn next_fire_respects_timezone() {
    let mut s = Schedule::new("x", "x.pg", "0 3 * * *", olts());
    s.timezone = Some("America/Sao_Paulo".to_owned()); // UTC-3, sem horário de verão
    let next = s.next_after(utc("2026-12-20T12:00:00Z")).unwrap();
    assert_eq!(next, utc("2026-12-21T06:00:00Z"));
    s.timezone = Some("UTC".to_owned());
    assert_eq!(
        s.next_after(utc("2026-12-20T12:00:00Z")).unwrap(),
        utc("2026-12-21T03:00:00Z")
    );
    // Exclusivo: no horário exato vai para o próximo.
    assert_eq!(
        s.next_after(utc("2026-12-21T03:00:00Z")).unwrap(),
        utc("2026-12-22T03:00:00Z")
    );
    let up = s.upcoming(utc("2026-12-20T12:00:00Z"), 3).unwrap();
    assert_eq!(up.len(), 3);
    assert_eq!(up[2], utc("2026-12-23T03:00:00Z"));
    assert!(s.describe().is_some());
}

#[test]
fn due_picks_enabled_and_collapses_missed_runs() {
    let mut a = Schedule::new("a", "a.pg", "*/10 * * * *", olts());
    a.timezone = Some("UTC".to_owned());
    let mut b = a.clone();
    b.name = "b".to_owned();
    b.enabled = false;
    let mut c = a.clone();
    c.name = "c".to_owned();
    c.cron = "0 3 * * *".to_owned();
    let list = vec![a, b, c];

    let from = utc("2026-12-20T12:00:00Z");
    assert!(due(&list, from, utc("2026-12-20T12:05:00Z")).is_empty());
    assert_eq!(
        due(&list, from, utc("2026-12-20T12:10:00Z")),
        vec![("a".to_owned(), utc("2026-12-20T12:10:00Z"))]
    );
    // Máquina parada por uma hora: roda uma vez, com o disparo mais recente.
    assert_eq!(
        due(&list, from, utc("2026-12-20T13:05:00Z")),
        vec![("a".to_owned(), utc("2026-12-20T13:00:00Z"))]
    );
}

#[tokio::test]
async fn crud_in_the_database() {
    let store = pongate_store::connect("sqlite::memory:").await.unwrap();
    let schedules = Schedules::new(store);
    let mut s = Schedule::new("backup-olts", "/x/backup.pg", "0 3 * * *", olts());
    s.vars.insert("vlan".to_owned(), serde_json::json!(10));
    schedules.add(&s).await.unwrap();
    assert!(matches!(
        schedules.add(&s).await,
        Err(ScheduleError::AlreadyExists(_))
    ));
    assert_eq!(schedules.get("backup-olts").await.unwrap(), s);

    s.max_parallel = 5;
    s.enabled = false;
    schedules.save(&s).await.unwrap();
    assert_eq!(schedules.get("backup-olts").await.unwrap().max_parallel, 5);

    let last = LastRun {
        batch: "b1".to_owned(),
        started_at: "2026-12-20T03:00:00Z".to_owned(),
        started_at_ms: 1,
        duration_ms: 10,
        total: 3,
        ok: 2,
        failed: 1,
    };
    schedules
        .record_last_run("backup-olts", last.clone())
        .await
        .unwrap();
    let read = schedules.get("backup-olts").await.unwrap();
    assert_eq!(read.last_run, Some(last));
    assert!(!read.enabled);

    let mut bad = s.clone();
    bad.name = "outro".to_owned();
    bad.cron = "x".to_owned();
    assert!(schedules.add(&bad).await.is_err());
    let mut missing = s.clone();
    missing.name = "nao-existe".to_owned();
    assert!(matches!(
        schedules.save(&missing).await,
        Err(ScheduleError::NotFound(_))
    ));

    assert_eq!(schedules.list().await.unwrap().len(), 1);
    schedules.remove("backup-olts").await.unwrap();
    assert!(matches!(
        schedules.remove("backup-olts").await,
        Err(ScheduleError::NotFound(_))
    ));
}

#[tokio::test]
async fn bounded_parallelism_never_exceeds_the_limit() {
    for limit in [1usize, 3, 5] {
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let items: Vec<u64> = (0..20).collect();
        let results = run_bounded(items, limit, |i| {
            let running = running.clone();
            let peak = peak.clone();
            async move {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                // Durações diferentes: quem termina antes libera a vaga.
                tokio::time::sleep(Duration::from_millis(5 + (i % 4) * 7)).await;
                running.fetch_sub(1, Ordering::SeqCst);
                if i % 7 == 3 { Err(i) } else { Ok(i) }
            }
        })
        .await;
        assert_eq!(results.len(), 20, "todos rodam, mesmo com falhas");
        assert_eq!(results.iter().filter(|r| r.is_err()).count(), 3);
        assert_eq!(peak.load(Ordering::SeqCst), limit, "limit {limit}");
    }
}

#[test]
fn json_shape_is_stable() {
    let s = Schedule::new("a", "a.pg", "@daily", olts());
    let value = serde_json::to_value(&s).unwrap();
    assert_eq!(value["targets"]["kinds"][0], "olt");
    assert_eq!(value["max_parallel"], 3);
    assert_eq!(value["enabled"], true);
    // Registro antigo/mínimo carrega com os padrões.
    let min: Schedule = serde_json::from_value(serde_json::json!({
        "name": "m", "script": "m.pg", "cron": "@hourly", "targets": {"tags": ["prod"]}
    }))
    .unwrap();
    assert_eq!(min.max_parallel, 3);
    assert!(min.enabled);
    let _ = Utc.timestamp_opt(0, 0);
}
