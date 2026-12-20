//! Tipos de dispositivo: embutidos, de adapters e personalizados, herança
//! pelo grupo, uso, import/export.

#![allow(clippy::unwrap_used)]

use pongate_core::Device;
use pongate_inventory::{
    DeviceEntry, DeviceKind, Group, Inventory, InventoryError, InventoryFile, KindSource,
};

async fn open() -> Inventory {
    let store = pongate_store::connect("sqlite::memory:").await.unwrap();
    Inventory::from_store(store)
}

fn device(name: &str, kind: Option<&str>, groups: &[&str]) -> DeviceEntry {
    let mut device = Device::new(name, format!("{name}.lab"), "generic");
    device.kind = kind.map(str::to_owned);
    device.groups = groups.iter().map(|g| (*g).to_owned()).collect();
    DeviceEntry::new(device)
}

#[tokio::test]
async fn builtins_are_listed_and_read_only() {
    let inv = open().await;
    let kinds = inv.kinds().await.unwrap();
    for name in ["router", "switch", "firewall", "olt", "onu", "other"] {
        let kind = kinds.iter().find(|k| k.name == name).unwrap();
        assert_eq!(kind.source, KindSource::Builtin);
    }
    assert_eq!(inv.kind("olt").await.unwrap().label, "OLT");
    assert!(matches!(
        inv.remove_kind("olt").await,
        Err(InventoryError::ReadOnlyKind { .. })
    ));
    assert!(matches!(
        inv.save_kind(&DeviceKind::custom("olt", "Outra")).await,
        Err(InventoryError::ReadOnlyKind { .. })
    ));
    assert!(matches!(
        inv.add_kind(&DeviceKind::custom("switch", "x")).await,
        Err(InventoryError::ReadOnlyKind { .. }) | Err(InventoryError::AlreadyExists { .. })
    ));
}

#[tokio::test]
async fn custom_kind_lifecycle() {
    let inv = open().await;
    let mut kind = DeviceKind::custom("olt_xgs", "OLT XGS-PON");
    kind.description = Some("10G".to_owned());
    inv.add_kind(&kind).await.unwrap();
    assert!(matches!(
        inv.add_kind(&kind).await,
        Err(InventoryError::AlreadyExists { .. })
    ));
    let read = inv.kind("olt_xgs").await.unwrap();
    assert_eq!(read, kind);
    assert_eq!(read.source, KindSource::Custom);

    kind.label = "OLT 10G".to_owned();
    // Alterou, não criou.
    assert!(!inv.save_kind(&kind).await.unwrap());
    assert_eq!(inv.kind("olt_xgs").await.unwrap().label, "OLT 10G");

    for bad in ["OLT", "1olt", "olt x", "", &"a".repeat(65)] {
        assert!(matches!(
            inv.add_kind(&DeviceKind::custom(bad, "x")).await,
            Err(InventoryError::InvalidKindName(_))
        ));
    }

    // Em uso não sai.
    inv.add_device(&device("olt1", Some("olt_xgs"), &[]))
        .await
        .unwrap();
    assert_eq!(
        inv.kind_users("olt_xgs").await.unwrap(),
        vec!["equipamento olt1"]
    );
    assert!(matches!(
        inv.remove_kind("olt_xgs").await,
        Err(InventoryError::InUse { .. })
    ));
    inv.remove_device("olt1").await.unwrap();
    inv.remove_kind("olt_xgs").await.unwrap();
    assert!(matches!(
        inv.kind("olt_xgs").await,
        Err(InventoryError::NotFound { .. })
    ));
}

#[tokio::test]
async fn unknown_kind_is_refused_on_devices_and_groups() {
    let inv = open().await;
    assert!(matches!(
        inv.add_device(&device("x", Some("nope"), &[])).await,
        Err(InventoryError::NotFound { .. })
    ));
    let mut group = Group::new("g");
    group.kind = Some("nope".to_owned());
    assert!(matches!(
        inv.add_group(&group).await,
        Err(InventoryError::NotFound { .. })
    ));
}

#[tokio::test]
async fn kind_is_inherited_from_group() {
    let inv = open().await;
    let mut olts = Group::new("olts");
    olts.kind = Some("olt".to_owned());
    inv.add_group(&olts).await.unwrap();
    inv.add_group(&Group::new("sp")).await.unwrap();
    inv.add_device(&device("olt1", None, &["sp", "olts"]))
        .await
        .unwrap();
    inv.add_device(&device("sw1", Some("switch"), &["olts"]))
        .await
        .unwrap();
    inv.add_device(&device("solto", None, &[])).await.unwrap();

    let (olt1, _) = inv.effective("olt1").await.unwrap();
    assert_eq!(olt1.kind.as_deref(), Some("olt"));
    // O próprio vence o do grupo.
    let (sw1, _) = inv.effective("sw1").await.unwrap();
    assert_eq!(sw1.kind.as_deref(), Some("switch"));
    let (solto, _) = inv.effective("solto").await.unwrap();
    assert_eq!(solto.kind, None);

    // Quem referencia direto: o grupo (olt1 herda por ele).
    assert_eq!(inv.kind_users("olt").await.unwrap(), vec!["grupo olts"]);
    assert_eq!(
        inv.kind_users("switch").await.unwrap(),
        vec!["equipamento sw1"]
    );

    // `{{ device.kind }}` existe mesmo sem tipo.
    let value = serde_json::to_value(&solto).unwrap();
    assert!(value.get("kind").unwrap().is_null());
}

#[tokio::test]
async fn adapters_register_kinds() {
    let mut inv = open().await;
    let mut kind = DeviceKind::custom("dwdm", "DWDM");
    kind.description = Some("transporte óptico".to_owned());
    inv.register_kind("optical", kind.clone()).unwrap();
    // Nome de embutido e repetido são recusados.
    assert!(
        inv.register_kind("optical", DeviceKind::custom("olt", "x"))
            .is_err()
    );
    assert!(inv.register_kind("other", kind.clone()).is_err());
    assert!(
        inv.register_kind("x", DeviceKind::custom("Bad", "x"))
            .is_err()
    );

    let read = inv.kind("dwdm").await.unwrap();
    assert_eq!(read.source, KindSource::Adapter("optical".to_owned()));
    assert_eq!(read.source.to_string(), "adapter optical");
    // Personalizado não pode tomar o nome.
    assert!(
        inv.add_kind(&DeviceKind::custom("dwdm", "x"))
            .await
            .is_err()
    );
    assert!(matches!(
        inv.remove_kind("dwdm").await,
        Err(InventoryError::ReadOnlyKind { .. })
    ));
    inv.add_device(&device("mux1", Some("dwdm"), &[]))
        .await
        .unwrap();
}

#[tokio::test]
async fn import_export_roundtrip_keeps_custom_kinds() {
    let yaml = r#"
kinds:
  - name: olt_gpon
    label: OLT GPON
    description: Huawei MA5800
groups:
  - name: olts
    kind: olt_gpon
devices:
  - name: olt1
    host: 10.0.0.1
    platform: huawei
    groups: [olts]
  - name: r1
    host: 10.0.0.2
    platform: cisco_ios
    kind: router
"#;
    let file = InventoryFile::from_yaml(yaml).unwrap();
    let inv = open().await;
    let summary = inv.import(&file).await.unwrap();
    assert_eq!(summary.kinds_created, 1);
    assert_eq!(
        inv.effective("olt1").await.unwrap().0.kind.as_deref(),
        Some("olt_gpon")
    );

    let exported = inv.export().await.unwrap();
    // Só os personalizados vão para o arquivo.
    assert_eq!(exported.kinds.len(), 1);
    assert_eq!(exported.kinds[0].name, "olt_gpon");
    let again = open().await;
    let text = exported.to_yaml().unwrap();
    again
        .import(&InventoryFile::from_yaml(&text).unwrap())
        .await
        .unwrap();
    assert_eq!(again.export().await.unwrap(), exported);

    // Importar de novo atualiza em vez de duplicar.
    let summary = inv.import(&file).await.unwrap();
    assert_eq!(summary.kinds_created, 0);
    assert_eq!(summary.kinds_updated, 1);

    // Tipo desconhecido no arquivo é recusado antes de gravar qualquer coisa.
    let bad = InventoryFile::from_yaml(
        "devices:\n  - name: z\n    host: z\n    platform: generic\n    kind: nope\n",
    )
    .unwrap();
    let empty = open().await;
    assert!(empty.import(&bad).await.is_err());
    assert!(empty.devices().await.unwrap().is_empty());
}

#[tokio::test]
async fn selector_uses_effective_kind() {
    use pongate_inventory::Selector;
    let inv = open().await;
    let mut olts = Group::new("olts");
    olts.kind = Some("olt".to_owned());
    inv.add_group(&olts).await.unwrap();
    let mut a = device("olt-a", None, &["olts"]);
    a.device.platform = "huawei_smartax".to_owned();
    inv.add_device(&a).await.unwrap();
    let mut b = device("olt-b", None, &["olts"]);
    b.device.platform = "zte".to_owned();
    b.device.tags = vec!["prod".to_owned()];
    inv.add_device(&b).await.unwrap();
    inv.add_device(&device("sw1", Some("switch"), &["olts"]))
        .await
        .unwrap();
    inv.add_device(&device("solto", None, &[])).await.unwrap();

    let sel = |kinds: &[&str], platforms: &[&str]| Selector {
        kinds: kinds.iter().map(|s| (*s).to_owned()).collect(),
        platforms: platforms.iter().map(|s| (*s).to_owned()).collect(),
        ..Selector::default()
    };
    assert_eq!(
        inv.select(&sel(&["olt"], &[])).await.unwrap(),
        ["olt-a", "olt-b"]
    );
    assert_eq!(
        inv.select(&sel(&["olt"], &["huawei*"])).await.unwrap(),
        ["olt-a"]
    );
    assert_eq!(inv.select(&sel(&["switch"], &[])).await.unwrap(), ["sw1"]);
    assert_eq!(inv.select(&sel(&[], &[])).await.unwrap().len(), 4);
    let mut by_tag = sel(&["olt"], &[]);
    by_tag.tags = vec!["prod".to_owned()];
    assert_eq!(inv.select(&by_tag).await.unwrap(), ["olt-b"]);
    assert_eq!(inv.effective_devices().await.unwrap().len(), 4);
}
