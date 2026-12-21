//! Carga e execução dos componentes no wasmtime.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use pongate_core::{BlockRequest, Credential, Error, Output, Result, Target, Transport, Vars};
use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::manifest::net_allows;
use crate::registry::Installed;
use crate::sql::SqlConnections;
use crate::{AdapterError, Limits};

mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/adapter.wit",
        world: "adapter",
    });
}

use bindings::pongate::adapter::host::{self, HttpRequest, HttpResponse, Level};
pub(crate) use bindings::pongate::adapter::sql as bindings_sql;
use bindings::pongate::adapter::sql::{self as wit_sql, SqlRequest, SqlResult};
use bindings::pongate::adapter::types::{BlockError, BlockRequest as WitRequest};
use bindings::{Adapter as AdapterWorld, AdapterPre};

/// Intervalo do relógio que corta adapter em laço.
const TICK: Duration = Duration::from_millis(20);
/// Maior resposta HTTP lida pelo host.
const MAX_HTTP_BODY: u64 = 8 * 1024 * 1024;

/// Dados de um adapter carregado, divididos entre as sessões.
pub(crate) struct Loaded {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) tags: Vec<String>,
    pre: AdapterPre<HostState>,
    config: BTreeMap<String, String>,
    net: Vec<String>,
    pub(crate) db: Vec<String>,
    secrets: Mutex<BTreeMap<String, SecretValue>>,
    granted_secrets: Vec<String>,
}

/// Valor de um segredo: a senha (o que `secret()` devolve) e o usuário da
/// credencial, para a função `sql` montar o login sem passar pelo adapter.
#[derive(Clone)]
pub(crate) struct SecretValue {
    pub(crate) username: Option<String>,
    pub(crate) password: String,
}

impl Loaded {
    /// Compila o componente e confere, sem rodar nada, se ele fala a
    /// interface do pongate (o que importa e exporta).
    pub(crate) fn compile(
        runtime: &Runtime,
        installed: &Installed,
    ) -> std::result::Result<Self, AdapterError> {
        let path = installed.wasm_path();
        let bytes = std::fs::read(&path).map_err(|e| AdapterError::Io {
            path: path.display().to_string(),
            source: e,
        })?;
        let wasm_error = |e: wasmtime::Error| AdapterError::Wasm {
            name: installed.name().to_owned(),
            message: format!("{e:#}"),
        };
        let component = Component::new(&runtime.engine, &bytes).map_err(wasm_error)?;
        let pre = runtime
            .linker
            .instantiate_pre(&component)
            .and_then(AdapterPre::new)
            .map_err(wasm_error)?;
        Ok(Self {
            name: installed.name().to_owned(),
            version: installed.manifest.adapter.version.clone(),
            tags: installed.manifest.provides.tags.clone(),
            pre,
            config: installed.effective_config(),
            net: installed.permissions().net,
            db: installed.permissions().db,
            secrets: Mutex::new(BTreeMap::new()),
            granted_secrets: installed.permissions().secrets,
        })
    }

    pub(crate) fn net(&self) -> &[String] {
        &self.net
    }

    pub(crate) fn granted_secrets(&self) -> &[String] {
        &self.granted_secrets
    }

    /// Guarda o valor de um segredo liberado; os outros são ignorados.
    pub(crate) fn set_secret(&self, name: &str, username: Option<String>, password: String) {
        if !self.granted_secrets.iter().any(|s| s == name) {
            return;
        }
        if let Ok(mut secrets) = self.secrets.lock() {
            secrets.insert(name.to_owned(), SecretValue { username, password });
        }
    }

    pub(crate) fn secret(&self, name: &str) -> Option<SecretValue> {
        if !self.granted_secrets.iter().any(|s| s == name) {
            return None;
        }
        self.secrets.lock().ok().and_then(|s| s.get(name).cloned())
    }

    pub(crate) fn secret_values(&self) -> Vec<String> {
        self.secrets
            .lock()
            .map(|s| s.values().map(|v| v.password.clone()).collect())
            .unwrap_or_default()
    }
}

/// Estado de uma instância (uma sessão do script).
struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
    adapter: Arc<Loaded>,
    /// Conexões de banco abertas pela função `sql` nesta execução.
    sql: SqlConnections,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl bindings::pongate::adapter::types::Host for HostState {}

impl wit_sql::Host for HostState {
    fn query(&mut self, request: SqlRequest) -> std::result::Result<SqlResult, String> {
        self.sql.run(&self.adapter, request, false)
    }

    fn execute(&mut self, request: SqlRequest) -> std::result::Result<SqlResult, String> {
        self.sql.run(&self.adapter, request, true)
    }
}

impl host::Host for HostState {
    fn log(&mut self, level: Level, message: String) {
        let adapter = self.adapter.name.as_str();
        match level {
            Level::Debug => tracing::debug!(adapter, "{message}"),
            Level::Info => tracing::info!(adapter, "{message}"),
            Level::Warn => tracing::warn!(adapter, "{message}"),
            Level::Error => tracing::error!(adapter, "{message}"),
        }
    }

    fn config(&mut self, key: String) -> Option<String> {
        self.adapter.config.get(&key).cloned()
    }

    fn secret(&mut self, name: String) -> Option<String> {
        if !self.adapter.granted_secrets.contains(&name) {
            tracing::warn!(adapter = %self.adapter.name, secret = %name, "segredo não liberado no manifesto");
            return None;
        }
        self.adapter.secret(&name).map(|s| s.password)
    }

    fn http(&mut self, request: HttpRequest) -> std::result::Result<HttpResponse, String> {
        http_call(&self.adapter, request)
    }
}

fn http_call(adapter: &Loaded, request: HttpRequest) -> std::result::Result<HttpResponse, String> {
    let uri: ureq::http::Uri = request
        .url
        .parse()
        .map_err(|e| format!("URL inválida: {e}"))?;
    let scheme = uri.scheme_str().unwrap_or_default();
    let default_port = match scheme {
        "https" => 443,
        "http" => 80,
        other => return Err(format!("esquema `{other}` não aceito (use http ou https)")),
    };
    let host = uri
        .host()
        .ok_or("URL sem host")?
        .trim_matches(['[', ']'])
        .to_owned();
    let port = uri.port_u16().unwrap_or(default_port);
    if !adapter.net.iter().any(|rule| net_allows(rule, &host, port)) {
        return Err(format!(
            "destino {host}:{port} não liberado em permissions.net do adapter {}",
            adapter.name
        ));
    }
    let timeout = if request.timeout_ms == 0 {
        Duration::from_secs(30)
    } else {
        Duration::from_millis(u64::from(request.timeout_ms))
    };
    // ring em vez de aws-lc: compila no Windows sem cmake/NASM (mesma
    // escolha do SSH e dos bancos). O aviso de depreciação é só por não ter
    // troca de chaves pós-quântica.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        // Redirecionamento poderia levar a um destino não liberado.
        .max_redirects(0)
        .tls_config(tls)
        .build()
        .into();
    let method: ureq::http::Method = request
        .method
        .to_ascii_uppercase()
        .parse()
        .map_err(|_| format!("método `{}` inválido", request.method))?;
    let mut builder = ureq::http::Request::builder().method(method).uri(uri);
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let http_request = builder
        .body(request.body)
        .map_err(|e| format!("requisição inválida: {e}"))?;
    let response = agent.run(http_request).map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_owned()))
        .collect();
    let body = response
        .into_body()
        .with_config()
        .limit(MAX_HTTP_BODY)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

/// Fábrica de instâncias: o wasmtime e o linker com WASI e as funções do
/// host.
pub(crate) struct Runtime {
    pub(crate) engine: Engine,
    linker: Linker<HostState>,
    limits: Limits,
}

impl Runtime {
    pub(crate) fn new(limits: Limits) -> std::result::Result<Self, AdapterError> {
        let mut config = wasmtime::Config::new();
        config.wasm_component_model(true);
        config.epoch_interruption(true);
        let engine = Engine::new(&config).map_err(|e| AdapterError::Runtime(format!("{e:#}")))?;
        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| AdapterError::Runtime(format!("{e:#}")))?;
        AdapterWorld::add_to_linker::<HostState, wasmtime::component::HasSelf<HostState>>(
            &mut linker,
            |s| s,
        )
        .map_err(|e| AdapterError::Runtime(format!("{e:#}")))?;
        // Relógio que faz o prazo das chamadas valer mesmo com o adapter em
        // laço. Para sozinho quando o engine some.
        let weak = engine.weak();
        std::thread::Builder::new()
            .name("pongate-adapter-epoch".to_owned())
            .spawn(move || {
                while let Some(engine) = weak.upgrade() {
                    engine.increment_epoch();
                    drop(engine);
                    std::thread::sleep(TICK);
                }
            })
            .map_err(|e| AdapterError::Runtime(e.to_string()))?;
        Ok(Self {
            engine,
            linker,
            limits,
        })
    }

    fn instantiate(&self, adapter: &Arc<Loaded>) -> Result<Session> {
        let mut wasi = WasiCtx::builder();
        wasi.allow_tcp(false)
            .allow_udp(false)
            .allow_ip_name_lookup(false);
        let state = HostState {
            wasi: wasi.build(),
            table: ResourceTable::new(),
            limits: StoreLimitsBuilder::new()
                .memory_size(self.limits.memory_bytes)
                .instances(16)
                .tables(64)
                .memories(16)
                .build(),
            adapter: Arc::clone(adapter),
            sql: SqlConnections::default(),
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        store.set_epoch_deadline(ticks(self.limits.call_timeout));
        let instance = adapter
            .pre
            .instantiate(&mut store)
            .map_err(|e| Error::Other(format!("adapter {}: {e:#}", adapter.name)))?;
        Ok(Session { store, instance })
    }
}

fn ticks(timeout: Duration) -> u64 {
    (timeout.as_millis() / TICK.as_millis()).max(1) as u64 + 1
}

struct Session {
    store: Store<HostState>,
    instance: AdapterWorld,
}

/// Transporte que entrega os blocos de uma tag ao adapter. Cada execução
/// do script tem a sua instância (memória própria), criada no `connect`.
pub struct AdapterTransport {
    runtime: Arc<Runtime>,
    adapter: Arc<Loaded>,
    /// Tag do bloco (sem o prefixo `adapter:`).
    tag: String,
    session: Option<Session>,
}

impl AdapterTransport {
    pub(crate) fn new(runtime: Arc<Runtime>, adapter: Arc<Loaded>, tag: String) -> Self {
        Self {
            runtime,
            adapter,
            tag,
            session: None,
        }
    }
}

#[async_trait]
impl Transport for AdapterTransport {
    fn name(&self) -> &str {
        &self.adapter.name
    }

    fn default_port(&self) -> u16 {
        0
    }

    async fn connect(&mut self, _target: &Target, _credential: &Credential) -> Result<()> {
        let runtime = Arc::clone(&self.runtime);
        let adapter = Arc::clone(&self.adapter);
        let session = tokio::task::spawn_blocking(move || runtime.instantiate(&adapter))
            .await
            .map_err(|e| Error::Other(format!("adapter: {e}")))??;
        self.session = Some(session);
        Ok(())
    }

    async fn execute(&mut self, request: &BlockRequest, vars: &Vars) -> Result<Output> {
        let Some(mut session) = self.session.take() else {
            return Err(Error::Other(format!(
                "adapter {} não conectado",
                self.adapter.name
            )));
        };
        let timeout = request.timeout(self.runtime.limits.call_timeout)?;
        let wit = WitRequest {
            tag: self.tag.clone(),
            body: request.body.clone(),
            attrs: request
                .attrs
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            vars: serde_json::to_string(vars).unwrap_or_else(|_| "{}".to_owned()),
        };
        let name = self.adapter.name.clone();
        let started = Instant::now();
        let (session, result) = tokio::task::spawn_blocking(move || {
            session.store.set_epoch_deadline(ticks(timeout));
            let result = session.instance.call_execute(&mut session.store, &wit);
            (session, result)
        })
        .await
        .map_err(|e| Error::Other(format!("adapter {name}: {e}")))?;
        match result {
            Ok(Ok(out)) => {
                self.session = Some(session);
                let mut output = Output::ok(out.raw, started.elapsed());
                if let Some(json) = out.structured {
                    let value = serde_json::from_str(&json).map_err(|e| {
                        Error::Other(format!(
                            "adapter {name}: `structured` não é JSON válido: {e}"
                        ))
                    })?;
                    output.structured = Some(value);
                }
                Ok(output)
            }
            Ok(Err(BlockError::Device(message))) => {
                self.session = Some(session);
                Err(Error::Device(message))
            }
            Ok(Err(BlockError::Other(message))) => {
                self.session = Some(session);
                Err(Error::Other(format!("adapter {name}: {message}")))
            }
            // Armadilha (pânico, memória, prazo): a instância não serve mais.
            Err(trap) => {
                if matches!(
                    trap.downcast_ref::<wasmtime::Trap>(),
                    Some(wasmtime::Trap::Interrupt)
                ) {
                    return Err(Error::Timeout(timeout));
                }
                Err(Error::Other(format!("adapter {name} falhou: {trap:#}")))
            }
        }
    }

    async fn close(&mut self) -> Result<()> {
        self.session = None;
        Ok(())
    }
}
