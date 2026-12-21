//! Chaves da API: criação, verificação, escopos, expiração e revogação.

#![allow(clippy::unwrap_used)]

use pongate_auth::{ApiKeys, AuthError, KEY_PREFIX, Scope, parse_expiry};
use pongate_store::Collection;

async fn keys() -> ApiKeys {
    ApiKeys::new(pongate_store::connect("sqlite::memory:").await.unwrap())
}

#[tokio::test]
async fn create_verify_revoke() {
    let dir = std::env::temp_dir().join(format!("pgk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("k.db");
    let _ = std::fs::remove_file(&db);
    let url = db.display().to_string();
    let keys = ApiKeys::connect(&url).await.unwrap();

    let (key, secret) = keys
        .create("grafana", Scope::Read, None, Some("painel".into()))
        .await
        .unwrap();
    assert!(secret.starts_with(KEY_PREFIX) && secret.starts_with(&key.prefix));
    assert!(secret.len() > 40);
    assert!(matches!(
        keys.create("grafana", Scope::Read, None, None).await,
        Err(AuthError::AlreadyExists(_))
    ));
    assert!(matches!(
        keys.create("com espaço", Scope::Read, None, None).await,
        Err(AuthError::InvalidName(_))
    ));

    let caller = keys.verify(&secret).await.unwrap().unwrap();
    assert_eq!(caller.name, "grafana");
    assert_eq!(caller.scope, Scope::Read);
    assert!(keys.get("grafana").await.unwrap().last_used_at_ms.is_some());

    // Chave errada, adulterada ou sem formato.
    assert!(keys.verify("x").await.unwrap().is_none());
    assert!(keys.verify(&format!("{secret}x")).await.unwrap().is_none());
    let mut tampered = secret.clone();
    tampered.pop();
    tampered.push(if secret.ends_with('A') { 'B' } else { 'A' });
    assert!(keys.verify(&tampered).await.unwrap().is_none());

    // O segredo e o hash não aparecem na serialização nem no banco em claro.
    let json = serde_json::to_string(&keys.list().await.unwrap()).unwrap();
    assert!(!json.contains(&secret) && !json.contains("hash"), "{json}");
    let store = pongate_store::connect(&url).await.unwrap();
    let raw = store
        .get(Collection::ApiKeys, "grafana")
        .await
        .unwrap()
        .unwrap();
    let raw = raw.data.to_string();
    assert!(!raw.contains(&secret) && raw.contains("hash"));

    keys.revoke("grafana").await.unwrap();
    assert!(keys.verify(&secret).await.unwrap().is_none());
    assert_eq!(
        keys.get("grafana").await.unwrap().status(i64::MAX - 1),
        "revoked"
    );
    keys.delete("grafana").await.unwrap();
    assert!(matches!(
        keys.get("grafana").await,
        Err(AuthError::NotFound(_))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn expired_keys_stop_working() {
    let keys = keys().await;
    let now = pongate_history::time::now_ms();
    let (_, secret) = keys
        .create("velha", Scope::Admin, Some(now - 1), None)
        .await
        .unwrap();
    assert!(keys.verify(&secret).await.unwrap().is_none());
    assert_eq!(keys.get("velha").await.unwrap().status(now), "expired");
    let (_, secret) = keys
        .create("nova", Scope::Run, Some(now + 60_000), None)
        .await
        .unwrap();
    assert_eq!(
        keys.verify(&secret).await.unwrap().unwrap().scope,
        Scope::Run
    );
}

#[test]
fn scopes_and_expiry() {
    assert!(Scope::Admin.allows(Scope::Run));
    assert!(Scope::Run.allows(Scope::Read));
    assert!(!Scope::Read.allows(Scope::Run));
    assert!(!Scope::Run.allows(Scope::Admin));
    assert_eq!("ADMIN".parse::<Scope>().unwrap(), Scope::Admin);
    assert!("root".parse::<Scope>().is_err());

    let now = 1_800_000_000_000;
    assert_eq!(parse_expiry("30d", now).unwrap(), now + 30 * 86_400_000);
    assert_eq!(parse_expiry("12h", now).unwrap(), now + 12 * 3_600_000);
    assert!(parse_expiry("2099-01-31", now).unwrap() > now);
    assert!(parse_expiry("2001-01-01", now).is_err());
    assert!(parse_expiry("amanhã", now).is_err());
}

/// Regressão: a conferência gravava o registro inteiro da chave para
/// atualizar o último uso; um `revoke` no meio era desfeito. Agora o uso
/// fica em `meta` e o registro da chave só muda por create/revoke.
#[tokio::test]
async fn verify_never_rewrites_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let url = dir.path().join("k.db").display().to_string();
    let api = ApiKeys::connect(&url).await.unwrap();
    let cli = ApiKeys::connect(&url).await.unwrap();
    let (_, secret) = api.create("ci", Scope::Run, None, None).await.unwrap();
    let store = pongate_store::connect(&url).await.unwrap();
    let before = store.get(Collection::ApiKeys, "ci").await.unwrap().unwrap();

    assert!(api.verify(&secret).await.unwrap().is_some());
    let after = store.get(Collection::ApiKeys, "ci").await.unwrap().unwrap();
    assert_eq!(before.data, after.data, "verify não pode regravar a chave");
    let used = cli.get("ci").await.unwrap().last_used_at_ms;
    assert!(used.is_some());
    assert_eq!(cli.list().await.unwrap()[0].last_used_at_ms, used);

    // Revogada por outro processo: a próxima conferência recusa.
    cli.revoke("ci").await.unwrap();
    assert!(api.verify(&secret).await.unwrap().is_none());
    assert!(cli.get("ci").await.unwrap().revoked_at_ms.is_some());

    // Apagar a chave apaga o registro de uso.
    cli.delete("ci").await.unwrap();
    assert!(
        store
            .get(Collection::Meta, "api_key_used:ci")
            .await
            .unwrap()
            .is_none()
    );
}

/// Duas instâncias no mesmo banco (CLI e `pongated`): a chave criada numa
/// vale na outra, e revogar ou apagar vale no pedido seguinte.
#[tokio::test]
async fn other_process_changes_are_seen() {
    let shared = pongate_store::connect_shared("sqlite::memory:")
        .await
        .unwrap();
    let cli = ApiKeys::new(Box::new(shared.clone()));
    let daemon = ApiKeys::new(Box::new(shared));
    let (_, secret) = cli.create("ci", Scope::Run, None, None).await.unwrap();
    assert_eq!(daemon.verify(&secret).await.unwrap().unwrap().name, "ci");
    cli.revoke("ci").await.unwrap();
    assert!(daemon.verify(&secret).await.unwrap().is_none());
    cli.delete("ci").await.unwrap();
    assert!(daemon.verify(&secret).await.unwrap().is_none());
    // Chave falsa com prefixo plausível.
    assert!(daemon.verify("pgk_abcdefgh_xxx").await.unwrap().is_none());
}
