//! Mesma bateria de testes em todos os bancos.
//!
//! O SQLite roda sempre. Os outros rodam quando a URL está na variável de
//! ambiente (o CI sobe os serviços):
//! `PONGATE_TEST_POSTGRES`, `PONGATE_TEST_MYSQL` e `PONGATE_TEST_MONGODB`.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use pongate_store::{Collection, Record, RunFilter, RunRow, Store, StoreError};
use serde_json::json;

async fn exercise(store: &dyn Store) {
    // Limpa restos de execuções anteriores (bancos externos persistem).
    for collection in Collection::ALL {
        for record in store.list(collection).await.unwrap() {
            store.delete(collection, &record.name).await.unwrap();
        }
    }

    assert!(
        store
            .get(Collection::Devices, "sw01")
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.list(Collection::Devices).await.unwrap().is_empty());

    let sw02 = Record::new(
        "sw02",
        json!({"host": "10.0.0.2", "vars": {"vlan": 120, "x": [1, 2.5, null, true]}}),
    );
    let sw01 = Record::new("sw01", json!({"host": "10.0.0.1", "name": "ção"}));
    store.insert(Collection::Devices, &sw02).await.unwrap();
    store.insert(Collection::Devices, &sw01).await.unwrap();

    // Nome igual em outra coleção não conflita.
    store
        .insert(Collection::Groups, &Record::new("sw01", json!({})))
        .await
        .unwrap();

    // Diferença de maiúscula é outro nome.
    store
        .insert(Collection::Devices, &Record::new("SW01", json!({})))
        .await
        .unwrap();

    let err = store.insert(Collection::Devices, &sw01).await.unwrap_err();
    assert!(matches!(err, StoreError::Duplicate { .. }), "{err:?}");

    assert_eq!(
        store.get(Collection::Devices, "sw02").await.unwrap(),
        Some(sw02.clone())
    );
    let names: Vec<_> = store
        .list(Collection::Devices)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(names, ["SW01", "sw01", "sw02"]);

    let changed = Record::new("sw01", json!({"host": "10.0.0.11"}));
    assert!(store.update(Collection::Devices, &changed).await.unwrap());
    // Gravar o mesmo conteúdo de novo ainda conta como existente.
    assert!(store.update(Collection::Devices, &changed).await.unwrap());
    assert_eq!(
        store.get(Collection::Devices, "sw01").await.unwrap(),
        Some(changed)
    );
    assert!(
        !store
            .update(Collection::Devices, &Record::new("nada", json!({})))
            .await
            .unwrap()
    );

    assert!(store.delete(Collection::Devices, "sw01").await.unwrap());
    assert!(!store.delete(Collection::Devices, "sw01").await.unwrap());
    assert!(
        store
            .get(Collection::Devices, "sw01")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get(Collection::Groups, "sw01")
            .await
            .unwrap()
            .is_some()
    );

    exercise_runs(store).await;
}

fn run(id: &str, started_at: i64, device: &str, status: &str, trigger: &str) -> RunRow {
    RunRow {
        id: id.to_owned(),
        started_at,
        device: device.to_owned(),
        script: "vlan.pg".to_owned(),
        status: status.to_owned(),
        trigger: trigger.to_owned(),
        data: json!({
            "steps": [{ "output": { "structured": { "values": { "1.3.6.1.2.1.1.5.0": "R1" } } } }],
            "texto": "ção",
            "$campo": 1,
        }),
    }
}

async fn exercise_runs(store: &dyn Store) {
    store.delete_runs_before(i64::MAX).await.unwrap();
    assert!(store.get_run("nada").await.unwrap().is_none());

    let a = run("0001-aaaa", 1_000, "sw01", "running", "manual");
    let b = run("0002-bbbb", 2_000, "sw02", "failed", "schedule");
    let c = run("0003-cccc", 3_000, "sw01", "ok", "api");
    for r in [&a, &b, &c] {
        store.insert_run(r).await.unwrap();
    }
    let err = store.insert_run(&a).await.unwrap_err();
    assert!(matches!(err, StoreError::Duplicate { .. }), "{err:?}");

    let mut done = a.clone();
    done.status = "ok".to_owned();
    done.data["duration_ms"] = json!(42);
    assert!(store.update_run(&done).await.unwrap());
    assert!(store.update_run(&done).await.unwrap());
    assert!(
        !store
            .update_run(&run("9999", 1, "x", "ok", "manual"))
            .await
            .unwrap()
    );
    assert_eq!(
        store.get_run("0001-aaaa").await.unwrap(),
        Some(done.clone())
    );

    let ids = |runs: Vec<RunRow>| runs.into_iter().map(|r| r.id).collect::<Vec<_>>();
    let all = store.list_runs(&RunFilter::default()).await.unwrap();
    assert_eq!(ids(all), ["0003-cccc", "0002-bbbb", "0001-aaaa"]);

    let filter = RunFilter {
        device: Some("sw01".to_owned()),
        ..RunFilter::default()
    };
    assert_eq!(
        ids(store.list_runs(&filter).await.unwrap()),
        ["0003-cccc", "0001-aaaa"]
    );
    assert_eq!(store.count_runs(&filter).await.unwrap(), 2);

    let filter = RunFilter {
        since: Some(1_500),
        until: Some(3_000),
        ..RunFilter::default()
    };
    assert_eq!(ids(store.list_runs(&filter).await.unwrap()), ["0002-bbbb"]);

    let filter = RunFilter {
        status: Some("ok".to_owned()),
        trigger: Some("api".to_owned()),
        ..RunFilter::default()
    };
    assert_eq!(ids(store.list_runs(&filter).await.unwrap()), ["0003-cccc"]);

    let filter = RunFilter {
        id_prefix: Some("0002".to_owned()),
        ..RunFilter::default()
    };
    assert_eq!(ids(store.list_runs(&filter).await.unwrap()), ["0002-bbbb"]);

    let page = RunFilter {
        limit: 1,
        offset: 1,
        ..RunFilter::default()
    };
    assert_eq!(ids(store.list_runs(&page).await.unwrap()), ["0002-bbbb"]);
    let skip = RunFilter {
        offset: 2,
        ..RunFilter::default()
    };
    assert_eq!(ids(store.list_runs(&skip).await.unwrap()), ["0001-aaaa"]);
    assert_eq!(store.count_runs(&page).await.unwrap(), 3);

    assert_eq!(store.delete_runs_before(2_500).await.unwrap(), 2);
    assert_eq!(
        ids(store.list_runs(&RunFilter::default()).await.unwrap()),
        ["0003-cccc"]
    );
    assert_eq!(store.delete_runs_before(i64::MAX).await.unwrap(), 1);

    // Regressão: filtro diferencia maiúsculas e acentos em todos os bancos
    // (o MySQL achava `R1` procurando `r1`), e o texto volta igual.
    let mut upper = run("0004-dddd", 4_000, "R1", "ok", "manual");
    upper.script = "Backup.pg".to_owned();
    let lower = run("0005-eeee", 5_000, "r1", "ok", "manual");
    let accent = run("0006-ffff", 6_000, "são-paulo", "ok", "manual");
    for r in [&upper, &lower, &accent] {
        store.insert_run(r).await.unwrap();
    }
    for (device, expected) in [
        ("r1", vec!["0005-eeee"]),
        ("R1", vec!["0004-dddd"]),
        ("sao-paulo", vec![]),
        ("são-paulo", vec!["0006-ffff"]),
    ] {
        let filter = RunFilter {
            device: Some(device.to_owned()),
            ..RunFilter::default()
        };
        assert_eq!(
            ids(store.list_runs(&filter).await.unwrap()),
            expected,
            "{device}"
        );
        assert_eq!(
            store.count_runs(&filter).await.unwrap(),
            expected.len() as u64
        );
    }
    let filter = RunFilter {
        script: Some("backup.pg".to_owned()),
        ..RunFilter::default()
    };
    assert!(store.list_runs(&filter).await.unwrap().is_empty());
    assert_eq!(store.get_run("0004-dddd").await.unwrap(), Some(upper));
    assert_eq!(store.get_run("0006-ffff").await.unwrap(), Some(accent));
    store.delete_runs_before(i64::MAX).await.unwrap();
}

async fn external(var: &str) -> Option<Box<dyn Store>> {
    let url = std::env::var(var).ok().filter(|u| !u.is_empty())?;
    Some(pongate_store::connect(&url).await.unwrap())
}

#[tokio::test]
async fn sqlite_memory() {
    let store = pongate_store::connect("sqlite::memory:").await.unwrap();
    assert_eq!(store.backend(), "sqlite");
    exercise(store.as_ref()).await;
}

#[tokio::test]
async fn sqlite_file_persists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dados").join("pongate.db");
    let url = path.to_string_lossy().into_owned();
    {
        let store = pongate_store::connect(&url).await.unwrap();
        exercise(store.as_ref()).await;
    }
    let store = pongate_store::connect(&format!("sqlite://{url}"))
        .await
        .unwrap();
    assert!(
        store
            .get(Collection::Devices, "sw02")
            .await
            .unwrap()
            .is_some()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn sqlite_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("novo.db");
    let url = path.to_string_lossy().into_owned();
    drop(pongate_store::connect(&url).await.unwrap());
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");

    // Banco antigo aberto para todos é fechado.
    let old = dir.path().join("antigo.db");
    std::fs::write(&old, b"").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
    drop(
        pongate_store::connect(&old.to_string_lossy())
            .await
            .unwrap(),
    );
    let mode = std::fs::metadata(&old).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");
}

#[tokio::test]
async fn shared_connection() {
    let shared = pongate_store::connect_shared("sqlite::memory:")
        .await
        .unwrap();
    let a: Box<dyn Store> = Box::new(shared.clone());
    let b: Box<dyn Store> = Box::new(shared);
    a.insert(
        Collection::Devices,
        &pongate_store::Record::new("r1", serde_json::json!({})),
    )
    .await
    .unwrap();
    assert!(b.get(Collection::Devices, "r1").await.unwrap().is_some());
}

#[tokio::test]
async fn postgres() {
    if let Some(store) = external("PONGATE_TEST_POSTGRES").await {
        exercise(store.as_ref()).await;
    }
}

#[tokio::test]
async fn mysql() {
    if let Some(store) = external("PONGATE_TEST_MYSQL").await {
        exercise(store.as_ref()).await;
    }
}

#[tokio::test]
async fn mongodb() {
    if let Some(store) = external("PONGATE_TEST_MONGODB").await {
        exercise(store.as_ref()).await;
    }
}
