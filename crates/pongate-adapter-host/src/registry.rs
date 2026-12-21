//! Pasta de adapters instalados: instalar, listar, ligar/desligar,
//! configurar e remover.
//!
//! Cada adapter fica em `<pasta>/<nome>/`, com o manifesto, o `.wasm`, os
//! drivers e um `state.toml` do pongate (ligado ou não, permissões
//! liberadas e configuração).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::AdapterError;
use crate::manifest::{MANIFEST_FILE, Manifest, Permissions};

const STATE_FILE: &str = "state.toml";

/// Estado de um adapter instalado (fora do manifesto, que vem do autor).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub enabled: bool,
    /// Permissões que o admin liberou na instalação (as do manifesto).
    #[serde(default)]
    pub granted: Permissions,
    /// Permissões a mais liberadas depois (`pongate adapter allow`), como
    /// o banco que um adapter de SQL pode acessar. Ficam numa atualização.
    #[serde(default)]
    pub allowed: Permissions,
    #[serde(default)]
    pub config: BTreeMap<String, String>,
}

/// Um adapter instalado.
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

    pub fn wasm_path(&self) -> PathBuf {
        self.dir.join(&self.manifest.adapter.wasm)
    }

    /// Arquivos TOML dos drivers que o adapter traz.
    pub fn driver_files(&self) -> Vec<PathBuf> {
        self.manifest
            .provides
            .drivers
            .iter()
            .map(|d| self.dir.join("drivers").join(format!("{d}.toml")))
            .collect()
    }

    /// O que o adapter pode usar: o do manifesto mais o liberado depois.
    pub fn permissions(&self) -> Permissions {
        self.state.granted.union(&self.state.allowed)
    }

    /// Configuração com os padrões do manifesto.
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

    /// Campos obrigatórios sem valor.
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

/// Pasta com os adapters instalados.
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

    /// Lê o manifesto de uma pasta (ou do próprio arquivo) sem instalar.
    pub fn inspect(source: &Path) -> Result<(PathBuf, Manifest), AdapterError> {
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
        let wasm = source_dir.join(&manifest.adapter.wasm);
        if !wasm.is_file() {
            return Err(AdapterError::Manifest(format!(
                "não achei o componente {}",
                wasm.display()
            )));
        }
        for driver in &manifest.provides.drivers {
            let file = source_dir.join("drivers").join(format!("{driver}.toml"));
            if !file.is_file() {
                return Err(AdapterError::Manifest(format!(
                    "não achei o driver {}",
                    file.display()
                )));
            }
        }
        Ok((source_dir, manifest))
    }

    /// Copia o adapter para a pasta, liberando as permissões que o
    /// manifesto pede. Por cima de um instalado (atualização), mantém a
    /// configuração e o ligado/desligado.
    pub fn install(&self, source: &Path, pongate_version: &str) -> Result<Installed, AdapterError> {
        let (source_dir, manifest) = Self::inspect(source)?;
        if !manifest.supports(pongate_version) {
            return Err(AdapterError::Incompatible {
                name: manifest.adapter.name.clone(),
                wants: manifest.adapter.pongate.clone(),
                have: pongate_version.to_owned(),
            });
        }
        let name = manifest.adapter.name.clone();
        let target = self.dir.join(&name);
        let previous = self.get(&name).ok();
        let staging = self.dir.join(format!(".{name}.novo"));
        let _ = fs::remove_dir_all(&staging);
        let io = |path: &Path, source: std::io::Error| AdapterError::Io {
            path: path.display().to_string(),
            source,
        };
        fs::create_dir_all(staging.join("drivers")).map_err(|e| io(&staging, e))?;
        let mut files = vec![
            (source_dir.join(MANIFEST_FILE), staging.join(MANIFEST_FILE)),
            (
                source_dir.join(&manifest.adapter.wasm),
                staging.join(&manifest.adapter.wasm),
            ),
        ];
        for driver in &manifest.provides.drivers {
            let file = format!("{driver}.toml");
            files.push((
                source_dir.join("drivers").join(&file),
                staging.join("drivers").join(&file),
            ));
        }
        for (from, to) in files {
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
            }
            fs::copy(&from, &to).map_err(|e| io(&from, e))?;
        }
        let mut state = previous.map(|p| p.state).unwrap_or(State {
            enabled: true,
            ..State::default()
        });
        state.granted = manifest.permissions.clone();
        // Configuração de campos que sumiram do manifesto sai.
        state.config.retain(|k, _| manifest.config.contains_key(k));
        write_state(&staging, &state)?;
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| io(&target, e))?;
        }
        fs::rename(&staging, &target).map_err(|e| io(&target, e))?;
        self.get(&name)
    }

    /// Adapters instalados, por nome.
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
        let state_path = dir.join(STATE_FILE);
        let state = match fs::read_to_string(&state_path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|e| AdapterError::Manifest(format!("{}: {e}", state_path.display())))?,
            Err(_) => State::default(),
        };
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

    /// Libera permissões a mais (rede, banco, segredos) para um adapter.
    pub fn allow(&self, name: &str, extra: &Permissions) -> Result<Installed, AdapterError> {
        extra.validate()?;
        let mut installed = self.get(name)?;
        installed.state.allowed = installed.state.allowed.union(extra);
        write_state(&installed.dir, &installed.state)?;
        Ok(installed)
    }

    /// Tira permissões liberadas com [`Registry::allow`] (as do manifesto
    /// só saem desligando ou removendo o adapter).
    pub fn deny(&self, name: &str, remove: &Permissions) -> Result<Installed, AdapterError> {
        let mut installed = self.get(name)?;
        let allowed = &mut installed.state.allowed;
        allowed.net.retain(|r| !remove.net.contains(r));
        allowed.db.retain(|r| !remove.db.contains(r));
        allowed.secrets.retain(|r| !remove.secrets.contains(r));
        write_state(&installed.dir, &installed.state)?;
        Ok(installed)
    }

    /// Define (`Some`) ou tira (`None`) um valor de configuração.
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
        let installed = self.get(name)?;
        fs::remove_dir_all(&installed.dir).map_err(|e| AdapterError::Io {
            path: installed.dir.display().to_string(),
            source: e,
        })
    }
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
