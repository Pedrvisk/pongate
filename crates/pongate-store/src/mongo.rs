//! MongoDB: cada coleção vira `pongate_<coleção>`, com o nome do registro
//! em `_id` e o conteúdo em `data`, como documento nativo.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::TryStreamExt;
use mongodb::bson::{Bson, Document, doc};
use mongodb::error::{ErrorKind, WriteFailure};
use mongodb::options::ClientOptions;
use mongodb::{Client, Database};

use crate::{Collection, Record, Result, RunFilter, RunRow, Store, StoreError};

/// Coleção do histórico de execuções.
const RUNS: &str = "pongate_runs";

/// Código de erro do MongoDB para chave duplicada.
const DUPLICATE_KEY: i32 = 11000;

pub struct MongoStore {
    db: Database,
}

fn backend_error(err: mongodb::error::Error) -> StoreError {
    StoreError::Backend(err.to_string())
}

impl MongoStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let mut options = ClientOptions::parse(url).await.map_err(backend_error)?;
        if options.server_selection_timeout.is_none() {
            options.server_selection_timeout = Some(Duration::from_secs(10));
        }
        if options.app_name.is_none() {
            options.app_name = Some("pongate".to_owned());
        }
        let database = options
            .default_database
            .clone()
            .unwrap_or_else(|| "pongate".to_owned());
        let client = Client::with_options(options).map_err(backend_error)?;
        let db = client.database(&database);
        db.run_command(doc! { "ping": 1 })
            .await
            .map_err(backend_error)?;
        let runs = db.collection::<Document>(RUNS);
        for keys in [
            doc! { "started_at": -1 },
            doc! { "device": 1, "started_at": -1 },
        ] {
            runs.create_index(mongodb::IndexModel::builder().keys(keys).build())
                .await
                .map_err(backend_error)?;
        }
        Ok(Self { db })
    }

    fn collection(&self, collection: Collection) -> mongodb::Collection<Document> {
        self.db
            .collection(&format!("pongate_{}", collection.as_str()))
    }
}

fn to_document(collection: Collection, record: &Record) -> Result<Document> {
    let data = mongodb::bson::to_bson(&record.data).map_err(|e| StoreError::Corrupt {
        collection: collection.as_str(),
        name: record.name.clone(),
        reason: e.to_string(),
    })?;
    Ok(doc! { "_id": &record.name, "data": data })
}

/// O JSON da execução vai como texto: as saídas têm chaves com ponto (OIDs
/// do SNMP, por exemplo), que o MongoDB não aceita bem em documentos.
fn run_document(run: &RunRow) -> Document {
    doc! {
        "_id": &run.id,
        "started_at": run.started_at,
        "device": &run.device,
        "script": &run.script,
        "status": &run.status,
        "trigger": &run.trigger,
        "data": run.data.to_string(),
    }
}

fn run_from_document(document: &Document) -> Result<RunRow> {
    let id = document.get_str("_id").unwrap_or("?").to_owned();
    let corrupt = |reason: String| StoreError::Corrupt {
        collection: "runs",
        name: id.clone(),
        reason,
    };
    let text = |field: &str| {
        document
            .get_str(field)
            .map(str::to_owned)
            .map_err(|e| corrupt(format!("{field}: {e}")))
    };
    let data = serde_json::from_str(&text("data")?).map_err(|e| corrupt(e.to_string()))?;
    Ok(RunRow {
        started_at: document
            .get_i64("started_at")
            .map_err(|e| corrupt(format!("started_at: {e}")))?,
        device: text("device")?,
        script: text("script")?,
        status: text("status")?,
        trigger: text("trigger")?,
        data,
        id: id.clone(),
    })
}

fn run_query(filter: &RunFilter) -> Document {
    let mut query = Document::new();
    for (field, value) in [
        ("device", &filter.device),
        ("script", &filter.script),
        ("status", &filter.status),
        ("trigger", &filter.trigger),
    ] {
        if let Some(value) = value {
            query.insert(field, value.as_str());
        }
    }
    let mut range = Document::new();
    if let Some(since) = filter.since {
        range.insert("$gte", since);
    }
    if let Some(until) = filter.until {
        range.insert("$lt", until);
    }
    if !range.is_empty() {
        query.insert("started_at", range);
    }
    if let Some(prefix) = &filter.id_prefix {
        let clean: String = prefix
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        query.insert("_id", doc! { "$regex": format!("^{clean}") });
    }
    query
}

fn from_document(collection: Collection, document: Document) -> Result<Record> {
    let corrupt = |name: &str, reason: &str| StoreError::Corrupt {
        collection: collection.as_str(),
        name: name.to_owned(),
        reason: reason.to_owned(),
    };
    let name = match document.get("_id") {
        Some(Bson::String(name)) => name.clone(),
        _ => return Err(corrupt("?", "`_id` is not a string")),
    };
    let data = document
        .get("data")
        .cloned()
        .ok_or_else(|| corrupt(&name, "missing `data` field"))?
        .into_relaxed_extjson();
    Ok(Record { name, data })
}

#[async_trait]
impl Store for MongoStore {
    fn backend(&self) -> &'static str {
        "mongodb"
    }

    async fn get(&self, collection: Collection, name: &str) -> Result<Option<Record>> {
        self.collection(collection)
            .find_one(doc! { "_id": name })
            .await
            .map_err(backend_error)?
            .map(|d| from_document(collection, d))
            .transpose()
    }

    async fn list(&self, collection: Collection) -> Result<Vec<Record>> {
        let documents: Vec<Document> = self
            .collection(collection)
            .find(doc! {})
            .await
            .map_err(backend_error)?
            .try_collect()
            .await
            .map_err(backend_error)?;
        let mut out = documents
            .into_iter()
            .map(|d| from_document(collection, d))
            .collect::<Result<Vec<_>>>()?;
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn insert(&self, collection: Collection, record: &Record) -> Result<()> {
        let document = to_document(collection, record)?;
        match self.collection(collection).insert_one(document).await {
            Ok(_) => Ok(()),
            Err(err) => match err.kind.as_ref() {
                ErrorKind::Write(WriteFailure::WriteError(e)) if e.code == DUPLICATE_KEY => {
                    Err(StoreError::Duplicate {
                        collection: collection.as_str(),
                        name: record.name.clone(),
                    })
                }
                _ => Err(backend_error(err)),
            },
        }
    }

    async fn update(&self, collection: Collection, record: &Record) -> Result<bool> {
        let document = to_document(collection, record)?;
        let result = self
            .collection(collection)
            .replace_one(doc! { "_id": &record.name }, document)
            .await
            .map_err(backend_error)?;
        Ok(result.matched_count > 0)
    }

    async fn delete(&self, collection: Collection, name: &str) -> Result<bool> {
        let result = self
            .collection(collection)
            .delete_one(doc! { "_id": name })
            .await
            .map_err(backend_error)?;
        Ok(result.deleted_count > 0)
    }

    async fn insert_run(&self, run: &RunRow) -> Result<()> {
        match self
            .db
            .collection::<Document>(RUNS)
            .insert_one(run_document(run))
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => match err.kind.as_ref() {
                ErrorKind::Write(WriteFailure::WriteError(e)) if e.code == DUPLICATE_KEY => {
                    Err(StoreError::Duplicate {
                        collection: "runs",
                        name: run.id.clone(),
                    })
                }
                _ => Err(backend_error(err)),
            },
        }
    }

    async fn update_run(&self, run: &RunRow) -> Result<bool> {
        let result = self
            .db
            .collection::<Document>(RUNS)
            .replace_one(doc! { "_id": &run.id }, run_document(run))
            .await
            .map_err(backend_error)?;
        Ok(result.matched_count > 0)
    }

    async fn get_run(&self, id: &str) -> Result<Option<RunRow>> {
        self.db
            .collection::<Document>(RUNS)
            .find_one(doc! { "_id": id })
            .await
            .map_err(backend_error)?
            .map(|d| run_from_document(&d))
            .transpose()
    }

    async fn list_runs(&self, filter: &RunFilter) -> Result<Vec<RunRow>> {
        let runs = self.db.collection::<Document>(RUNS);
        let mut find = runs
            .find(run_query(filter))
            .sort(doc! { "started_at": -1, "_id": -1 })
            .skip(u64::from(filter.offset));
        if filter.limit > 0 {
            find = find.limit(i64::from(filter.limit));
        }
        let documents: Vec<Document> = find
            .await
            .map_err(backend_error)?
            .try_collect()
            .await
            .map_err(backend_error)?;
        documents.iter().map(run_from_document).collect()
    }

    async fn count_runs(&self, filter: &RunFilter) -> Result<u64> {
        self.db
            .collection::<Document>(RUNS)
            .count_documents(run_query(filter))
            .await
            .map_err(backend_error)
    }

    async fn delete_runs_before(&self, before: i64) -> Result<u64> {
        let result = self
            .db
            .collection::<Document>(RUNS)
            .delete_many(doc! { "started_at": { "$lt": before } })
            .await
            .map_err(backend_error)?;
        Ok(result.deleted_count)
    }
}
