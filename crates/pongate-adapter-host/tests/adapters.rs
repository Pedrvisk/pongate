#![allow(clippy::unwrap_used)]

use std::{fs, path::Path};

use pongate_adapter_host::{AdapterError, Adapters, Limits, Permissions, Registry};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn package(dir: &Path, name: &str, options: &str) {
    fs::write(
        dir.join("pongate-adapter.toml"),
        format!("[adapter]\nname = '{name}'\nversion = '1.0.0'\nnative = 'sample.exe'\n{options}"),
    )
    .unwrap();
    let executable = dir.join("sample.exe");
    fs::write(&executable, b"executable fixture").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[test]
fn native_package_loads_tags_after_required_config_is_set() {
    let source = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let registry = Registry::new(storage.path());
    package(
        source.path(),
        "sample",
        "pongate = '>=1.0'\n[provides]\ntags = ['demo']\n[permissions]\nsecrets = ['allowed']\n[config]\nprefix = { required = true }",
    );
    assert!(matches!(
        registry.install_with_trust(source.path(), "0.1.0", true),
        Err(AdapterError::Incompatible { .. })
    ));
    let installed = registry
        .install_with_trust(source.path(), "1.0.0", true)
        .unwrap();
    pongate_adapter_host::verify(&installed).unwrap();
    let load = || Adapters::load(&registry, "1.0.0", Limits::default());
    assert!(matches!(load(), Err(AdapterError::Config(_))));
    registry.set_config("sample", "prefix", Some("> ")).unwrap();
    let adapters = load().unwrap();
    let tags: Vec<_> = adapters.transports().into_iter().map(|t| t.tag).collect();
    assert_eq!(tags, ["demo", "sample:demo"]);
    adapters.set_secret("sample", "allowed", "granted-credential".into());
    adapters.set_secret("sample", "other", "blocked-credential".into());
    assert_eq!(adapters.secret_values(), ["granted-credential"]);

    package(source.path(), "other", "[provides]\ntags = ['demo']");
    registry
        .install_with_trust(source.path(), "1.0.0", true)
        .unwrap();
    assert!(matches!(load(), Err(AdapterError::TagConflict { .. })));
    registry.set_enabled("other", false).unwrap();
    assert_eq!(load().unwrap().names().len(), 1);
}

#[test]
fn native_worker_count_is_configurable_and_bounded() {
    let storage = tempfile::tempdir().unwrap();
    let registry = Registry::new(storage.path());
    for workers in [0, 65] {
        let limits = Limits {
            native_workers: workers,
            ..Limits::default()
        };
        assert!(matches!(
            Adapters::load(&registry, VERSION, limits),
            Err(AdapterError::Config(_))
        ));
    }
    let limits = Limits {
        native_workers: 1,
        ..Limits::default()
    };
    assert!(
        Adapters::load(&registry, VERSION, limits)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn driver_package_upgrade_preserves_state_and_rejects_missing_files() {
    let source = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let registry = Registry::new(storage.path());
    package(
        source.path(),
        "sample",
        "[provides]\ndrivers = ['sample']\n[permissions]\nsecrets = ['declared']\n[config]\nprefix = {}",
    );
    let install = || registry.install_with_trust(source.path(), VERSION, true);
    assert!(install().is_err());
    fs::create_dir(source.path().join("drivers")).unwrap();
    let driver = source.path().join("drivers/sample.toml");
    fs::write(&driver, "# sample").unwrap();
    let installed = install().unwrap();
    let load = || Adapters::load(&registry, VERSION, Limits::default()).unwrap();
    assert_eq!(load().driver_files(), installed.driver_files());
    assert!(load().transports().is_empty());

    let extra = Permissions {
        db: vec!["db.local:3306".into()],
        ..Permissions::default()
    };
    registry.allow("sample", &extra).unwrap();
    registry.set_config("sample", "prefix", Some("$ ")).unwrap();
    registry.set_enabled("sample", false).unwrap();
    fs::remove_file(&driver).unwrap();
    assert!(install().is_err());
    assert_eq!(
        fs::read_to_string(&installed.driver_files()[0]).unwrap(),
        "# sample"
    );
    fs::write(&driver, "# updated").unwrap();
    fs::write(
        installed.dir.join("pongate-adapter.toml"),
        "[adapter]\nname = 'sample'\nversion = '0.1.0'\nwasm = 'adapter.wasm'",
    )
    .unwrap();
    assert!(registry.get("sample").is_err());
    assert!(registry.list().unwrap().is_empty());
    let updated = install().unwrap();
    assert!(!updated.state.enabled);
    assert_eq!(updated.state.config["prefix"], "$ ");
    assert_eq!(updated.state.allowed, extra);
    assert_eq!(
        fs::read_to_string(&updated.driver_files()[0]).unwrap(),
        "# updated"
    );
    let denied = registry.deny("sample", &extra).unwrap();
    assert_eq!(denied.permissions().secrets, ["declared"]);
    assert!(denied.permissions().db.is_empty());
    assert!(load().is_empty());
    fs::write(updated.dir.join("pongate-adapter.toml"), "[legacy]").unwrap();
    registry.remove("sample").unwrap();
    assert!(!updated.dir.exists());
}
