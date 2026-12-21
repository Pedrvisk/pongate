//! Adapters do pongate: componentes WebAssembly que acrescentam tags de
//! script e drivers de fabricante sem recompilar o pongate.
//!
//! - [`Registry`]: a pasta dos adapters instalados (instalar, listar,
//!   ligar/desligar, configurar, remover).
//! - [`Adapters`]: os adapters ligados já compilados no wasmtime, prontos
//!   para registrar as tags no engine ([`Adapters::transports`]).
//!
//! Cada adapter roda isolado: memória própria por execução, limite de
//! memória, prazo por chamada e nada de rede, disco, ambiente ou segredos
//! além do que o manifesto pede e a instalação libera. A interface é a do
//! arquivo `wit/adapter.wit` (`pongate:adapter@0.1.0`).

mod manifest;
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

use runtime::{Loaded, Runtime};

/// Versão da interface WIT que este pongate fala.
pub const WIT_VERSION: &str = "0.1.0";

/// Erros de instalação, carga e configuração de adapters.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("manifesto do adapter: {0}")]
    Manifest(String),

    #[error("adapter {0} não está instalado")]
    NotFound(String),

    #[error("o adapter {name} pede pongate {wants}, e este é o {have}")]
    Incompatible {
        name: String,
        wants: String,
        have: String,
    },

    #[error("componente do adapter {name} inválido: {message}")]
    Wasm { name: String, message: String },

    #[error("configuração: {0}")]
    Config(String),

    #[error(
        "tag <{tag}> está em dois adapters: {first} e {second} (use <{first}:{tag}> ou desligue um)"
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

/// Limites de cada instância de adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Memória máxima de cada instância.
    pub memory_bytes: usize,
    /// Prazo padrão de cada chamada (o `timeout` do bloco vence).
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

/// Uma tag pronta para o engine: nome no script e a fábrica de sessões.
pub struct TagTransport {
    pub tag: String,
    pub adapter: String,
    factory: Arc<dyn Fn() -> Box<dyn pongate_core::Transport> + Send + Sync>,
}

impl TagTransport {
    /// Fábrica no formato de `Engine::register_transport`.
    pub fn factory(&self) -> Arc<dyn Fn() -> Box<dyn pongate_core::Transport> + Send + Sync> {
        Arc::clone(&self.factory)
    }
}

/// Um adapter carregado, como a API mostra.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LoadedSummary {
    pub name: String,
    pub version: String,
    pub tags: Vec<String>,
    /// Destinos de rede liberados.
    pub net: Vec<String>,
    /// Nomes dos segredos liberados (nunca os valores).
    pub secrets: Vec<String>,
    /// Bancos liberados para a função `sql`.
    pub db: Vec<String>,
}

/// Adapters ligados, compilados e prontos para usar.
#[derive(Clone)]
pub struct Adapters {
    runtime: Option<Arc<Runtime>>,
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

/// Compila um adapter instalado (ligado ou não) e confere a interface,
/// sem rodar nada. Serve para avisar na instalação.
pub fn verify(installed: &Installed, limits: Limits) -> Result<(), AdapterError> {
    let runtime = Runtime::new(limits)?;
    Loaded::compile(&runtime, installed).map(|_| ())
}

impl Adapters {
    /// Nenhum adapter.
    pub fn none() -> Self {
        Self {
            runtime: None,
            loaded: Vec::new(),
            drivers: Vec::new(),
        }
    }

    /// Compila os adapters ligados da pasta. Adapter incompatível com esta
    /// versão do pongate ou com configuração obrigatória faltando é erro,
    /// assim como duas tags iguais em adapters diferentes.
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
        let runtime = Arc::new(Runtime::new(limits)?);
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
                    "o adapter {name} precisa de {} (pongate adapter config {name} {}=...)",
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
            loaded.push(Arc::new(Loaded::compile(&runtime, installed)?));
        }
        Ok(Self {
            runtime: Some(runtime),
            loaded,
            drivers,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.loaded.is_empty()
    }

    /// Resumo dos adapters carregados (sem configuração nem segredos).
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

    /// Nome e versão dos adapters carregados.
    pub fn names(&self) -> Vec<(String, String)> {
        self.loaded
            .iter()
            .map(|a| (a.name.clone(), a.version.clone()))
            .collect()
    }

    /// Arquivos TOML dos drivers trazidos pelos adapters.
    pub fn driver_files(&self) -> &[PathBuf] {
        &self.drivers
    }

    /// Segredos liberados que cada adapter pode pedir: (adapter, nome).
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

    /// Entrega o valor de um segredo liberado ao adapter.
    pub fn set_secret(&self, adapter: &str, name: &str, value: String) {
        self.set_credential(adapter, name, None, value);
    }

    /// Entrega usuário e senha de um segredo liberado (a função `sql` usa
    /// os dois; o adapter só vê a senha, por `secret()`).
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

    /// Valores dos segredos entregues, para mascarar no histórico.
    pub fn secret_values(&self) -> Vec<String> {
        self.loaded.iter().flat_map(|a| a.secret_values()).collect()
    }

    /// Uma entrada por tag: a curta (`zabbix`) e a qualificada
    /// (`adapter:zabbix`).
    pub fn transports(&self) -> Vec<TagTransport> {
        let Some(runtime) = &self.runtime else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for adapter in &self.loaded {
            for tag in &adapter.tags {
                for name in [tag.clone(), format!("{}:{tag}", adapter.name)] {
                    let runtime = Arc::clone(runtime);
                    let loaded = Arc::clone(adapter);
                    let tag = tag.clone();
                    out.push(TagTransport {
                        tag: name,
                        adapter: adapter.name.clone(),
                        factory: Arc::new(move || {
                            Box::new(AdapterTransport::new(
                                Arc::clone(&runtime),
                                Arc::clone(&loaded),
                                tag.clone(),
                            ))
                        }),
                    });
                }
            }
        }
        out
    }
}
