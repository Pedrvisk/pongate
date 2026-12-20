//! MongoDB: cada coleção vira `pongate_<coleção>`, com o nome do registro
//! em `_id` e o conteúdo em `data`, como documento nativo.

use std::time::Duration;

use async_trait::async_trait;
use futures_util::TryStreamExt;
use mongodb::bson::{Bson, Document, doc};
use mongodb::error::{ErrorKind, WriteFailure};
use mongodb::options::ClientOptions;
use mongodb::{Client, Database};

use crate::{Collection, Record, Result, Store, StoreError};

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

fn from_document(collection: Collection, document: Document) -> Result<Record> {
    let corrupt = |name: &str, reason: &str| StoreError::Corrupt {
        collection: collection.as_str(),
        name: name.to_owned(),
        reason: reason.to_owned(),
    };
    let name = match document.get("_id") {
        Some(Bson::String(name)) => name.clone(),
        _ => return Err(corrupt("?", "`_id` não é texto")),
    };
    let data = document
        .get("data")
        .cloned()
        .ok_or_else(|| corrupt(&name, "sem o campo `data`"))?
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
}
