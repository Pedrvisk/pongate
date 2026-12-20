//! Mesma bateria de testes em todos os bancos.
//!
//! O SQLite roda sempre. Os outros rodam quando a URL está na variável de
//! ambiente (o CI sobe os serviços):
//! `PONGATE_TEST_POSTGRES`, `PONGATE_TEST_MYSQL` e `PONGATE_TEST_MONGODB`.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use pongate_store::{Collection, Record, Store, StoreError};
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
    let sw01 = Record::new("sw01", json!({"host": "10.0.0.1", "nome": "ção"}));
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
