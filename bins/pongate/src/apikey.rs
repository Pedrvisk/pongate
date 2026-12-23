//! `pongate apikey`: chaves de acesso à API do `pongated`.

use std::process::ExitCode;

use anyhow::Context;
use clap::Subcommand;
use pongate_auth::{ApiKey, ApiKeys, Scope, parse_expiry};
use pongate_history::time;

use crate::context::StoreArgs;

#[derive(Subcommand)]
pub enum ApiKeyCommand {
    /// Create a key and display it once (the database stores only the hash)
    Create {
        /// Key name (recorded in the history of the runs it triggers)
        name: String,
        /// Access level: read-only (read), read and execute (run), or full access (admin)
        #[arg(long, default_value = "read")]
        scope: Scope,
        /// Expiration: duration (30d, 12h, 2w) or UTC date (2027-01-31)
        #[arg(long, value_name = "WHEN")]
        expires: Option<String>,
        /// Purpose of the key
        #[arg(long)]
        description: Option<String>,
    },
    /// List keys without their secrets
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a key without its secret
    Show { name: String },
    /// Revoke a key without deleting its record
    Revoke { name: String },
    /// Delete a key record
    Delete { name: String },
}

fn when(ms: Option<i64>) -> String {
    ms.map(time::display).unwrap_or_else(|| "-".to_owned())
}

fn print_key(key: &ApiKey, now: i64) {
    println!("name:        {}", key.name);
    println!("scope:       {}", key.scope);
    println!("status:      {}", key.status(now));
    println!("prefix:      {}", key.prefix);
    if let Some(description) = &key.description {
        println!("description: {description}");
    }
    println!("created:     {}", time::display(key.created_at_ms));
    println!("expires:     {}", when(key.expires_at_ms));
    println!("last used:   {}", when(key.last_used_at_ms));
    if key.revoked_at_ms.is_some() {
        println!("revoked:     {}", when(key.revoked_at_ms));
    }
}

pub async fn apikey(command: ApiKeyCommand, store: &StoreArgs) -> anyhow::Result<ExitCode> {
    let url = store.db_url()?;
    let keys = ApiKeys::connect(&url).await.with_context(|| {
        format!(
            "could not open database {}",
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
                "Created key `{}` (scope {}, expires: {}).",
                key.name,
                key.scope,
                when(key.expires_at_ms)
            );
            eprintln!("Save the key now. It will not be shown again.");
            println!("{secret}");
        }
        ApiKeyCommand::List { json } => {
            let list = keys.list().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                eprintln!(
                    "No keys found (create one with `pongate apikey create NAME --scope read`)"
                );
            } else {
                println!(
                    "{:<20} {:<6} {:<8} {:<14} {:<17} LAST USED",
                    "NAME", "SCOPE", "STATUS", "PREFIX", "EXPIRES"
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
            eprintln!("Revoked key `{name}`");
        }
        ApiKeyCommand::Delete { name } => {
            keys.delete(&name).await?;
            eprintln!("Deleted key `{name}`");
        }
    }
    Ok(ExitCode::SUCCESS)
}
