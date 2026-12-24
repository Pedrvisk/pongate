//! Trusted native adapters for Pongate.

mod manifest;
mod native;
mod registry;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub use manifest::{
    AdapterInfo, ConfigField, ConfigType, MANIFEST_FILE, Manifest, Permissions, Provides,
    RESERVED_TAGS, net_allows,
};
use native::{Loaded, NativeTransport};
pub use registry::{Installed, Registry, State};

#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("adapter manifest: {0}")]
    Manifest(String),

    #[error("adapter {0} is not installed")]
    NotFound(String),

    #[error("adapter {name} requires Pongate {wants}, found {have}")]
    Incompatible {
        name: String,
        wants: String,
        have: String,
    },

    #[error("configuration: {0}")]
    Config(String),

    #[error(
        "tag <{tag}> is provided by two adapters: {first} and {second} (use <{first}:{tag}> or disable one)"
    )]
    TagConflict {
        tag: String,
        first: String,
        second: String,
    },

    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

pub const MAX_NATIVE_WORKERS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub call_timeout: Duration,
    /// Maximum concurrent native adapter worker processes per adapter.
    pub native_workers: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            call_timeout: Duration::from_secs(30),
            native_workers: 4,
        }
    }
}

pub struct TagTransport {
    pub tag: String,
    pub adapter: String,
    factory: Arc<dyn Fn() -> Box<dyn pongate_core::Transport> + Send + Sync>,
}

impl TagTransport {
    pub fn factory(&self) -> Arc<dyn Fn() -> Box<dyn pongate_core::Transport> + Send + Sync> {
        Arc::clone(&self.factory)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LoadedSummary {
    pub name: String,
    pub version: String,
    pub tags: Vec<String>,
    pub net: Vec<String>,
    pub secrets: Vec<String>,
    pub db: Vec<String>,
}

#[derive(Clone)]
pub struct Adapters {
    limits: Limits,
    loaded: Vec<Arc<Loaded>>,
    drivers: Vec<PathBuf>,
}

impl std::fmt::Debug for Adapters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Adapters")
            .field(
                "loaded",
                &self
                    .loaded
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Default for Adapters {
    fn default() -> Self {
        Self::none()
    }
}

/// Checks trust and executable metadata without starting the adapter.
pub fn verify(installed: &Installed) -> Result<(), AdapterError> {
    installed.validate_native().map(|_| ())
}

impl Adapters {
    pub fn none() -> Self {
        Self {
            limits: Limits::default(),
            loaded: Vec::new(),
            drivers: Vec::new(),
        }
    }

    pub fn load(
        registry: &Registry,
        pongate_version: &str,
        limits: Limits,
    ) -> Result<Self, AdapterError> {
        if limits.native_workers == 0 || limits.native_workers > MAX_NATIVE_WORKERS {
            return Err(AdapterError::Config(format!(
                "native worker count must be between 1 and {MAX_NATIVE_WORKERS}"
            )));
        }
        let enabled: Vec<Installed> = registry
            .list()?
            .into_iter()
            .filter(|a| a.state.enabled)
            .collect();
        if enabled.is_empty() {
            return Ok(Self::none());
        }
        let mut loaded = Vec::new();
        let mut drivers = Vec::new();
        let mut owners: Vec<(String, String)> = Vec::new();
        for installed in &enabled {
            let name = installed.name().to_owned();
            if !installed.manifest.supports(pongate_version) {
                return Err(AdapterError::Incompatible {
                    name,
                    wants: installed.manifest.adapter.pongate.clone(),
                    have: pongate_version.to_owned(),
                });
            }
            let missing = installed.missing_config();
            if !missing.is_empty() {
                return Err(AdapterError::Config(format!(
                    "adapter {name} requires {} (pongate adapter config {name} {}=...)",
                    missing.join(", "),
                    missing[0]
                )));
            }
            for tag in &installed.manifest.provides.tags {
                if let Some((_, first)) = owners.iter().find(|(t, _)| t == tag) {
                    return Err(AdapterError::TagConflict {
                        tag: tag.clone(),
                        first: first.clone(),
                        second: name.clone(),
                    });
                }
                owners.push((tag.clone(), name.clone()));
            }
            drivers.extend(installed.driver_files());
            loaded.push(Arc::new(Loaded::new(installed, limits.native_workers)?));
        }
        Ok(Self {
            limits,
            loaded,
            drivers,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.loaded.is_empty()
    }

    pub fn summary(&self) -> Vec<LoadedSummary> {
        self.loaded
            .iter()
            .map(|a| LoadedSummary {
                name: a.name.clone(),
                version: a.version.clone(),
                tags: a.tags.clone(),
                net: a.net().to_vec(),
                db: a.db.clone(),
                secrets: a.granted_secrets().to_vec(),
            })
            .collect()
    }

    pub fn names(&self) -> Vec<(String, String)> {
        self.loaded
            .iter()
            .map(|a| (a.name.clone(), a.version.clone()))
            .collect()
    }

    pub fn driver_files(&self) -> &[PathBuf] {
        &self.drivers
    }

    pub fn wanted_secrets(&self) -> Vec<(String, String)> {
        self.loaded
            .iter()
            .flat_map(|a| {
                a.granted_secrets()
                    .iter()
                    .map(|s| (a.name.clone(), s.clone()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    pub fn set_secret(&self, adapter: &str, name: &str, value: String) {
        self.set_credential(adapter, name, None, value);
    }

    pub fn set_credential(
        &self,
        adapter: &str,
        name: &str,
        username: Option<String>,
        password: String,
    ) {
        if let Some(a) = self.loaded.iter().find(|a| a.name == adapter) {
            a.set_secret(
                name,
                pongate_adapter_sdk::v1::DeviceCredential {
                    username,
                    password: Some(password),
                    ..Default::default()
                },
            );
        }
    }

    /// Register a named vault credential with the adapter that requested it.
    pub fn set_vault_credential(
        &self,
        adapter: &str,
        name: &str,
        credential: &pongate_core::Credential,
    ) -> bool {
        let value = match &credential.kind {
            pongate_core::CredentialKind::SnmpV3 { username, .. } => {
                let Some(password) = credential.kind.secret_values().first().copied() else {
                    return false;
                };
                pongate_adapter_sdk::v1::DeviceCredential {
                    username: Some(username.clone()),
                    password: Some(password.to_owned()),
                    ..Default::default()
                }
            }
            _ => {
                let Some(value) = native::wire_credential(credential) else {
                    return false;
                };
                value
            }
        };
        if let Some(a) = self.loaded.iter().find(|a| a.name == adapter) {
            a.set_secret(name, value);
            return true;
        }
        false
    }

    pub fn secret_values(&self) -> Vec<String> {
        self.loaded.iter().flat_map(|a| a.secret_values()).collect()
    }

    pub fn transports(&self) -> Vec<TagTransport> {
        let mut out = Vec::new();
        for adapter in &self.loaded {
            for tag in &adapter.tags {
                let loaded = Arc::clone(adapter);
                let tag_name = tag.clone();
                let limits = self.limits;
                let factory: Arc<dyn Fn() -> Box<dyn pongate_core::Transport> + Send + Sync> =
                    Arc::new(move || {
                        Box::new(NativeTransport::new(
                            Arc::clone(&loaded),
                            tag_name.clone(),
                            limits,
                        ))
                    });
                for name in [tag.clone(), format!("{}:{tag}", adapter.name)] {
                    out.push(TagTransport {
                        tag: name,
                        adapter: adapter.name.clone(),
                        factory: Arc::clone(&factory),
                    });
                }
            }
        }
        out
    }
}
