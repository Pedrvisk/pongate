//! Installation, discovery, configuration, and removal of adapters.
//!
//! Each adapter lives in `<root>/<name>/` with its manifest, entry point,
//! drivers, and a pongate-owned `state.toml` for status, permissions, and settings.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::AdapterError;
use crate::manifest::{MANIFEST_FILE, Manifest, Permissions, validate_native_filename};

const STATE_FILE: &str = "state.toml";

/// Installed adapter state, separate from the author's manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub enabled: bool,
    /// The operator explicitly trusted this installation to run without a sandbox.
    #[serde(default)]
    pub trusted_native: bool,
    /// Manifest permissions granted at installation.
    #[serde(default)]
    pub granted: Permissions,
    /// Extra permissions granted with `pongate adapter allow`, kept on upgrade.
    #[serde(default)]
    pub allowed: Permissions,
    #[serde(default)]
    pub config: BTreeMap<String, String>,
}

/// An installed adapter.
#[derive(Debug, Clone)]
pub struct Installed {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub state: State,
}

impl Installed {
    pub fn name(&self) -> &str {
        &self.manifest.adapter.name
    }

    /// The declared executable path, without checking its trust or metadata.
    pub fn native_path(&self) -> PathBuf {
        self.dir.join(&self.manifest.adapter.native)
    }

    pub(crate) fn validate_native(&self) -> Result<PathBuf, AdapterError> {
        require_native_trust(self.name(), self.state.trusted_native)?;
        checked_executable(&self.dir, &self.manifest.adapter.native)
    }

    /// TOML files for the adapter's vendor drivers.
    pub fn driver_files(&self) -> Vec<PathBuf> {
        self.manifest
            .provides
            .drivers
            .iter()
            .map(|d| self.dir.join("drivers").join(format!("{d}.toml")))
            .collect()
    }

    /// Manifest permissions combined with permissions granted later.
    pub fn permissions(&self) -> Permissions {
        self.state.granted.union(&self.state.allowed)
    }

    /// Settings merged with manifest defaults.
    pub fn effective_config(&self) -> BTreeMap<String, String> {
        let mut out: BTreeMap<String, String> = self
            .manifest
            .config
            .iter()
            .filter_map(|(k, f)| f.default.clone().map(|d| (k.clone(), d)))
            .collect();
        out.extend(self.state.config.clone());
        out
    }

    /// Required settings without a value.
    pub fn missing_config(&self) -> Vec<String> {
        let config = self.effective_config();
        self.manifest
            .config
            .iter()
            .filter(|(k, f)| f.required && !config.contains_key(*k))
            .map(|(k, _)| k.clone())
            .collect()
    }
}

/// Directory of installed adapters.
#[derive(Debug, Clone)]
pub struct Registry {
    dir: PathBuf,
}

impl Registry {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Inspects a package directory or manifest file without installing it.
    pub fn inspect(source: &Path) -> Result<(PathBuf, Manifest), AdapterError> {
        let (source_dir, manifest, _, _) = Self::inspect_source(source)?;
        Ok((source_dir, manifest))
    }

    fn inspect_source(source: &Path) -> Result<(PathBuf, Manifest, String, PathBuf), AdapterError> {
        let source_dir = if source.is_dir() {
            source.to_path_buf()
        } else {
            source.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        let manifest_path = if source.is_dir() {
            source.join(MANIFEST_FILE)
        } else {
            source.to_path_buf()
        };
        let text = fs::read_to_string(&manifest_path).map_err(|e| AdapterError::Io {
            path: manifest_path.display().to_string(),
            source: e,
        })?;
        let manifest = Manifest::parse(&text)?;
        let entry = checked_executable(&source_dir, &manifest.adapter.native)?;
        for driver in &manifest.provides.drivers {
            let file = source_dir.join("drivers").join(format!("{driver}.toml"));
            if !file.is_file() {
                return Err(AdapterError::Manifest(format!(
                    "não achei o driver {}",
                    file.display()
                )));
            }
        }
        Ok((source_dir, manifest, text, entry))
    }

    /// Installs an adapter, preserving its settings and enabled status on upgrade.
    /// Requires explicit trust on each install.
    pub fn install_with_trust(
        &self,
        source: &Path,
        pongate_version: &str,
        trust_native: bool,
    ) -> Result<Installed, AdapterError> {
        let (source_dir, manifest, text, source_entry) = Self::inspect_source(source)?;
        require_native_trust(&manifest.adapter.name, trust_native)?;
        if !manifest.supports(pongate_version) {
            return Err(AdapterError::Incompatible {
                name: manifest.adapter.name.clone(),
                wants: manifest.adapter.pongate.clone(),
                have: pongate_version.to_owned(),
            });
        }
        let name = manifest.adapter.name.clone();
        let target = self.dir.join(&name);
        let previous = read_state(&target)?;
        let io = |path: &Path, source: std::io::Error| AdapterError::Io {
            path: path.display().to_string(),
            source,
        };
        fs::create_dir_all(&self.dir).map_err(|e| io(&self.dir, e))?;
        let temporary = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(&self.dir)
            .map_err(|e| io(&self.dir, e))?;
        let staging = temporary.path().join("package");
        let drivers = staging.join("drivers");
        fs::create_dir_all(&drivers).map_err(|e| io(&drivers, e))?;
        fs::copy(&source_entry, staging.join(&manifest.adapter.native))
            .map_err(|e| io(&source_entry, e))?;
        for driver in &manifest.provides.drivers {
            let file = format!("{driver}.toml");
            let from = source_dir.join("drivers").join(&file);
            fs::copy(&from, drivers.join(&file)).map_err(|e| io(&from, e))?;
        }
        let manifest_path = staging.join(MANIFEST_FILE);
        fs::write(&manifest_path, text).map_err(|e| io(&manifest_path, e))?;
        checked_executable(&staging, &manifest.adapter.native)?;
        let mut state = previous.unwrap_or(State {
            enabled: true,
            ..State::default()
        });
        state.granted = manifest.permissions.clone();
        state.trusted_native = true;
        // Drop settings removed from the manifest.
        state.config.retain(|k, _| manifest.config.contains_key(k));
        write_state(&staging, &state)?;
        let backup = temporary.path().join("previous");
        let replacing = match fs::rename(&target, &backup) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(io(&target, e)),
        };
        if let Err(publish) = fs::rename(&staging, &target) {
            if replacing && let Err(rollback) = fs::rename(&backup, &target) {
                // Keep the previous package recoverable even if rollback fails.
                let _ = temporary.keep();
                return Err(io(&backup, rollback));
            }
            return Err(io(&target, publish));
        }
        self.get(&name)
    }

    /// Installed adapters, sorted by name.
    pub fn list(&self) -> Result<Vec<Installed>, AdapterError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(AdapterError::Io {
                    path: self.dir.display().to_string(),
                    source: e,
                });
            }
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !entry.path().join(MANIFEST_FILE).is_file() {
                continue;
            }
            match self.get(&name) {
                Ok(installed) => out.push(installed),
                Err(err) => tracing::warn!(adapter = %name, %err, "adapter ignorado"),
            }
        }
        out.sort_by(|a, b| a.name().cmp(b.name()));
        Ok(out)
    }

    pub fn get(&self, name: &str) -> Result<Installed, AdapterError> {
        let installed = self.read_installed(name)?;
        installed.validate_native()?;
        Ok(installed)
    }

    fn read_installed(&self, name: &str) -> Result<Installed, AdapterError> {
        if !crate::manifest::valid_name(name) {
            return Err(AdapterError::NotFound(name.to_owned()));
        }
        let dir = self.dir.join(name);
        let manifest_path = dir.join(MANIFEST_FILE);
        let text = match fs::read_to_string(&manifest_path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(AdapterError::NotFound(name.to_owned()));
            }
            Err(e) => {
                return Err(AdapterError::Io {
                    path: manifest_path.display().to_string(),
                    source: e,
                });
            }
        };
        let manifest = Manifest::parse(&text)?;
        let state = read_state(&dir)?.unwrap_or_default();
        Ok(Installed {
            dir,
            manifest,
            state,
        })
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<Installed, AdapterError> {
        let mut installed = self.get(name)?;
        installed.state.enabled = enabled;
        write_state(&installed.dir, &installed.state)?;
        Ok(installed)
    }

    /// Grants extra network, database, or secret permissions.
    pub fn allow(&self, name: &str, extra: &Permissions) -> Result<Installed, AdapterError> {
        extra.validate()?;
        let mut installed = self.get(name)?;
        installed.state.allowed = installed.state.allowed.union(extra);
        write_state(&installed.dir, &installed.state)?;
        Ok(installed)
    }

    /// Revokes permissions added by [`Registry::allow`], not manifest grants.
    pub fn deny(&self, name: &str, remove: &Permissions) -> Result<Installed, AdapterError> {
        let mut installed = self.get(name)?;
        let allowed = &mut installed.state.allowed;
        allowed.net.retain(|r| !remove.net.contains(r));
        allowed.db.retain(|r| !remove.db.contains(r));
        allowed.secrets.retain(|r| !remove.secrets.contains(r));
        write_state(&installed.dir, &installed.state)?;
        Ok(installed)
    }

    /// Sets (`Some`) or removes (`None`) a setting.
    pub fn set_config(
        &self,
        name: &str,
        key: &str,
        value: Option<&str>,
    ) -> Result<Installed, AdapterError> {
        let mut installed = self.get(name)?;
        let Some(field) = installed.manifest.config.get(key) else {
            let known: Vec<&str> = installed
                .manifest
                .config
                .keys()
                .map(String::as_str)
                .collect();
            return Err(AdapterError::Config(format!(
                "o adapter {name} não tem a configuração `{key}` (tem: {})",
                if known.is_empty() {
                    "nenhuma".to_owned()
                } else {
                    known.join(", ")
                }
            )));
        };
        match value {
            Some(value) => {
                if !field.kind.check(value) {
                    return Err(AdapterError::Config(format!(
                        "`{key}` precisa ser {}",
                        field.kind.as_str()
                    )));
                }
                installed
                    .state
                    .config
                    .insert(key.to_owned(), value.to_owned());
            }
            None => {
                installed.state.config.remove(key);
            }
        }
        write_state(&installed.dir, &installed.state)?;
        Ok(installed)
    }

    pub fn remove(&self, name: &str) -> Result<(), AdapterError> {
        let dir = self.dir.join(name);
        if !crate::manifest::valid_name(name) || !dir.join(MANIFEST_FILE).is_file() {
            return Err(AdapterError::NotFound(name.to_owned()));
        }
        fs::remove_dir_all(&dir).map_err(|e| AdapterError::Io {
            path: dir.display().to_string(),
            source: e,
        })
    }
}

fn read_state(dir: &Path) -> Result<Option<State>, AdapterError> {
    let path = dir.join(STATE_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text)
            .map(Some)
            .map_err(|err| AdapterError::Manifest(format!("{}: {err}", path.display()))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(AdapterError::Io {
            path: path.display().to_string(),
            source,
        }),
    }
}

fn require_native_trust(name: &str, trusted: bool) -> Result<(), AdapterError> {
    if !trusted {
        return Err(AdapterError::Manifest(format!(
            "Native adapter {name} requires explicit consent"
        )));
    }
    Ok(())
}

fn checked_executable(dir: &Path, name: &str) -> Result<PathBuf, AdapterError> {
    validate_native_filename(name)?;
    if cfg!(windows)
        && !name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(AdapterError::Manifest(
            "Native adapters require an .exe filename on Windows".into(),
        ));
    }
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let dir = dir.canonicalize().map_err(|source| AdapterError::Io {
        path: dir.display().to_string(),
        source,
    })?;
    let path = dir.join(name);
    let io = |source| AdapterError::Io {
        path: path.display().to_string(),
        source,
    };
    let metadata = fs::symlink_metadata(&path).map_err(io)?;
    #[cfg(windows)]
    let reparse_point = {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also covers links other than symbolic links.
        metadata.file_attributes() & 0x0400 != 0
    };
    #[cfg(not(windows))]
    let reparse_point = false;
    if !metadata.is_file() || reparse_point {
        return Err(AdapterError::Manifest(format!(
            "Native adapter executable must be a regular file, not a link: {}",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(AdapterError::Manifest(format!(
                "Native adapter must have executable permissions: {}",
                path.display()
            )));
        }
    }
    let canonical = path.canonicalize().map_err(io)?;
    let same_name = canonical
        .file_name()
        .and_then(|file| file.to_str())
        .is_some_and(|file| {
            if cfg!(windows) {
                file.eq_ignore_ascii_case(name)
            } else {
                file == name
            }
        });
    if canonical.parent() != Some(dir.as_path()) || !same_name {
        return Err(AdapterError::Manifest(format!(
            "Native adapter executable must resolve to its declared package filename: {}",
            path.display()
        )));
    }
    Ok(canonical)
}

fn write_state(dir: &Path, state: &State) -> Result<(), AdapterError> {
    let text = toml::to_string(state).map_err(|e| AdapterError::Manifest(e.to_string()))?;
    let path = dir.join(STATE_FILE);
    let tmp = dir.join(".state.toml.tmp");
    fs::write(&tmp, text)
        .and_then(|()| fs::rename(&tmp, &path))
        .map_err(|e| AdapterError::Io {
            path: path.display().to_string(),
            source: e,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "sample";
    const EXECUTABLE: &str = "sample.exe";
    const VERSION: &str = "1.0.0";

    fn package(dir: &Path, version: &str, entry: &str) -> PathBuf {
        let source = dir.join("package.toml");
        fs::write(&source, format!(
            "[adapter]\nname = '{NAME}'\nversion = '{version}'\nnative = '{entry}'\n[provides]\ntags = ['sample']"
        )).unwrap();
        let executable = dir.join(entry);
        fs::write(&executable, b"executable fixture").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        }
        source
    }

    #[test]
    fn native_trust_is_required_per_install_and_on_load() {
        let source = tempfile::tempdir().unwrap();
        let storage = tempfile::tempdir().unwrap();
        let registry = Registry::new(storage.path());
        let manifest = package(source.path(), VERSION, EXECUTABLE);
        fs::write(
            source.path().join(STATE_FILE),
            "enabled = true\ntrusted_native = true",
        )
        .unwrap();

        assert!(
            registry
                .install_with_trust(&manifest, VERSION, false)
                .unwrap_err()
                .to_string()
                .contains("explicit consent")
        );
        assert!(!storage.path().join(NAME).exists());
        let installed = registry
            .install_with_trust(&manifest, VERSION, true)
            .unwrap();
        assert_eq!(installed.native_path(), installed.dir.join(EXECUTABLE));
        assert!(registry.get(NAME).unwrap().state.trusted_native);
        registry.set_enabled(NAME, false).unwrap();

        package(source.path(), "2.0.0", EXECUTABLE);
        assert!(
            registry
                .install_with_trust(&manifest, VERSION, false)
                .is_err()
        );
        assert_eq!(
            registry.get(NAME).unwrap().manifest.adapter.version,
            VERSION
        );
        let installed = registry
            .install_with_trust(&manifest, VERSION, true)
            .unwrap();
        assert!(!installed.state.enabled);
        assert_eq!(installed.manifest.adapter.version, "2.0.0");

        fs::write(installed.dir.join(STATE_FILE), "enabled = false").unwrap();
        assert!(
            registry
                .get(NAME)
                .unwrap_err()
                .to_string()
                .contains("explicit consent")
        );
        assert!(registry.list().unwrap().is_empty());
        let mut untrusted = installed;
        untrusted.state.trusted_native = false;
        assert!(crate::verify(&untrusted).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn native_entry_requires_executable_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let manifest = package(dir.path(), VERSION, EXECUTABLE);
        fs::set_permissions(
            dir.path().join(EXECUTABLE),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert!(
            Registry::inspect(&manifest)
                .unwrap_err()
                .to_string()
                .contains("executable permissions")
        );
    }

    #[cfg(unix)]
    #[test]
    fn native_entry_cannot_be_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = package(dir.path(), VERSION, EXECUTABLE);
        let executable = dir.path().join(EXECUTABLE);
        fs::remove_file(&executable).unwrap();
        std::os::unix::fs::symlink(&manifest, &executable).unwrap();
        assert!(Registry::inspect(&manifest).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn native_entry_requires_exe_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = package(dir.path(), VERSION, "sample.cmd");
        assert!(
            Registry::inspect(&manifest)
                .unwrap_err()
                .to_string()
                .contains(".exe")
        );
    }
}
