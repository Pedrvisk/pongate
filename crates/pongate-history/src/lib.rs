//! Histórico de execuções do pongate.
//!
//! Cada execução de script vira um [`Run`] no banco (a mesma conexão do
//! inventário, em qualquer um dos quatro bancos): quem disparou e de onde
//! (manual, agendada ou pela API), script, equipamento, credenciais usadas
//! (só os nomes), tempos, status e todos os passos, com o que foi enviado,
//! a saída, as variáveis criadas e os erros. Senhas do cofre nunca entram:
//! as credenciais aparecem só pelo nome e o engine não coloca senha em
//! variável nenhuma. Valores secretos que o script usa (variáveis
//! secretas, `{{ x | secret }}`) são trocados por [`MASK`] antes de gravar.
//!
//! A execução é gravada logo no início (status `running`) e atualizada no
//! fim, então uma execução interrompida continua aparecendo.

pub mod time;

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

use pongate_core::{OutputStatus, Vars};
use pongate_engine::{EngineError, Event, RunInput, RunReport};
use pongate_store::{RunFilter, RunRow, Store, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Versão do formato gravado em `data`.
pub const FORMAT_VERSION: u32 = 1;

/// Tamanho máximo guardado de cada saída (o resto é cortado com aviso).
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

/// Tamanho máximo de uma execução gravada. O MongoDB recusa documentos
/// acima de 16 MB; com folga para o BSON, a execução inteira fica abaixo
/// disso em todos os bancos. Passando do limite, as maiores saídas são
/// cortadas (veja [`Run::row`]).
pub const MAX_RUN_BYTES: usize = 8 * 1024 * 1024;

/// Quanto sobra de cada saída cortada para caber em [`MAX_RUN_BYTES`].
const SHRUNK_BYTES: usize = 64 * 1024;

/// O que aparece no lugar de um valor secreto.
pub const MASK: &str = "***";

/// Segredos menores que isso só são mascarados pelo nome da variável, não
/// dentro dos textos (`"1"` apagaria todos os números da saída).
const MIN_SECRET_LEN: usize = 3;

/// Troca valores secretos por [`MASK`] em textos e JSON. Serve para o que
/// sai fora do histórico (terminal, logs, respostas da API).
#[derive(Debug, Clone, Default)]
pub struct Masker(Vec<String>);

impl Masker {
    /// Valores a esconder; os curtos demais (menos de 3 caracteres) ficam
    /// de fora, e o maior vem primeiro (um segredo que contém outro some
    /// inteiro).
    pub fn new(values: impl IntoIterator<Item = String>) -> Self {
        let mut list: Vec<String> = values
            .into_iter()
            .filter(|s| s.len() >= MIN_SECRET_LEN)
            .collect();
        list.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        list.dedup();
        Self(list)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn mask(&self, text: &str) -> String {
        let mut out = text.to_owned();
        self.mask_in_place(&mut out);
        out
    }

    pub fn mask_in_place(&self, text: &mut String) {
        for secret in &self.0 {
            if text.contains(secret.as_str()) {
                *text = text.replace(secret.as_str(), MASK);
            }
        }
    }

    /// Mascara todos os textos de um JSON (chaves ficam).
    pub fn mask_json(&self, value: &mut Value) {
        mask_json(value, &|text: &mut String| self.mask_in_place(text));
    }
}

/// Erro do histórico.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error(transparent)]
    Store(#[from] StoreError),

    #[error("execução `{0}` não encontrada")]
    NotFound(String),

    #[error("`{prefix}` combina com {count} execuções; use mais caracteres do id")]
    Ambiguous { prefix: String, count: u64 },

    #[error("execução `{id}` com formato inválido: {reason}")]
    Corrupt { id: String, reason: String },
}

pub type Result<T, E = HistoryError> = std::result::Result<T, E>;

/// Quem disparou a execução.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// `pongate run` na linha de comando.
    Manual,
    /// Agendamento (cron).
    Schedule,
    /// Chamada da API.
    Api,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Trigger::Manual => "manual",
            Trigger::Schedule => "schedule",
            Trigger::Api => "api",
        }
    }
}

impl std::str::FromStr for Trigger {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "manual" => Ok(Trigger::Manual),
            "schedule" => Ok(Trigger::Schedule),
            "api" => Ok(Trigger::Api),
            other => Err(format!(
                "origem `{other}` inválida (use manual, schedule ou api)"
            )),
        }
    }
}

/// Status de uma execução.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Começou e ainda não terminou (ou foi interrompida).
    Running,
    /// Todos os blocos deram certo.
    Ok,
    /// O script parou com erro ou algum bloco falhou.
    Failed,
    /// Um passo de `<transaction>` falhou e tudo o que ela já tinha feito
    /// foi desfeito.
    RolledBack,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Ok => "ok",
            RunStatus::Failed => "failed",
            RunStatus::RolledBack => "rolled_back",
        }
    }
}

/// Script executado.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptInfo {
    /// Nome curto (arquivo sem pasta), usado nos filtros.
    pub name: String,
    /// Caminho como foi informado, quando veio de um arquivo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Conteúdo completo do script na hora da execução.
    pub source: String,
}

/// Equipamento da execução.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    pub host: String,
    pub platform: String,
    /// Tipo de dispositivo (o próprio ou o herdado do grupo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Um acontecimento da execução, na ordem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// Posição na execução, começando em 1.
    pub seq: u32,
    /// Linha do script.
    pub line: usize,
    /// `block`, `var`, `log` ou `wait`.
    pub kind: String,
    /// Tag do bloco (`ssh`, `snmp` ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Variável que recebe a saída (`as`) ou que foi definida.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub var: Option<String>,
    /// O que foi enviado (corpo do bloco já com as variáveis).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, String>,
    /// `running`, `ok` ou `failed` nos blocos; `ok` nos outros.
    pub status: String,
    /// Saída do bloco: texto, dados estruturados e se foi cortada.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    /// Valor da variável (passos `var`) ou mensagem (`log`, `wait`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Tentativas que falharam antes (retry, `<wait>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<String>,
    pub at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// Contagem de blocos.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockCount {
    pub total: u32,
    pub ok: u32,
    pub failed: u32,
}

/// Uma execução completa, como fica gravada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub format: u32,
    pub pongate_version: String,
    pub trigger: Trigger,
    /// Nome do agendamento ou do cliente da API, quando houver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_name: Option<String>,
    /// Rodada de um agendamento: todas as execuções disparadas juntas têm
    /// o mesmo id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<String>,
    /// Usuário que disparou (do sistema, no modo manual).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Máquina onde rodou.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    pub script: ScriptInfo,
    pub device: DeviceInfo,
    /// Nome da credencial geral (nunca o segredo).
    pub credential: String,
    /// Nome da credencial de cada protocolo com credencial própria.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub protocol_credentials: BTreeMap<String, String>,
    /// Variáveis passadas de fora (`--var`, API).
    #[serde(default)]
    pub input_vars: Vars,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: String,
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub blocks: BlockCount,
    pub steps: Vec<Step>,
    /// Variáveis do script no fim (sem as saídas de bloco, que já estão nos
    /// passos).
    #[serde(default)]
    pub vars: Vars,
    /// Nomes das variáveis secretas (o valor vira [`MASK`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_vars: Vec<String>,
    /// Configurações guardadas antes das mudanças (`--backup`,
    /// `<transaction backup="true">`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backups: Vec<Backup>,
    /// Execução cuja configuração esta restaurou (`pongate rollback`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_of: Option<String>,
    /// Valores a mascarar; nunca gravado.
    #[serde(skip)]
    secrets: Secrets,
}

/// Maior configuração guardada inteira num backup; acima disso ela é
/// cortada e não serve para restaurar.
pub const MAX_BACKUP_BYTES: usize = 4 * 1024 * 1024;

/// Configuração em uso guardada antes das mudanças.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    /// Linha do script (0 = `--backup`, antes do primeiro bloco).
    pub line: usize,
    /// Protocolo usado (`netconf`, `ssh`, `telnet` ...).
    pub protocol: String,
    pub at: String,
    pub config: String,
    /// A configuração passou de [`MAX_BACKUP_BYTES`] e foi cortada.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// Valores a mascarar de uma execução. Fica fora da comparação (o que vem
/// do banco não tem) e o `Debug` não mostra os valores.
#[derive(Clone, Default)]
struct Secrets(std::collections::BTreeSet<String>);

impl PartialEq for Secrets {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secrets({} valor(es))", self.0.len())
    }
}

/// De onde a execução veio, para montar o [`Run`].
#[derive(Debug, Clone)]
pub struct Origin {
    pub trigger: Trigger,
    pub trigger_name: Option<String>,
    pub batch: Option<String>,
    pub user: Option<String>,
    pub machine: Option<String>,
}

impl Origin {
    /// Execução manual: usuário e máquina do sistema.
    pub fn manual() -> Self {
        let env = |names: &[&str]| {
            names
                .iter()
                .find_map(|n| std::env::var(n).ok().filter(|v| !v.trim().is_empty()))
        };
        Self {
            trigger: Trigger::Manual,
            trigger_name: None,
            batch: None,
            user: env(&["USER", "USERNAME", "LOGNAME"]),
            machine: env(&["HOSTNAME", "COMPUTERNAME"]),
        }
    }
}

/// Textos (e números) dentro de um valor, para mascarar.
fn collect_secrets(value: &Value, out: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::String(s) if !s.is_empty() => {
            out.insert(s.clone());
        }
        Value::Number(n) => {
            out.insert(n.to_string());
        }
        Value::Array(items) => items.iter().for_each(|v| collect_secrets(v, out)),
        Value::Object(map) => map.values().for_each(|v| collect_secrets(v, out)),
        _ => {}
    }
}

/// Aplica `mask` em todo texto dentro do valor (chaves de objeto
/// também).
fn mask_json(value: &mut Value, mask: &dyn Fn(&mut String)) {
    match value {
        Value::String(s) => mask(s),
        Value::Array(items) => items.iter_mut().for_each(|v| mask_json(v, mask)),
        Value::Object(map) => {
            let entries = std::mem::take(map);
            for (mut key, mut v) in entries {
                mask(&mut key);
                mask_json(&mut v, mask);
                map.insert(key, v);
            }
        }
        _ => {}
    }
}

/// Id ordenável pelo tempo: `<ms em hexa>-<aleatório>`.
pub fn new_id(now_ms: i64) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_i64(now_ms);
    hasher.write_u32(std::process::id());
    let random = hasher.finish() as u32;
    format!("{:012x}-{random:08x}", now_ms.max(0))
}

impl Run {
    /// Execução nova, ainda sem passos.
    pub fn start(script: ScriptInfo, input: &RunInput, origin: Origin) -> Self {
        let now = time::now_ms();
        Self {
            id: new_id(now),
            format: FORMAT_VERSION,
            pongate_version: env!("CARGO_PKG_VERSION").to_owned(),
            trigger: origin.trigger,
            trigger_name: origin.trigger_name,
            batch: origin.batch,
            user: origin.user,
            machine: origin.machine,
            script,
            device: DeviceInfo {
                name: input.device.name.clone(),
                host: input.device.host.clone(),
                platform: input.device.platform.clone(),
                kind: input.device.kind.clone(),
            },
            credential: input.credential.name.clone(),
            protocol_credentials: input
                .credentials
                .iter()
                .map(|(p, c)| (p.clone(), c.name.clone()))
                .collect(),
            input_vars: input.vars.clone(),
            status: RunStatus::Running,
            error: None,
            started_at: time::rfc3339(now),
            started_at_ms: now,
            finished_at: None,
            finished_at_ms: None,
            duration_ms: None,
            blocks: BlockCount::default(),
            steps: Vec::new(),
            vars: Vars::new(),
            secret_vars: Vec::new(),
            backups: Vec::new(),
            rollback_of: None,
            // Senhas e communities das credenciais usadas: se o equipamento
            // devolver uma delas (`show running-config`), ela vira `***`.
            secrets: Secrets(
                std::iter::once(&input.credential)
                    .chain(input.credentials.values())
                    .flat_map(|c| c.kind.secret_values())
                    .map(str::to_owned)
                    .collect(),
            ),
        }
    }

    /// Marca variáveis de entrada como secretas: o valor aparece como
    /// [`MASK`] e some também de dentro dos comandos, saídas e erros.
    pub fn hide_vars<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        for name in names {
            if let Some(value) = self.input_vars.get(name) {
                collect_secrets(value, &mut self.secrets.0);
            }
            if !self.secret_vars.iter().any(|n| n == name) {
                self.secret_vars.push(name.to_owned());
            }
        }
    }

    /// Valores a mascarar (ex.: os de `{{ x | secret }}`, do engine).
    pub fn add_secrets(&mut self, values: impl IntoIterator<Item = String>) {
        self.secrets
            .0
            .extend(values.into_iter().filter(|v| !v.is_empty()));
    }

    /// Os segredos desta execução, para mascarar o que sai fora do
    /// histórico (terminal, logs).
    pub fn masker(&self) -> Masker {
        Masker::new(self.secrets.0.iter().cloned())
    }

    /// `text` com os segredos desta execução mascarados (para mensagens
    /// que saem fora do histórico, como o erro na resposta da API).
    pub fn mask_text(&self, text: &str) -> String {
        self.masker().mask(text)
    }

    /// Cópia com os segredos mascarados, como vai para o banco.
    pub fn redacted(&self) -> Self {
        let mut out = self.clone();
        for name in &self.secret_vars {
            for vars in [&mut out.input_vars, &mut out.vars] {
                if let Some(value) = vars.get_mut(name) {
                    *value = Value::String(MASK.to_owned());
                }
            }
        }
        let masker = self.masker();
        if masker.is_empty() {
            return out;
        }
        let mask = |text: &mut String| masker.mask_in_place(text);
        // Senha escrita no próprio script também some do texto guardado.
        mask(&mut out.script.source);
        let mask_value = |value: &mut Value| mask_json(value, &mask);
        if let Some(error) = &mut out.error {
            mask(error);
        }
        for value in out.input_vars.values_mut().chain(out.vars.values_mut()) {
            mask_value(value);
        }
        for step in &mut out.steps {
            for text in step
                .request
                .iter_mut()
                .chain(step.error.iter_mut())
                .chain(step.failures.iter_mut())
                .chain(step.attrs.values_mut())
            {
                mask(text);
            }
            for value in step.output.iter_mut().chain(step.value.iter_mut()) {
                mask_value(value);
            }
        }
        for backup in &mut out.backups {
            mask(&mut backup.config);
        }
        out
    }

    /// Registra um acontecimento do engine.
    pub fn record(&mut self, event: &Event) {
        let now = time::now_ms();
        let seq = u32::try_from(self.steps.len() + 1).unwrap_or(u32::MAX);
        let step = |line: usize, kind: &str| Step {
            seq,
            line,
            kind: kind.to_owned(),
            tag: None,
            var: None,
            request: None,
            attrs: BTreeMap::new(),
            status: "ok".to_owned(),
            output: None,
            value: None,
            error: None,
            failures: Vec::new(),
            at_ms: now,
            duration_ms: None,
        };
        match event {
            Event::BlockStarted {
                line,
                tag,
                var,
                body,
                attrs,
            } => {
                let mut s = step(*line, "block");
                s.tag = Some(tag.clone());
                s.var = var.clone();
                s.request = Some(truncate(body).0);
                s.attrs = attrs.clone();
                s.status = "running".to_owned();
                self.steps.push(s);
            }
            Event::BlockFailed {
                line, error, next, ..
            } => {
                if let Some(s) = self.open_block(*line) {
                    s.failures.push(error.clone());
                    // `fail` e `wait`: o bloco terminou sem saída. `retry` e
                    // `continue` ainda geram BlockFinished.
                    if matches!(*next, "fail" | "wait") {
                        s.status = "failed".to_owned();
                        s.error = Some(error.clone());
                        s.duration_ms = Some(elapsed(s.at_ms, now));
                        self.blocks.total += 1;
                        self.blocks.failed += 1;
                    }
                }
            }
            Event::BlockFinished { line, output, .. } => {
                let failed = output.status == OutputStatus::Failed;
                if let Some(s) = self.open_block(*line) {
                    let (raw, cut) = truncate(&output.raw);
                    s.status = if failed { "failed" } else { "ok" }.to_owned();
                    if failed {
                        s.error = output
                            .structured
                            .as_ref()
                            .and_then(|v| v.get("error"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or_else(|| s.failures.last().cloned());
                    } else {
                        // Tentativas anteriores falharam, a última deu certo.
                        s.error = None;
                    }
                    s.output = Some(json!({
                        "raw": raw,
                        "structured": output.structured,
                        "truncated": cut,
                    }));
                    s.duration_ms =
                        Some(u64::try_from(output.duration.as_millis()).unwrap_or(u64::MAX));
                }
                self.blocks.total += 1;
                if failed {
                    self.blocks.failed += 1;
                } else {
                    self.blocks.ok += 1;
                }
            }
            Event::VarSet { line, name, value } => {
                let mut s = step(*line, "var");
                s.var = Some(name.clone());
                s.value = Some(value.clone());
                self.steps.push(s);
            }
            Event::Log { line, message } => {
                let mut s = step(*line, "log");
                s.value = Some(Value::String(message.clone()));
                self.steps.push(s);
            }
            Event::Wait { line, message } => {
                let mut s = step(*line, "wait");
                s.value = Some(Value::String(message.clone()));
                self.steps.push(s);
            }
            Event::Transaction { line, message } => {
                let mut s = step(*line, "transaction");
                s.value = Some(Value::String(message.clone()));
                self.steps.push(s);
            }
            Event::Backup {
                line,
                protocol,
                config,
            } => {
                let (config, truncated) = truncate_to(config, MAX_BACKUP_BYTES);
                let mut s = step(*line, "backup");
                s.tag = Some(protocol.clone());
                s.value = Some(json!({
                    "protocol": protocol,
                    "bytes": config.len(),
                    "truncated": truncated,
                }));
                self.steps.push(s);
                self.backups.push(Backup {
                    line: *line,
                    protocol: protocol.clone(),
                    at: time::rfc3339(now),
                    config,
                    truncated,
                });
            }
        }
    }

    /// Último bloco ainda aberto da linha.
    fn open_block(&mut self, line: usize) -> Option<&mut Step> {
        self.steps
            .iter_mut()
            .rev()
            .find(|s| s.kind == "block" && s.line == line && s.status == "running")
    }

    /// Fecha como `failed` uma execução que não chegou ao fim.
    pub fn interrupt(&mut self, reason: &str) {
        let now = time::now_ms().max(self.started_at_ms);
        self.finished_at = Some(time::rfc3339(now));
        self.finished_at_ms = Some(now);
        self.duration_ms = Some(elapsed(self.started_at_ms, now));
        for step in &mut self.steps {
            if step.status == "running" {
                step.status = "failed".to_owned();
            }
        }
        self.status = RunStatus::Failed;
        self.error = Some(reason.to_owned());
    }

    /// Fecha a execução com o resultado do engine.
    pub fn finish(&mut self, result: &Result<RunReport, EngineError>) {
        let now = time::now_ms();
        self.finished_at = Some(time::rfc3339(now));
        self.finished_at_ms = Some(now);
        self.duration_ms = Some(elapsed(self.started_at_ms, now));
        // Bloco que ficou aberto (erro de template, conexão ...).
        for step in &mut self.steps {
            if step.status == "running" {
                step.status = "failed".to_owned();
            }
        }
        match result {
            Ok(report) => {
                self.status = if report.all_ok() {
                    RunStatus::Ok
                } else {
                    RunStatus::Failed
                };
                let outputs: Vec<&str> = report
                    .blocks
                    .iter()
                    .filter_map(|b| b.var.as_deref())
                    .collect();
                self.vars = report
                    .vars
                    .iter()
                    .filter(|(k, _)| {
                        !outputs.contains(&k.as_str()) && !matches!(k.as_str(), "device" | "vars")
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
            }
            Err(err) => {
                self.status = if err.rolled_back() == Some(true) {
                    RunStatus::RolledBack
                } else {
                    RunStatus::Failed
                };
                self.error = Some(err.to_string());
            }
        }
    }

    fn row(&self) -> Result<RunRow> {
        let redacted;
        let this = if self.secrets.0.is_empty() && self.secret_vars.is_empty() {
            self
        } else {
            redacted = self.redacted();
            &redacted
        };
        this.row_as_is()
    }

    fn row_as_is(&self) -> Result<RunRow> {
        let corrupt = |e: serde_json::Error| HistoryError::Corrupt {
            id: self.id.clone(),
            reason: e.to_string(),
        };
        let size = serde_json::to_vec(self).map_err(corrupt)?.len();
        let data = if size <= MAX_RUN_BYTES {
            serde_json::to_value(self).map_err(corrupt)?
        } else {
            let mut small = self.clone();
            small.shrink(size);
            serde_json::to_value(&small).map_err(corrupt)?
        };
        Ok(RunRow {
            id: self.id.clone(),
            started_at: self.started_at_ms,
            device: self.device.name.clone(),
            script: self.script.name.clone(),
            status: self.status.as_str().to_owned(),
            trigger: self.trigger.as_str().to_owned(),
            data,
        })
    }

    /// Corta as maiores saídas até a execução caber em [`MAX_RUN_BYTES`]
    /// (`size` é o tamanho atual em JSON). Cada corte fica marcado.
    fn shrink(&mut self, mut size: usize) {
        let mut order: Vec<(usize, usize)> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| (json_len(s), i))
            .collect();
        order.sort_unstable_by(|a, b| b.cmp(a));
        for (before, i) in order {
            if size <= MAX_RUN_BYTES {
                return;
            }
            let step = &mut self.steps[i];
            step.shrink();
            size = size.saturating_sub(before.saturating_sub(json_len(step)));
        }
        // Ainda grande: variáveis finais, entradas e o texto do script.
        for value in self.vars.values_mut().chain(self.input_vars.values_mut()) {
            if size <= MAX_RUN_BYTES {
                return;
            }
            let before = json_len(value);
            shrink_value(value);
            size = size.saturating_sub(before.saturating_sub(json_len(value)));
        }
        if size > MAX_RUN_BYTES {
            let (source, _) = truncate_to(&self.script.source, SHRUNK_BYTES);
            self.script.source = source;
        }
    }

    fn from_row(row: RunRow) -> Result<Self> {
        serde_json::from_value(row.data).map_err(|e| HistoryError::Corrupt {
            id: row.id,
            reason: e.to_string(),
        })
    }
}

impl Step {
    /// Deixa a saída e o valor do passo pequenos, marcando o corte.
    fn shrink(&mut self) {
        if let Some(output) = &mut self.output {
            if let Some(raw) = output.get("raw").and_then(Value::as_str) {
                let (raw, _) = truncate_to(raw, SHRUNK_BYTES);
                output["raw"] = Value::String(raw);
            }
            if output.get("structured").is_some_and(|v| !v.is_null()) {
                output["structured"] = Value::Null;
            }
            output["truncated"] = Value::Bool(true);
        }
        if let Some(value) = &mut self.value {
            shrink_value(value);
        }
        if let Some(request) = &self.request {
            self.request = Some(truncate_to(request, SHRUNK_BYTES).0);
        }
    }
}

/// Troca um valor grande por um aviso com o tamanho dele.
fn shrink_value(value: &mut Value) {
    let size = json_len(value);
    if size > SHRUNK_BYTES {
        *value = Value::String(format!(
            "[valor cortado para caber no histórico: {size} bytes]"
        ));
    }
}

/// Tamanho em JSON, para decidir o que cortar.
fn json_len<T: Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_vec(value).map(|v| v.len()).unwrap_or(0)
}

fn elapsed(from: i64, to: i64) -> u64 {
    u64::try_from(to.saturating_sub(from)).unwrap_or(0)
}

/// Corta texto grande (em fronteira de caractere) e diz se cortou.
fn truncate(text: &str) -> (String, bool) {
    truncate_to(text, MAX_OUTPUT_BYTES)
}

fn truncate_to(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_owned(), false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (
        format!(
            "{}\n[... cortado: {} bytes no total]",
            &text[..end],
            text.len()
        ),
        true,
    )
}

/// Acesso ao histórico em um banco.
pub struct History {
    store: Box<dyn Store>,
}

impl History {
    pub fn new(store: Box<dyn Store>) -> Self {
        Self { store }
    }

    /// Abre o banco pela URL (a mesma do inventário).
    pub async fn connect(url: &str) -> Result<Self> {
        Ok(Self::new(pongate_store::connect(url).await?))
    }

    /// Grava a execução no começo (status `running`).
    pub async fn begin(&self, run: &Run) -> Result<()> {
        self.store.insert_run(&run.row()?).await?;
        Ok(())
    }

    /// Grava o estado atual da execução (no fim, ou durante, se quiser).
    pub async fn save(&self, run: &Run) -> Result<()> {
        let row = run.row()?;
        if !self.store.update_run(&row).await? {
            self.store.insert_run(&row).await?;
        }
        Ok(())
    }

    /// Execução pelo id, por um começo único do id, ou `last` (a mais
    /// recente).
    pub async fn get(&self, id: &str) -> Result<Run> {
        if id == "last" {
            let filter = RunFilter {
                limit: 1,
                ..RunFilter::default()
            };
            let row = self
                .store
                .list_runs(&filter)
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| HistoryError::NotFound(id.to_owned()))?;
            return Run::from_row(row);
        }
        if let Some(row) = self.store.get_run(id).await? {
            return Run::from_row(row);
        }
        let filter = RunFilter {
            id_prefix: Some(id.to_owned()),
            limit: 2,
            ..RunFilter::default()
        };
        let mut rows = self.store.list_runs(&filter).await?;
        match rows.len() {
            0 => Err(HistoryError::NotFound(id.to_owned())),
            1 => Run::from_row(rows.remove(0)),
            _ => Err(HistoryError::Ambiguous {
                prefix: id.to_owned(),
                count: self.store.count_runs(&filter).await?,
            }),
        }
    }

    /// Execuções do filtro, da mais recente para a mais antiga.
    pub async fn list(&self, filter: &RunFilter) -> Result<Vec<Run>> {
        self.store
            .list_runs(filter)
            .await?
            .into_iter()
            .map(Run::from_row)
            .collect()
    }

    pub async fn count(&self, filter: &RunFilter) -> Result<u64> {
        Ok(self.store.count_runs(filter).await?)
    }

    /// Fecha como `failed` as execuções que ficaram `running` sem dono:
    /// as de `trigger` gravadas por esta máquina (`machine`) e começadas
    /// antes de `before` (ms). O `pongated` chama ao subir, para as
    /// execuções da API cortadas por uma queda não ficarem abertas para
    /// sempre. Devolve quantas fechou.
    pub async fn close_orphans(
        &self,
        trigger: Trigger,
        machine: Option<&str>,
        before: i64,
    ) -> Result<u64> {
        let filter = RunFilter {
            status: Some(RunStatus::Running.as_str().to_owned()),
            trigger: Some(trigger.as_str().to_owned()),
            until: Some(before),
            ..RunFilter::default()
        };
        let mut closed = 0;
        for mut run in self.list(&filter).await? {
            if run.machine.as_deref() != machine {
                continue;
            }
            run.interrupt("interrompida: o processo parou antes do fim");
            self.save(&run).await?;
            closed += 1;
        }
        Ok(closed)
    }

    /// Apaga execuções que começaram antes de `before` (ms).
    pub async fn prune(&self, before: i64) -> Result<u64> {
        Ok(self.store.delete_runs_before(before).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_sort_by_time() {
        let a = new_id(1_000);
        let b = new_id(1_000);
        let c = new_id(2_000);
        assert_ne!(a, b);
        assert!(a < c && b < c);
        assert_eq!(a.len(), 21);
    }

    #[test]
    fn truncates_on_char_boundary() {
        let big = "ç".repeat(MAX_OUTPUT_BYTES);
        let (text, cut) = truncate(&big);
        assert!(cut);
        assert!(text.ends_with(&format!("{} bytes no total]", big.len())));
        assert_eq!(truncate("ok"), ("ok".to_owned(), false));
    }

    #[test]
    fn triggers() {
        assert_eq!("schedule".parse::<Trigger>(), Ok(Trigger::Schedule));
        assert!("cron".parse::<Trigger>().is_err());
        assert_eq!(Trigger::Api.as_str(), "api");
    }
}
