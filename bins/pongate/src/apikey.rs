//! `pongate apikey`: chaves de acesso à API do `pongated`.

use std::process::ExitCode;

use anyhow::Context;
use clap::Subcommand;
use pongate_auth::{ApiKey, ApiKeys, Scope, parse_expiry};
use pongate_history::time;

use crate::context::StoreArgs;

#[derive(Subcommand)]
pub enum ApiKeyCommand {
    /// Cria uma chave e mostra ela UMA vez (o banco guarda só o hash)
    Create {
        /// Nome da chave (aparece no histórico das execuções que ela dispara)
        name: String,
        /// read = só consulta; run = consulta e executa; admin = tudo
        #[arg(long, default_value = "read")]
        scope: Scope,
        /// Vencimento: duração (30d, 12h, 2w) ou data UTC (2027-01-31)
        #[arg(long, value_name = "QUANDO")]
        expires: Option<String>,
        /// Para que serve a chave
        #[arg(long)]
        description: Option<String>,
    },
    /// Lista as chaves (sem o segredo)
    List {
        /// Saída em JSON
        #[arg(long)]
        json: bool,
    },
    /// Mostra uma chave (sem o segredo)
    Show { name: String },
    /// Revoga: a chave para de funcionar e o registro fica
    Revoke { name: String },
    /// Apaga o registro da chave
    Delete { name: String },
}

fn when(ms: Option<i64>) -> String {
    ms.map(time::display).unwrap_or_else(|| "-".to_owned())
}

fn print_key(key: &ApiKey, now: i64) {
    println!("nome:        {}", key.name);
    println!("escopo:      {}", key.scope);
    println!("situação:    {}", key.status(now));
    println!("prefixo:     {}", key.prefix);
    if let Some(description) = &key.description {
        println!("descrição:   {description}");
    }
    println!("criada:      {}", time::display(key.created_at_ms));
    println!("vence:       {}", when(key.expires_at_ms));
    println!("último uso:  {}", when(key.last_used_at_ms));
    if key.revoked_at_ms.is_some() {
        println!("revogada:    {}", when(key.revoked_at_ms));
    }
}

pub async fn apikey(command: ApiKeyCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let url = store.db_url()?;
    let keys = ApiKeys::connect(&url).await.with_context(|| {
        format!(
            "não consegui abrir o banco {}",
            pongate_store::redact_url(&url)
        )
    })?;
    let now = time::now_ms();
    match command {
        ApiKeyCommand::Create {
            name,
            scope,
            expires,
            description,
        } => {
            let expires = expires.map(|e| parse_expiry(&e, now)).transpose()?;
            let (key, secret) = keys.create(&name, scope, expires, description).await?;
            eprintln!(
                "chave `{}` criada (escopo {}, vence: {}).",
                key.name,
                key.scope,
                when(key.expires_at_ms)
            );
            eprintln!("guarde agora: ela não aparece de novo.");
            println!("{secret}");
        }
        ApiKeyCommand::List { json } => {
            let list = keys.list().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                eprintln!("nenhuma chave (crie com `pongate apikey create NOME --scope read`)");
            } else {
                println!(
                    "{:<20} {:<6} {:<8} {:<14} {:<17} ÚLTIMO USO",
                    "NOME", "ESCOPO", "SITUAÇÃO", "PREFIXO", "VENCE"
                );
                for key in list {
                    println!(
                        "{:<20} {:<6} {:<8} {:<14} {:<17} {}",
                        key.name,
                        key.scope,
                        key.status(now),
                        key.prefix,
                        when(key.expires_at_ms),
                        when(key.last_used_at_ms)
                    );
                }
            }
        }
        ApiKeyCommand::Show { name } => print_key(&keys.get(&name).await?, now),
        ApiKeyCommand::Revoke { name } => {
            keys.revoke(&name).await?;
            eprintln!("chave `{name}` revogada");
        }
        ApiKeyCommand::Delete { name } => {
            keys.delete(&name).await?;
            eprintln!("chave `{name}` apagada");
        }
    }
    Ok(ExitCode::SUCCESS)
}
