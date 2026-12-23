//! API REST: autenticação e escopos, cadastro, credenciais sem segredos,
//! scripts, execuções contra o SSH falso (com o nome da chave no
//! histórico), agendamentos e cobertura da especificação OpenAPI.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use pongate_api::AppState;
use pongate_auth::{ApiKeys, Scope};
use pongate_history::History;
use pongate_inventory::{Inventory, MasterKey, Vault};
use pongate_runner::{DeviceLocks, Services};
use pongate_schedule::Schedules;
use pongate_testkit::{FakeSshServer, SshServerOptions};
use serde_json::{Value, json};
use tower::ServiceExt;

struct Api {
    app: Router,
    admin: String,
    run: String,
    read: String,
    _dir: tempfile::TempDir,
}

async fn api() -> Api {
    api_with(None).await
}

/// `drivers` é o conteúdo de um driver em TOML numa pasta de drivers.
async fn api_with(drivers: Option<&str>) -> Api {
    let dir = tempfile::tempdir().unwrap();
    let drivers_dir = drivers.map(|text| {
        let path = dir.path().join("drivers");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("quebrado.toml"), text).unwrap();
        path
    });
    let url = dir.path().join("api.db").display().to_string();
    let keys = ApiKeys::connect(&url).await.unwrap();
    let (_, admin) = keys.create("ops", Scope::Admin, None, None).await.unwrap();
    let (_, run) = keys.create("ci", Scope::Run, None, None).await.unwrap();
    let (_, read) = keys
        .create("grafana", Scope::Read, None, None)
        .await
        .unwrap();
    let services = Services {
        inventory: Inventory::connect(&url).await.unwrap(),
        vault: Vault::new(&MasterKey::generate()),
        history: Some(History::connect(&url).await.unwrap()),
        schedules: Schedules::connect(&url).await.unwrap(),
        drivers_dir,
        // known_hosts do teste, para `accept-new` não tocar no do usuário.
        known_hosts: Some(dir.path().join("known_hosts")),
        adapters: Default::default(),
    };
    let scripts = dir.path().join("scripts");
    let state = AppState::new(Arc::new(services), keys, scripts, DeviceLocks::default());
    Api {
        app: pongate_api::router(state),
        admin,
        run,
        read,
        _dir: dir,
    }
}

impl Api {
    async fn call(
        &self,
        method: Method,
        path: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(key) = key {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        let request = match body {
            Some(body) => request
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => request.body(Body::empty()).unwrap(),
        };
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, value)
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.call(Method::GET, path, Some(&self.admin), None).await;
        assert_eq!(status, StatusCode::OK, "GET {path}: {body}");
        body
    }

    async fn admin(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(method, path, Some(&self.admin), Some(body)).await
    }
}

#[tokio::test]
async fn auth_and_scopes() {
    let api = api().await;
    // Sem chave: só health e openapi.
    let (status, body) = api.call(Method::GET, "/api/v1/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    let (status, body) = api
        .call(Method::GET, "/api/v1/openapi.json", None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["openapi"], "3.1.0");
    let (status, body) = api.call(Method::GET, "/api/v1/devices", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body["error"].as_str().unwrap().contains("API key"));
    let (status, _) = api
        .call(
            Method::GET,
            "/api/v1/devices",
            Some("pgk_abcdefgh_errada"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // X-API-Key também vale.
    let request = Request::builder()
        .uri("/api/v1/me")
        .header("x-api-key", &api.read)
        .body(Body::empty())
        .unwrap();
    let response = api.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let (_, me) = api
        .call(Method::GET, "/api/v1/me", Some(&api.run), None)
        .await;
    assert_eq!(me, json!({ "name": "ci", "scope": "run" }));
    // Sem adapters carregados, a lista vem vazia (escopo read basta).
    let (status, adapters) = api
        .call(Method::GET, "/api/v1/adapters", Some(&api.read), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(adapters, json!([]));

    // read não cadastra nem executa; run executa mas não cadastra.
    let group = json!({ "name": "core" });
    let (status, body) = api
        .call(
            Method::POST,
            "/api/v1/groups",
            Some(&api.read),
            Some(group.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _) = api
        .call(
            Method::POST,
            "/api/v1/groups",
            Some(&api.run),
            Some(group.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let run = json!({ "source": "<log>oi</log>", "devices": ["x"] });
    let (status, _) = api
        .call(Method::POST, "/api/v1/runs", Some(&api.read), Some(run))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = api
        .call(
            Method::POST,
            "/api/v1/groups",
            Some(&api.admin),
            Some(group),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);

    // Rota que não existe: 404 em JSON.
    let (status, body) = api
        .call(Method::GET, "/api/v1/nada", Some(&api.read), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].is_string());
}

#[tokio::test]
async fn inventory_crud_and_secrets_never_leave() {
    let api = api().await;
    let (status, body) = api
        .admin(
            Method::POST,
            "/api/v1/credentials",
            json!({ "name": "noc", "type": "password", "username": "admin",
                    "password": "s3nh4-secreta", "enable": "en4ble-secreto" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "noc");
    let (status, _) = api
        .admin(
            Method::PUT,
            "/api/v1/credentials/snmp-ro",
            json!({ "type": "snmp_community", "community": "c0mmunity-secreta" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = api
        .admin(
            Method::PUT,
            "/api/v1/credentials/noc",
            json!({ "type": "password", "username": "admin", "password": "outr4-senha" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = api
        .admin(
            Method::POST,
            "/api/v1/kinds",
            json!({ "name": "bng", "label": "BNG", "description": "Concentrador" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _) = api
        .admin(
            Method::POST,
            "/api/v1/groups",
            json!({ "name": "pops", "kind": "bng", "credential": "noc" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, body) = api
        .admin(
            Method::POST,
            "/api/v1/devices",
            json!({ "name": "bng-1", "host": "10.0.0.1", "platform": "cisco_ios",
                    "groups": ["pops"], "tags": ["sp"],
                    "protocol_credentials": { "snmp": "snmp-ro" } }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = api
        .admin(
            Method::POST,
            "/api/v1/devices",
            json!({ "name": "bng-1", "host": "10.0.0.1" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = api
        .admin(
            Method::POST,
            "/api/v1/devices",
            json!({ "name": "x", "host": "1.1.1.1", "groups": ["nao-existe"] }),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _) = api
        .admin(
            Method::PUT,
            "/api/v1/devices/sw-1",
            json!({ "host": "10.0.0.2", "kind": "switch" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, body) = api
        .admin(
            Method::PUT,
            "/api/v1/devices/sw-1",
            json!({ "name": "outro", "host": "10.0.0.2" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let device = api.get("/api/v1/devices/bng-1").await;
    assert_eq!(
        device["device"]["kind"], "bng",
        "inherited from the group: {device}"
    );
    assert_eq!(device["credential"], "noc");
    assert_eq!(
        device["protocol_credentials"]["snmp"]["credential"],
        "snmp-ro"
    );

    let all = api.get("/api/v1/devices").await;
    assert_eq!(all.as_array().unwrap().len(), 2);
    let bngs = api.get("/api/v1/devices?kind=bng").await;
    assert_eq!(bngs.as_array().unwrap().len(), 1);
    assert_eq!(bngs[0]["name"], "bng-1");
    assert_eq!(bngs[0]["effective_kind"], "bng");
    assert_eq!(
        api.get("/api/v1/devices?tag=sp&platform=cisco*")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        api.get("/api/v1/devices?group=nada")
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );

    let kinds = api.get("/api/v1/kinds").await;
    let bng = kinds
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["name"] == "bng")
        .unwrap();
    assert_eq!(bng["devices"], 1);
    assert_eq!(bng["source"]["type"], "custom");
    let olt = api.get("/api/v1/kinds/olt").await;
    assert_eq!(olt["source"]["type"], "builtin");
    let (status, _) = api
        .call(Method::DELETE, "/api/v1/kinds/olt", Some(&api.admin), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = api
        .call(Method::DELETE, "/api/v1/kinds/bng", Some(&api.admin), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "in use: {body}");

    let group = api.get("/api/v1/groups/pops").await;
    assert_eq!(group["members"], json!(["bng-1"]));
    assert_eq!(api.get("/api/v1/groups").await[0]["devices"], 1);

    // Nenhuma resposta tem segredo.
    let mut everything = String::new();
    for path in [
        "/api/v1/credentials",
        "/api/v1/credentials/noc",
        "/api/v1/credentials/snmp-ro",
        "/api/v1/devices",
        "/api/v1/devices/bng-1",
        "/api/v1/groups/pops",
    ] {
        everything.push_str(&api.get(path).await.to_string());
    }
    for secret in ["s3nh4", "en4ble", "c0mmunity", "outr4"] {
        assert!(
            !everything.contains(secret),
            "leaked {secret}: {everything}"
        );
    }
    assert!(everything.contains("snmp_community"));

    // Remoção respeita referências.
    let (status, _) = api
        .call(
            Method::DELETE,
            "/api/v1/credentials/noc",
            Some(&api.admin),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = api
        .call(
            Method::DELETE,
            "/api/v1/devices/bng-1",
            Some(&api.admin),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = api
        .call(Method::GET, "/api/v1/devices/bng-1", Some(&api.admin), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn scripts() {
    let api = api().await;
    assert!(
        api.get("/api/v1/scripts")
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let (status, body) = api
        .admin(
            Method::PUT,
            "/api/v1/scripts/backup",
            json!({ "source": "<ssh as=\"cfg\">show run</ssh>\n" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "backup.pg");
    let (status, _) = api
        .admin(
            Method::PUT,
            "/api/v1/scripts/backup.pg",
            json!({ "source": "<log>v2</log>" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = api
        .admin(
            Method::PUT,
            "/api/v1/scripts/ruim",
            json!({ "source": "<ssh>sem fim" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["problem"]["line"].is_number(), "{body}");
    for bad in ["..%2Fetc", ".oculto", "a%20b"] {
        let (status, _) = api
            .admin(
                Method::PUT,
                &format!("/api/v1/scripts/{bad}"),
                json!({ "source": "<log>x</log>" }),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let list = api.get("/api/v1/scripts").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["name"], "backup.pg");
    assert_eq!(
        api.get("/api/v1/scripts/backup").await["source"],
        "<log>v2</log>"
    );

    let (status, body) = api
        .call(
            Method::POST,
            "/api/v1/scripts/validate",
            Some(&api.read),
            Some(json!({ "source": "<log>a</log><log>b</log>" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "valid": true, "blocks": 2 }));
    let (_, body) = api
        .call(
            Method::POST,
            "/api/v1/scripts/validate",
            Some(&api.read),
            Some(json!({ "source": "<if>" })),
        )
        .await;
    assert_eq!(body["valid"], false);

    let (status, _) = api
        .call(
            Method::DELETE,
            "/api/v1/scripts/backup",
            Some(&api.admin),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = api
        .call(
            Method::GET,
            "/api/v1/scripts/backup",
            Some(&api.admin),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn lab(api: &Api, port: u16) {
    let (status, body) = api
        .admin(
            Method::POST,
            "/api/v1/credentials",
            json!({ "name": "noc", "type": "password", "username": "admin",
                    "password": "cisco", "enable": "enable123" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for (name, kind) in [
        ("olt-1", "olt"),
        ("olt-2", "olt"),
        ("olt-3", "olt"),
        ("sw-1", "switch"),
    ] {
        let (status, body) = api
            .admin(
                Method::POST,
                "/api/v1/devices",
                json!({ "name": name, "host": "127.0.0.1", "platform": "cisco_ios",
                        "kind": kind, "ports": { "ssh": port }, "credential": "noc" }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let (status, _) = api
        .admin(
            Method::PUT,
            "/api/v1/scripts/versao",
            json!({ "source": "<ssh as=\"v\">show version</ssh>\n<log>{{ device.name }} {{ who }}</log>\n" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn runs_record_the_key_in_history() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let api = api().await;
    lab(&api, server.port).await;

    // Esperando o fim: relatório completo.
    let (status, report) = api
        .call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.run),
            Some(json!({ "script": "versao", "targets": { "kinds": ["olt"] },
                         "vars": { "who": "api" }, "max_parallel": 2, "wait": true })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["total"], 3);
    assert_eq!(report["ok"], 3, "{report}");
    assert_eq!(report["max_parallel"], 2);

    let history = api.get("/api/v1/history?trigger=api").await;
    assert_eq!(history["total"], 3);
    let item = &history["items"][0];
    assert_eq!(item["trigger"], "api");
    assert_eq!(item["user"], "ci");
    assert_eq!(item["trigger_name"], "ci");
    assert_eq!(item["status"], "ok");
    assert_eq!(item["script"], "versao.pg");
    let id = item["id"].as_str().unwrap();
    let full = api.get(&format!("/api/v1/history/{id}")).await;
    assert_eq!(full["id"], id);
    assert!(full.to_string().contains("api"), "variable in log: {full}");
    assert!(!full.to_string().contains("enable123"));
    assert_eq!(api.get("/api/v1/history?device=sw-1").await["total"], 0);
    let (status, _) = api
        .call(
            Method::GET,
            "/api/v1/history?since=ontem",
            Some(&api.read),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Sem esperar: 202 e o andamento em /runs/{batch}. Script em texto
    // pede admin.
    let (status, started) = api
        .call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.admin),
            Some(json!({ "source": "<ssh>show version</ssh>", "devices": ["sw-1"] })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let batch = started["batch"].as_str().unwrap().to_owned();
    assert_eq!(started["by"], "ops");
    let mut finished = Value::Null;
    for _ in 0..100 {
        let run = api.get(&format!("/api/v1/runs/{batch}")).await;
        if run["status"] == "finished" {
            finished = run;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(finished["report"]["ok"], 1, "{finished}");
    assert_eq!(api.get("/api/v1/runs").await[0]["batch"], batch.as_str());

    // Pedidos inválidos.
    for body in [
        json!({ "devices": ["sw-1"] }),
        json!({ "script": "versao", "source": "<log/>", "devices": ["sw-1"] }),
        json!({ "script": "versao" }),
        json!({ "script": "versao", "targets": { "kinds": ["router"] } }),
        json!({ "script": "versao", "devices": ["sw-1"], "max_parallel": 0 }),
        json!({ "script": "versao", "devices": ["sw-1"], "host_key": "talvez" }),
        json!({ "source": "<ssh>sem fim", "devices": ["sw-1"] }),
        json!({ "script": "versao", "devices": ["sw-1"],
                "vars": { "t": 1 }, "secret_vars": { "t": 2 } }),
    ] {
        let (status, reply) = api
            .call(
                Method::POST,
                "/api/v1/runs",
                Some(&api.admin),
                Some(body.clone()),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {reply}");
    }
    // Escopo `run`: só scripts da pasta e sem `accept-any`.
    for body in [
        json!({ "source": "<log>oi</log>", "devices": ["sw-1"] }),
        json!({ "script": "versao", "devices": ["sw-1"], "host_key": "accept-any" }),
    ] {
        let (status, reply) = api
            .call(
                Method::POST,
                "/api/v1/runs",
                Some(&api.run),
                Some(body.clone()),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body} -> {reply}");
        assert!(
            reply["error"].as_str().unwrap().contains("admin"),
            "{reply}"
        );
    }
    let (status, _) = api
        .call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.run),
            Some(json!({ "script": "versao", "devices": ["nada"] })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn schedules() {
    let server = FakeSshServer::start(SshServerOptions::default())
        .await
        .unwrap();
    let api = api().await;
    lab(&api, server.port).await;
    let schedule = json!({
        "name": "coleta-olts", "script": "versao.pg", "cron": "0 3 * * *",
        "timezone": "America/Sao_Paulo", "targets": { "kinds": ["olt"] },
        "max_parallel": 2, "vars": { "who": "cron" }, "host_key": "accept-any"
    });
    let (status, body) = api
        .admin(Method::POST, "/api/v1/schedules", schedule.clone())
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["script"].as_str().unwrap().ends_with("versao.pg"));
    assert!(Path::new(body["script"].as_str().unwrap()).is_absolute());
    assert!(body["next_run"].is_string());
    let (status, _) = api.admin(Method::POST, "/api/v1/schedules", schedule).await;
    assert_eq!(status, StatusCode::CONFLICT);

    for (field, value) in [
        ("script", json!("/etc/passwd")),
        ("script", json!("nao-existe.pg")),
        ("cron", json!("todo dia")),
        ("targets", json!({ "kinds": ["nao-existe"] })),
    ] {
        let mut bad = json!({ "name": "ruim", "script": "versao", "cron": "0 3 * * *",
                              "targets": { "kinds": ["olt"] } });
        bad[field] = value;
        let (status, body) = api.admin(Method::POST, "/api/v1/schedules", bad).await;
        assert!(status.is_client_error(), "{field}: {status} {body}");
    }

    let one = api.get("/api/v1/schedules/coleta-olts").await;
    assert_eq!(one["devices"], json!(["olt-1", "olt-2", "olt-3"]));
    assert_eq!(one["upcoming"].as_array().unwrap().len(), 5);
    assert_eq!(
        api.get("/api/v1/schedules").await.as_array().unwrap().len(),
        1
    );

    // Disparo agora com a chave run: origem schedule, usuário = chave.
    let (status, report) = api
        .call(
            Method::POST,
            "/api/v1/schedules/coleta-olts/run?wait=true",
            Some(&api.run),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["ok"], 3, "{report}");
    let history = api.get("/api/v1/history?trigger=schedule").await;
    assert_eq!(history["total"], 3);
    assert_eq!(history["items"][0]["trigger_name"], "coleta-olts");
    assert_eq!(history["items"][0]["user"], "ci");
    let one = api.get("/api/v1/schedules/coleta-olts").await;
    assert_eq!(one["last_run"]["ok"], 3, "{one}");

    // Script em uso não sai; desligar e apagar.
    let (status, _) = api
        .call(
            Method::DELETE,
            "/api/v1/scripts/versao",
            Some(&api.admin),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, body) = api
        .admin(Method::PUT, "/api/v1/schedules/coleta-olts",
               json!({ "script": "versao", "cron": "0 4 * * *", "targets": { "kinds": ["olt"] }, "enabled": false }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("next_run").is_none());
    assert_eq!(
        body["last_run"]["ok"], 3,
        "PUT preserves the summary: {body}"
    );
    let (status, _) = api
        .call(
            Method::DELETE,
            "/api/v1/schedules/coleta-olts",
            Some(&api.admin),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// Toda rota da especificação existe no router (nunca 405 nem o 404 de
/// rota desconhecida) e responde JSON.
#[tokio::test]
async fn openapi_matches_router() {
    let api = api().await;
    let spec: Value = serde_json::from_str(pongate_api::OPENAPI).unwrap();
    assert_eq!(spec["info"]["version"], env!("CARGO_PKG_VERSION"));
    let paths = spec["paths"].as_object().unwrap();
    assert!(paths.len() >= 15);
    let mut checked = 0;
    for (path, methods) in paths {
        let concrete = path
            .replace("{name}", "nao-existe")
            .replace("{batch}", "nao-existe")
            .replace("{id}", "nao-existe");
        for method in methods.as_object().unwrap().keys() {
            let method: Method = method.to_uppercase().parse().unwrap();
            let body = matches!(method, Method::POST | Method::PUT).then(|| json!({}));
            let (status, reply) = api
                .call(
                    method.clone(),
                    &format!("/api/v1{concrete}"),
                    Some(&api.admin),
                    body,
                )
                .await;
            assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
            let unknown = reply["error"]
                .as_str()
                .is_some_and(|e| e.contains("route not found"));
            assert!(!unknown, "{method} {path} is missing from the router");
            assert!(
                status != StatusCode::INTERNAL_SERVER_ERROR,
                "{method} {path}: {reply}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 35, "{checked}");
}

/// Equipamento que não precisa de conexão (script sem blocos) e um script
/// que demora um pouco.
async fn slow_lab(api: &Api) {
    let (status, body) = api
        .admin(
            Method::POST,
            "/api/v1/credentials",
            json!({ "name": "noc", "type": "password", "username": "u", "password": "p" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for name in ["a-1", "a-2"] {
        let (status, body) = api
            .admin(
                Method::POST,
                "/api/v1/devices",
                json!({ "name": name, "host": "127.0.0.1", "platform": "cisco_ios",
                        "credential": "noc" }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
}

const SLOW: &str = "<log>início</log>\n<wait seconds=\"1\"/>\n<log>fim</log>\n";

/// Regressão: com `wait: true`, o cliente desistir (fechar a conexão) não
/// pode cortar a execução no meio.
#[tokio::test]
async fn client_giving_up_does_not_cut_the_run() {
    let api = api().await;
    slow_lab(&api).await;
    let gave_up = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        api.call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.admin),
            Some(json!({ "source": SLOW, "devices": ["a-1"], "wait": true })),
        ),
    )
    .await;
    assert!(
        gave_up.is_err(),
        "o pedido devia demorar mais que 200 ms: {gave_up:?}"
    );
    let mut history = Value::Null;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        history = api.get("/api/v1/history?trigger=api").await;
        if history["items"][0]["status"] == "ok" {
            break;
        }
    }
    assert_eq!(history["total"], 1, "{history}");
    assert_eq!(history["items"][0]["status"], "ok", "{history}");
    let runs = api.get("/api/v1/runs").await;
    assert_eq!(runs[0]["status"], "finished", "{runs}");
}

/// Regressão: `["*"]` em `devices` é curinga (a própria API sugere isso).
#[tokio::test]
async fn devices_accept_wildcards() {
    let api = api().await;
    slow_lab(&api).await;
    let (status, body) = api
        .call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.admin),
            Some(json!({ "source": "<log>oi</log>", "targets": {} })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"].as_str().unwrap().contains("[\"*\"]"),
        "{body}"
    );
    for devices in [json!(["*"]), json!(["a-*"]), json!(["a-1", "a-*"])] {
        let (status, report) = api
            .call(
                Method::POST,
                "/api/v1/runs",
                Some(&api.admin),
                Some(json!({ "source": "<log>oi</log>", "devices": devices, "wait": true })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{devices} -> {report}");
        assert_eq!(report["total"], 2, "{devices} -> {report}");
    }
    let (status, _) = api
        .call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.admin),
            Some(json!({ "source": "<log>oi</log>", "devices": ["b-*"] })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// Regressão: rodada que falha antes de começar não fica `running` para
/// sempre em `/runs`.
#[tokio::test]
async fn failed_runs_are_marked_finished() {
    let api = api_with(Some("isto não é toml [")).await;
    slow_lab(&api).await;
    let (status, _) = api
        .call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.admin),
            Some(json!({ "source": "<log>oi</log>", "devices": ["a-1"], "wait": true })),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let (status, started) = api
        .call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.admin),
            Some(json!({ "source": "<log>oi</log>", "devices": ["a-1"] })),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let batch = started["batch"].as_str().unwrap().to_owned();
    let mut run = Value::Null;
    for _ in 0..50 {
        run = api.get(&format!("/api/v1/runs/{batch}")).await;
        if run["status"] == "finished" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(run["status"], "finished", "{run}");
    assert!(run["error"].is_string(), "{run}");
    let runs = api.get("/api/v1/runs").await;
    assert!(
        runs.as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "finished"),
        "{runs}"
    );
}

/// Variáveis secretas da API vão para o script, mas o histórico mostra
/// `***` (no valor, nos comandos e nas mensagens).
#[tokio::test]
async fn secret_vars_are_masked_in_history() {
    let api = api().await;
    slow_lab(&api).await;
    let (status, report) = api
        .call(
            Method::POST,
            "/api/v1/runs",
            Some(&api.admin),
            Some(
                json!({ "source": "<log>token={{ token }} vlan={{ vlan }}</log>",
                         "devices": ["a-1"], "vars": { "vlan": 120 },
                         "secret_vars": { "token": "t0k3n-s3cr3t0" }, "wait": true }),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["ok"], 1, "{report}");
    let history = api.get("/api/v1/history?trigger=api").await;
    let id = history["items"][0]["id"].as_str().unwrap();
    let full = api.get(&format!("/api/v1/history/{id}")).await;
    let text = full.to_string();
    assert!(!text.contains("t0k3n-s3cr3t0"), "{text}");
    assert!(text.contains("token=*** vlan=120"), "{text}");
    assert_eq!(full["input_vars"]["token"], "***");
    assert_eq!(full["secret_vars"], json!(["token"]));
}
