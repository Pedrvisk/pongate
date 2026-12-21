//! Agendamentos do pongate.
//!
//! Um agendamento liga **um script** a **um seletor de equipamentos**
//! ([`Selector`]: tipo, plataforma, grupo, tag, nome) e a **uma expressão
//! cron**. A cada disparo os equipamentos são escolhidos de novo no banco,
//! então um equipamento cadastrado depois entra sozinho na próxima rodada.
//! A rodada roda no máximo `max_parallel` equipamentos ao mesmo tempo
//! ([`run_bounded`]): quando um termina, o próximo entra.
//!
//! Os agendamentos ficam na coleção `schedules` do mesmo banco do
//! inventário ([`Schedules`]).

use std::collections::BTreeMap;
use std::future::Future;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use croner::Cron;
use futures_util::StreamExt;
use pongate_inventory::Selector;
use pongate_store::{Collection, Record, Store, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Limite de `max_parallel`.
pub const MAX_PARALLEL: u32 = 64;

/// Padrão de `max_parallel`.
pub const DEFAULT_PARALLEL: u32 = 3;

/// Erros dos agendamentos.
#[derive(Debug, thiserror::Error)]
pub enum ScheduleError {
    #[error("agendamento `{0}` não existe")]
    NotFound(String),

    #[error("agendamento `{0}` já existe")]
    AlreadyExists(String),

    #[error("agendamento `{name}`: {message}")]
    Invalid { name: String, message: String },

    #[error("dado corrompido em schedules/{0}")]
    Corrupt(String),

    #[error(transparent)]
    Store(#[from] StoreError),
}

pub type Result<T, E = ScheduleError> = std::result::Result<T, E>;

fn default_parallel() -> u32 {
    DEFAULT_PARALLEL
}

fn default_true() -> bool {
    true
}

/// Registro em `meta` que diz qual agendador está ativo.
const LEADER_RECORD: &str = "scheduler_leader";

/// Validade da trava do agendador ativo. Ele renova a cada volta (no
/// máximo a cada 30 s); se parar de renovar (caiu), outro assume depois
/// disso.
pub const LEADER_TTL_MS: i64 = 90_000;

/// Resumo da última rodada, guardado no próprio agendamento.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRun {
    /// Id da rodada (vai em `trigger_name` do histórico junto com o nome).
    pub batch: String,
    pub started_at: String,
    pub started_at_ms: i64,
    pub duration_ms: u64,
    pub total: u32,
    pub ok: u32,
    pub failed: u32,
}

/// Um agendamento.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Caminho do script `.pg` (lido de novo a cada rodada).
    pub script: String,
    /// Expressão cron com 5 campos (minuto) ou 6 (segundo primeiro);
    /// aceita `@daily`, `@hourly` ...
    pub cron: String,
    /// Fuso horário do cron, ex.: `America/Sao_Paulo`. Sem ele, o horário
    /// local da máquina.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Quais equipamentos.
    pub targets: Selector,
    /// Quantos equipamentos ao mesmo tempo.
    #[serde(default = "default_parallel")]
    pub max_parallel: u32,
    /// Variáveis passadas ao script (como `--var`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, Value>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Tempo máximo por comando, em segundos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// Tempo máximo para conectar, em segundos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_timeout: Option<u64>,
    /// Verificação da chave SSH do host: `accept-new` (padrão), `strict`
    /// ou `accept-any`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
    /// Tempo máximo de um equipamento na rodada, em segundos (conexão e
    /// todos os blocos). Sem valor, não há limite total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_timeout: Option<u64>,
    /// Guarda a configuração em uso de cada equipamento no histórico antes
    /// do primeiro bloco.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub backup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<LastRun>,
}

/// Valores aceitos em `host_key`.
pub const HOST_KEY_MODES: [&str; 3] = ["accept-new", "strict", "accept-any"];

impl Schedule {
    /// Agendamento com os padrões (3 em paralelo, ativo).
    pub fn new(
        name: impl Into<String>,
        script: impl Into<String>,
        cron: impl Into<String>,
        targets: Selector,
    ) -> Self {
        Self {
            name: name.into(),
            description: None,
            script: script.into(),
            cron: cron.into(),
            timezone: None,
            targets,
            max_parallel: DEFAULT_PARALLEL,
            vars: BTreeMap::new(),
            enabled: true,
            timeout: None,
            connect_timeout: None,
            host_key: None,
            device_timeout: None,
            backup: false,
            last_run: None,
        }
    }

    fn invalid(&self, message: impl Into<String>) -> ScheduleError {
        ScheduleError::Invalid {
            name: self.name.clone(),
            message: message.into(),
        }
    }

    /// Confere nome, cron, fuso, paralelismo, script e alvos.
    pub fn validate(&self) -> Result<()> {
        let valid_name = !self.name.is_empty()
            && self.name.len() <= 128
            && self
                .name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
        if !valid_name {
            return Err(self.invalid("nome inválido: use letras, números, `-`, `_`, `.` ou `:`"));
        }
        if self.script.trim().is_empty() {
            return Err(self.invalid("sem script"));
        }
        if self.targets.is_empty() {
            return Err(self.invalid(
                "sem alvos: use --kind, --platform, --group, --tag ou --device (ou --all)",
            ));
        }
        if !(1..=MAX_PARALLEL).contains(&self.max_parallel) {
            return Err(self.invalid(format!(
                "max_parallel tem que ficar entre 1 e {MAX_PARALLEL}"
            )));
        }
        if let Some(mode) = &self.host_key
            && !HOST_KEY_MODES.contains(&mode.as_str())
        {
            return Err(self.invalid(format!(
                "host_key {mode:?}: use {}",
                HOST_KEY_MODES.join(", ")
            )));
        }
        self.parsed_cron()?;
        self.tz()?;
        Ok(())
    }

    fn parsed_cron(&self) -> Result<Cron> {
        Cron::from_str(self.cron.trim())
            .map_err(|e| self.invalid(format!("cron {:?} inválido: {e}", self.cron)))
    }

    fn tz(&self) -> Result<Option<chrono_tz::Tz>> {
        match &self.timezone {
            None => Ok(None),
            Some(name) => chrono_tz::Tz::from_str(name)
                .map(Some)
                .map_err(|_| self.invalid(format!("fuso horário {name:?} desconhecido"))),
        }
    }

    /// Próximo disparo depois de `after` (exclusivo).
    pub fn next_after(&self, after: DateTime<Utc>) -> Result<DateTime<Utc>> {
        let cron = self.parsed_cron()?;
        let err = |e: croner::errors::CronError| self.invalid(format!("cron: {e}"));
        Ok(match self.tz()? {
            Some(tz) => cron
                .find_next_occurrence(&after.with_timezone(&tz), false)
                .map_err(err)?
                .with_timezone(&Utc),
            None => cron
                .find_next_occurrence(&after.with_timezone(&chrono::Local), false)
                .map_err(err)?
                .with_timezone(&Utc),
        })
    }

    /// Os próximos `n` disparos depois de `after`.
    pub fn upcoming(&self, after: DateTime<Utc>, n: usize) -> Result<Vec<DateTime<Utc>>> {
        let mut out = Vec::with_capacity(n);
        let mut at = after;
        for _ in 0..n {
            at = self.next_after(at)?;
            out.push(at);
        }
        Ok(out)
    }

    /// Descrição do cron em inglês, gerada pelo croner (ex.: "At 03:00").
    pub fn describe(&self) -> Option<String> {
        self.parsed_cron().ok().map(|c| c.describe())
    }
}

/// Agendamentos guardados no banco.
pub struct Schedules {
    store: Box<dyn Store>,
}

impl Schedules {
    pub fn new(store: Box<dyn Store>) -> Self {
        Self { store }
    }

    /// Tenta ser (ou continuar sendo) o agendador ativo deste banco.
    /// `true`: este processo dispara os agendamentos até a próxima
    /// renovação. Dois `pongated` (ou um `pongated` e um `schedule daemon`)
    /// no mesmo banco: só um dispara, o outro fica de reserva e assume se
    /// o ativo parar de renovar por [`LEADER_TTL_MS`].
    pub async fn lead(&self, owner: &str, now_ms: i64) -> Result<bool> {
        let record = Record::new(
            LEADER_RECORD,
            serde_json::json!({ "owner": owner, "expires_at_ms": now_ms + LEADER_TTL_MS }),
        );
        match self.leader(now_ms).await? {
            Some(holder) if holder != owner => return Ok(false),
            Some(_) => {
                self.store.update(Collection::Meta, &record).await?;
            }
            None => {
                // Vencida: troca; inexistente: cria.
                if !self.store.update(Collection::Meta, &record).await? {
                    match self.store.insert(Collection::Meta, &record).await {
                        Ok(()) => {}
                        Err(StoreError::Duplicate { .. }) => return Ok(false),
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        // Outro pode ter gravado ao mesmo tempo: vale o que ficou no banco.
        Ok(self.leader(now_ms).await?.as_deref() == Some(owner))
    }

    /// Dono da trava ainda válida, se houver.
    pub async fn leader(&self, now_ms: i64) -> Result<Option<String>> {
        let Some(record) = self.store.get(Collection::Meta, LEADER_RECORD).await? else {
            return Ok(None);
        };
        let expires = record
            .data
            .get("expires_at_ms")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        Ok(record
            .data
            .get("owner")
            .and_then(Value::as_str)
            .filter(|_| expires > now_ms)
            .map(str::to_owned))
    }

    /// Solta a trava (no desligamento), se ainda for deste dono.
    pub async fn release(&self, owner: &str) -> Result<()> {
        if self.leader(i64::MIN).await?.as_deref() == Some(owner) {
            self.store.delete(Collection::Meta, LEADER_RECORD).await?;
        }
        Ok(())
    }

    pub async fn connect(url: &str) -> Result<Self> {
        Ok(Self::new(pongate_store::connect(url).await?))
    }

    fn encode(schedule: &Schedule) -> Result<Record> {
        let data = serde_json::to_value(schedule)
            .map_err(|_| ScheduleError::Corrupt(schedule.name.clone()))?;
        Ok(Record::new(&schedule.name, data))
    }

    fn decode(record: Record) -> Result<Schedule> {
        let name = record.name.clone();
        serde_json::from_value(record.data).map_err(|_| ScheduleError::Corrupt(name))
    }

    /// Cria um agendamento novo.
    pub async fn add(&self, schedule: &Schedule) -> Result<()> {
        schedule.validate()?;
        match self
            .store
            .insert(Collection::Schedules, &Self::encode(schedule)?)
            .await
        {
            Ok(()) => Ok(()),
            Err(StoreError::Duplicate { .. }) => {
                Err(ScheduleError::AlreadyExists(schedule.name.clone()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Grava um agendamento que já existe.
    pub async fn save(&self, schedule: &Schedule) -> Result<()> {
        schedule.validate()?;
        if self
            .store
            .update(Collection::Schedules, &Self::encode(schedule)?)
            .await?
        {
            return Ok(());
        }
        // O UPDATE do MySQL conta só linhas alteradas: confere se existe.
        if self
            .store
            .get(Collection::Schedules, &schedule.name)
            .await?
            .is_some()
        {
            Ok(())
        } else {
            Err(ScheduleError::NotFound(schedule.name.clone()))
        }
    }

    pub async fn get(&self, name: &str) -> Result<Schedule> {
        match self.store.get(Collection::Schedules, name).await? {
            Some(record) => Self::decode(record),
            None => Err(ScheduleError::NotFound(name.to_owned())),
        }
    }

    /// Todos, por nome.
    pub async fn list(&self) -> Result<Vec<Schedule>> {
        self.store
            .list(Collection::Schedules)
            .await?
            .into_iter()
            .map(Self::decode)
            .collect()
    }

    pub async fn remove(&self, name: &str) -> Result<()> {
        if self.store.delete(Collection::Schedules, name).await? {
            Ok(())
        } else {
            Err(ScheduleError::NotFound(name.to_owned()))
        }
    }

    /// Guarda o resumo da rodada sem mexer no resto (relê antes, para não
    /// desfazer uma edição feita enquanto a rodada corria).
    pub async fn record_last_run(&self, name: &str, last: LastRun) -> Result<()> {
        let mut schedule = self.get(name).await?;
        schedule.last_run = Some(last);
        let record = Self::encode(&schedule)?;
        self.store.update(Collection::Schedules, &record).await?;
        Ok(())
    }
}

/// Roda `work` para cada item com no máximo `limit` ao mesmo tempo:
/// quando um termina, o próximo começa. Devolve os resultados na ordem em
/// que terminaram.
pub async fn run_bounded<I, T, F, Fut>(items: Vec<I>, limit: usize, work: F) -> Vec<T>
where
    F: FnMut(I) -> Fut,
    Fut: Future<Output = T>,
{
    futures_util::stream::iter(items)
        .map(work)
        .buffer_unordered(limit.max(1))
        .collect()
        .await
}

/// Agendamentos ativos com disparo no intervalo `(from, to]`, com o
/// horário do disparo. Um agendamento que passou por vários disparos no
/// intervalo (máquina parada) aparece uma vez só, com o mais recente.
pub fn due(
    schedules: &[Schedule],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<(String, DateTime<Utc>)> {
    let mut out = Vec::new();
    for schedule in schedules.iter().filter(|s| s.enabled) {
        let mut last = None;
        let mut at = from;
        // Limite de voltas: cron de segundo em segundo num intervalo longo.
        for _ in 0..100_000 {
            match schedule.next_after(at) {
                Ok(next) if next <= to => {
                    last = Some(next);
                    at = next;
                }
                _ => break,
            }
        }
        if let Some(at) = last {
            out.push((schedule.name.clone(), at));
        }
    }
    out
}
