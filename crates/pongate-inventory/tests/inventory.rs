//! Inventário e cofre de ponta a ponta. Roda no SQLite em memória e, quando
//! as variáveis `PONGATE_TEST_POSTGRES`, `PONGATE_TEST_MYSQL` e
//! `PONGATE_TEST_MONGODB` existem, também nesses bancos.

#![allow(clippy::unwrap_used)] // helpers de teste fora de #[test]

use pongate_core::{Credential, CredentialKind, Device, Secret};
use pongate_inventory::{
    DeviceEntry, Group, Inventory, InventoryError, InventoryFile, MasterKey, Vault,
};
use pongate_store::Collection;
use serde_json::json;

fn password(name: &str, user: &str, pass: &str) -> Credential {
    Credential {
        name: name.to_owned(),
        kind: CredentialKind::Password {
            username: user.to_owned(),
            password: Secret::new(pass),
            enable: Some(Secret::new("en4ble")),
        },
    }
}

fn device(name: &str, groups: &[&str]) -> DeviceEntry {
    let mut device = Device::new(name, format!("{name}.lab"), "cisco_ios");
    device.groups = groups.iter().map(|g| (*g).to_owned()).collect();
    DeviceEntry::new(device)
}

async fn open(url: &str) -> Inventory {
    let store = pongate_store::connect(url).await.unwrap();
    // Bancos externos persistem entre execuções: começa do zero.
    for collection in Collection::ALL {
        for record in store.list(collection).await.unwrap() {
            store.delete(collection, &record.name).await.unwrap();
        }
    }
    Inventory::from_store(store)
}

async fn exercise(url: &str) {
    let inv = open(url).await;
    let key = MasterKey::generate();
    let vault = Vault::new(&key);

    // Credenciais cifradas.
    inv.add_credential(&vault, &password("noc", "admin", "s3cr3t"))
        .await
        .unwrap();
    inv.add_credential(&vault, &password("local", "root", "r00t"))
        .await
        .unwrap();
    assert!(matches!(
        inv.add_credential(&vault, &password("noc", "x", "y")).await,
        Err(InventoryError::AlreadyExists { .. })
    ));
    let noc = inv.credential(&vault, "noc").await.unwrap();
    assert_eq!(noc, password("noc", "admin", "s3cr3t"));

    // Outra chave é recusada, tanto para ler quanto para gravar.
    let other = Vault::new(&MasterKey::generate());
    assert!(matches!(
        inv.credential(&other, "noc").await,
        Err(InventoryError::WrongKey)
    ));
    assert!(matches!(
        inv.add_credential(&other, &password("x", "x", "x")).await,
        Err(InventoryError::WrongKey)
    ));

    // Grupos e herança.
    let mut core = Group::new("core");
    core.credential = Some("noc".to_owned());
    core.vars.insert("site".to_owned(), json!("sp"));
    core.vars.insert("vlan".to_owned(), json!(10));
    inv.add_group(&core).await.unwrap();
    let mut lab = Group::new("lab");
    lab.vars.insert("vlan".to_owned(), json!(20));
    lab.vars.insert("env".to_owned(), json!("lab"));
    inv.add_group(&lab).await.unwrap();

    let mut sw01 = device("sw01", &["core", "lab"]);
    sw01.device.vars.insert("env".to_owned(), json!("prod"));
    inv.add_device(&sw01).await.unwrap();
    let mut sw02 = device("sw02", &["lab"]);
    sw02.credential = Some("local".to_owned());
    inv.add_device(&sw02).await.unwrap();
    inv.add_device(&device("sw03", &[])).await.unwrap();

    let resolved = inv.resolve(&vault, "sw01").await.unwrap();
    assert_eq!(resolved.credential.name, "noc");
    assert_eq!(resolved.credential_source, "group:core");
    assert_eq!(resolved.device.vars["site"], json!("sp"));
    assert_eq!(
        resolved.device.vars["vlan"],
        json!(20),
        "último grupo vence"
    );
    assert_eq!(
        resolved.device.vars["env"],
        json!("prod"),
        "equipamento vence"
    );

    let resolved = inv.resolve(&vault, "sw02").await.unwrap();
    assert_eq!(resolved.credential.name, "local");
    assert_eq!(resolved.credential_source, "device");

    assert!(matches!(
        inv.resolve(&vault, "sw03").await,
        Err(InventoryError::NoCredential(_))
    ));
    assert!(matches!(
        inv.resolve(&vault, "nada").await,
        Err(InventoryError::NotFound { .. })
    ));

    // Referências conferidas.
    assert!(matches!(
        inv.add_device(&device("sw04", &["fantasma"])).await,
        Err(InventoryError::NotFound { kind: "grupo", .. })
    ));
    let mut bad = device("sw04", &[]);
    bad.credential = Some("fantasma".to_owned());
    assert!(inv.add_device(&bad).await.is_err());
    assert!(matches!(
        inv.add_device(&device("sw 04", &[])).await,
        Err(InventoryError::InvalidName(_))
    ));
    assert!(matches!(
        inv.add_device(&device("sw01", &[])).await,
        Err(InventoryError::AlreadyExists { .. })
    ));
    assert!(matches!(
        inv.remove_group("lab").await,
        Err(InventoryError::InUse { .. })
    ));
    assert!(matches!(
        inv.remove_credential("noc").await,
        Err(InventoryError::InUse { .. })
    ));

    let creds = inv.credentials().await.unwrap();
    let names: Vec<_> = creds
        .iter()
        .map(|c| (c.name.as_str(), c.kind.as_str(), c.used_by))
        .collect();
    assert_eq!(names, [("local", "password", 1), ("noc", "password", 1)]);

    // Troca de senha.
    assert!(
        !inv.save_credential(&vault, &password("noc", "admin", "nova"))
            .await
            .unwrap()
    );
    let resolved = inv.resolve(&vault, "sw01").await.unwrap();
    assert_eq!(resolved.credential, password("noc", "admin", "nova"));

    // Export/import em YAML, sem segredos.
    let yaml = inv.export().await.unwrap().to_yaml().unwrap();
    assert!(!yaml.contains("s3cr3t") && !yaml.contains("nova") && !yaml.contains("en4ble"));
    assert!(yaml.contains("credential: noc"), "{yaml}");

    inv.remove_device("sw01").await.unwrap();
    inv.remove_device("sw02").await.unwrap();
    inv.remove_group("lab").await.unwrap();
    assert_eq!(inv.devices().await.unwrap().len(), 1);

    let file = InventoryFile::from_yaml(&yaml).unwrap();
    let summary = inv.import(&file).await.unwrap();
    assert_eq!(summary.groups_created, 1);
    assert_eq!(summary.groups_updated, 1);
    assert_eq!(summary.devices_created, 2);
    assert_eq!(summary.devices_updated, 1);
    assert_eq!(inv.export().await.unwrap().to_yaml().unwrap(), yaml);

    // Import que cita grupo inexistente não grava nada.
    let broken = InventoryFile::from_yaml(
        "devices:\n  - name: novo\n    host: 10.9.9.9\n    groups: [nao_existe]\n",
    )
    .unwrap();
    assert!(inv.import(&broken).await.is_err());
    assert!(inv.device("novo").await.is_err());

    // Credencial sem uso pode sair.
    inv.remove_device("sw02").await.unwrap();
    inv.remove_credential("local").await.unwrap();
    assert!(inv.credential(&vault, "local").await.is_err());
}

#[tokio::test]
async fn sqlite() {
    exercise("sqlite::memory:").await;
}

#[tokio::test]
async fn sqlite_file_and_key_from_file() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("pongate.db");
    let key_path = dir.path().join("master.key");
    MasterKey::generate().write_new(&key_path).unwrap();
    {
        let inv = Inventory::connect(db.to_str().unwrap()).await.unwrap();
        let vault = Vault::new(&MasterKey::load(&key_path).unwrap());
        inv.add_credential(&vault, &password("noc", "admin", "s3cr3t"))
            .await
            .unwrap();
    }
    // O segredo não fica em texto claro no arquivo do banco.
    let raw = std::fs::read(&db).unwrap();
    let wal = std::fs::read(dir.path().join("pongate.db-wal")).unwrap_or_default();
    for bytes in [&raw, &wal] {
        assert!(!bytes.windows(6).any(|w| w == b"s3cr3t"));
        assert!(!bytes.windows(6).any(|w| w == b"en4ble"));
    }
    let inv = Inventory::connect(db.to_str().unwrap()).await.unwrap();
    let vault = Vault::new(&MasterKey::load(&key_path).unwrap());
    assert_eq!(
        inv.credential(&vault, "noc").await.unwrap(),
        password("noc", "admin", "s3cr3t")
    );
}

#[tokio::test]
async fn external_backends() {
    for var in [
        "PONGATE_TEST_POSTGRES",
        "PONGATE_TEST_MYSQL",
        "PONGATE_TEST_MONGODB",
    ] {
        if let Some(url) = std::env::var(var).ok().filter(|u| !u.is_empty()) {
            exercise(&url).await;
        }
    }
}

/// Remover a credencial e cadastrar um equipamento que usa ela, ao mesmo
/// tempo, nunca deixa o equipamento apontando para credencial apagada.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_remove_and_add_keep_references() {
    let inv = std::sync::Arc::new(open("sqlite::memory:").await);
    let vault = std::sync::Arc::new(Vault::new(&MasterKey::generate()));
    for i in 0..30 {
        inv.add_credential(&vault, &password("c", "u", "p"))
            .await
            .unwrap();
        let mut entry = device(&format!("r{i}"), &[]);
        entry.credential = Some("c".to_owned());
        let (a, b) = (inv.clone(), inv.clone());
        let add = tokio::spawn(async move { a.add_device(&entry).await });
        let remove = tokio::spawn(async move { b.remove_credential("c").await });
        let (added, removed) = (add.await.unwrap(), remove.await.unwrap());
        // Um dos dois tem que perder.
        assert!(added.is_ok() != removed.is_ok(), "{added:?} {removed:?}");
        if added.is_ok() {
            inv.remove_device(&format!("r{i}")).await.unwrap();
            inv.remove_credential("c").await.unwrap();
        }
    }
}

/// Dois "cria ou substitui" do mesmo nome ao mesmo tempo não dão conflito.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_saves_do_not_conflict() {
    let inv = std::sync::Arc::new(open("sqlite::memory:").await);
    for i in 0..30 {
        let name = format!("g{i}");
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let inv = inv.clone();
                let group = Group::new(&name);
                tokio::spawn(async move { inv.save_group(&group).await })
            })
            .collect();
        let mut created = 0;
        for task in tasks {
            if task.await.unwrap().unwrap() {
                created += 1;
            }
        }
        assert_eq!(created, 1);
    }
}
