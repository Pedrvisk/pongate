//! WebAssembly and trusted native adapters for Pongate.

mod manifest;
mod native;
mod registry;
mod runtime;
mod sql;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub use manifest::{
    AdapterInfo, ConfigField, ConfigType, MANIFEST_FILE, Manifest, Permissions, Provides,
    RESERVED_TAGS, net_allows,
};
pub use registry::{Installed, Registry, State};
pub use runtime::AdapterTransport;

use runtime::{Backend, Loaded, Runtime};

pub const WIT_VERSION: &str = "0.1.0";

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

    #[error("invalid component for adapter {name}: {message}")]
    Wasm { name: String, message: String },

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

    #[error("wasmtime: {0}")]
    Runtime(String),

    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub memory_bytes: usize,
    pub call_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_bytes: 64 * 1024 * 1024,
            call_timeout: Duration::from_secs(30),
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
    runtime: Option<Arc<Runtime>>,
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

pub fn verify(installed: &Installed, limits: Limits) -> Result<(), AdapterError> {
    let runtime = installed
        .native_path()
        .is_none()
        .then(|| Runtime::new(limits))
        .transpose()?;
    Loaded::compile(runtime.as_ref(), installed).map(|_| ())
}

impl Adapters {
    pub fn none() -> Self {
        Self {
            runtime: None,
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
        let enabled: Vec<Installed> = registry
            .list()?
            .into_iter()
            .filter(|a| a.state.enabled)
            .collect();
        if enabled.is_empty() {
            return Ok(Self::none());
        }
        let runtime = enabled
            .iter()
            .any(|a| a.native_path().is_none())
            .then(|| Runtime::new(limits).map(Arc::new))
            .transpose()?;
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
            loaded.push(Arc::new(Loaded::compile(runtime.as_deref(), installed)?));
        }
        Ok(Self {
            runtime,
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
            a.set_secret(name, username, password);
        }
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
                    match &adapter.backend {
                        Backend::Wasm(_) => {
                            let Some(runtime) = self.runtime.as_ref().map(Arc::clone) else {
                                continue;
                            };
                            Arc::new(move || {
                                Box::new(AdapterTransport::new(
                                    Arc::clone(&runtime),
                                    Arc::clone(&loaded),
                                    tag_name.clone(),
                                ))
                            })
                        }
                        Backend::Native(_) => Arc::new(move || {
                            Box::new(native::NativeTransport::new(
                                Arc::clone(&loaded),
                                tag_name.clone(),
                                limits,
                            ))
                        }),
                    };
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
