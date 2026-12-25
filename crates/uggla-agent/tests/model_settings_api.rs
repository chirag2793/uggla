//! Choosing the model provider and key from the web app, which is how an installed copy gets one.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use uggla_core::Edition;
use uggla_store::Store;
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use zeroize::Zeroizing;

struct Signed {
    base: String,
    http: reqwest::Client,
    cookie: String,
    csrf: String,
}

async fn start(dir: &Path) -> Signed {
    uggla_agent::runtime::install_crypto_provider();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.join("m.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x71u8; 32])),
            audit_kek: Some([0x72u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    // The server creates the local organisation at startup.
    store.local_scope().await.unwrap();
    let mut keys = uggla_agent::runtime::local_keys(Zeroizing::new([0x73u8; 32])).unwrap();
    // The owner made their account on an earlier start.
    let credentials = dir.join("m.credentials.json");
    let owner = uggla_agent::credentials::CredentialStore::open(Some(credentials.clone())).unwrap();
    if !owner.account_exists().await {
        owner
            .create_owner("admin", "a-much-longer-secret")
            .await
            .unwrap();
    }
    keys.credentials_file = Some(credentials);
    keys.model_file = Some(dir.join("m.model.json"));
    let app = uggla_agent::build_runtime_router(store, Edition::Local, keys)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let base = format!("http://{addr}");
    let http = reqwest::Client::new();
    let res = http
        .post(format!("{base}/auth/password/login"))
        .json(&json!({"username": "admin", "password": "a-much-longer-secret"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let cookie = res
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let body: Value = res.json().await.unwrap();
    let csrf = body["csrf_token"].as_str().unwrap().to_string();
    Signed {
        base,
        http,
        cookie,
        csrf,
    }
}

impl Signed {
    async fn get(&self) -> Value {
        self.http
            .get(format!("{}/v1/settings/model", self.base))
            .header("cookie", &self.cookie)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn put(&self, body: Value) -> reqwest::Response {
        self.http
            .put(format!("{}/v1/settings/model", self.base))
            .header("cookie", &self.cookie)
            .header("x-csrf-token", &self.csrf)
            .json(&body)
            .send()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_key_chosen_in_the_app_is_kept_sealed_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let s = start(dir.path()).await;

    let before = s.get().await;
    assert_eq!(before["source"], "none");
    assert_eq!(before["has_key"], false);

    assert_eq!(
        s.put(json!({"provider": "nonsense", "api_key": "k"}))
            .await
            .status(),
        400
    );
    assert_eq!(s.put(json!({"provider": "anthropic"})).await.status(), 400);
    assert_eq!(
        s.put(json!({"provider": "openai-compat", "base_url": "ftp://x", "api_key": "k"}))
            .await
            .status(),
        400
    );

    let saved = s
        .put(json!({
            "provider": "openai-compat",
            "base_url": "http://127.0.0.1:9",
            "api_key": "sk-test-secret-1234"
        }))
        .await;
    let status = saved.status();
    assert_eq!(status, 200, "{:?}", saved.text().await);
    let body: Value = saved.json().await.unwrap();
    assert_eq!(body["settings"]["source"], "saved");
    assert_eq!(body["settings"]["key_hint"], "…1234");
    // Nothing is listening there, so the check says the provider did not accept it.
    assert_eq!(body["verified"], false);
    assert!(!body.to_string().contains("sk-test-secret"));

    let on_disk = std::fs::read_to_string(dir.path().join("m.model.json")).unwrap();
    assert!(!on_disk.contains("sk-test-secret"));

    // Changing only the address keeps the key.
    let again = s
        .put(json!({"provider": "openai-compat", "base_url": "http://127.0.0.1:10"}))
        .await;
    assert_eq!(again.status(), 200);
    let body: Value = again.json().await.unwrap();
    assert_eq!(body["settings"]["key_hint"], "…1234");

    let s2 = start(dir.path()).await;
    let after = s2.get().await;
    assert_eq!(after["source"], "saved");
    assert_eq!(after["provider"], "openai-compat");
    assert_eq!(after["key_hint"], "…1234");

    let cleared = s2
        .http
        .delete(format!("{}/v1/settings/model", s2.base))
        .header("cookie", &s2.cookie)
        .header("x-csrf-token", &s2.csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(cleared.status(), 200);
    assert_eq!(s2.get().await["source"], "none");
    assert!(!dir.path().join("m.model.json").exists());
}

#[tokio::test]
async fn an_owner_can_accept_and_withdraw_unverified_retention_for_an_eu_server() {
    let dir = tempfile::tempdir().unwrap();
    let s = start(dir.path()).await;
    let waiver = format!("{}/v1/settings/model/residency-waiver", s.base);
    let send = |method: reqwest::Method| {
        s.http
            .request(method, &waiver)
            .header("cookie", &s.cookie)
            .header("x-csrf-token", &s.csrf)
            .send()
    };

    // Nothing to accept before a provider is chosen.
    assert_eq!(send(reqwest::Method::PUT).await.unwrap().status(), 400);

    let saved = s
        .put(json!({"provider": "openai-compat", "base_url": "http://127.0.0.1:9", "api_key": "k"}))
        .await;
    assert_eq!(saved.status(), 200);
    let before = s.get().await;
    assert_eq!(before["residency"], "eu");
    assert!(before["residency_waiver_at"].is_null());

    let accepted = send(reqwest::Method::PUT).await.unwrap();
    assert_eq!(accepted.status(), 200);
    let body: Value = accepted.json().await.unwrap();
    assert!(body["residency_waiver_at"].is_string(), "{body}");

    // Kept in the database, so a restart does not block the bots again.
    let s2 = start(dir.path()).await;
    assert!(s2.get().await["residency_waiver_at"].is_string());

    let withdrawn = s2
        .http
        .delete(format!("{}/v1/settings/model/residency-waiver", s2.base))
        .header("cookie", &s2.cookie)
        .header("x-csrf-token", &s2.csrf)
        .send()
        .await
        .unwrap();
    let status = withdrawn.status();
    assert_eq!(status, 200, "{:?}", withdrawn.text().await);
    assert!(s2.get().await["residency_waiver_at"].is_null());
}

/// A local OpenAI-compatible server (llama.cpp, LM Studio, ...) that lists these models.
async fn fake_local_server(models: &'static [&'static str]) -> String {
    let app = axum::Router::new().route(
        "/v1/models",
        axum::routing::get(move || async move {
            axum::Json(json!({
                "object": "list",
                "data": models.iter().map(|id| json!({"id": id, "object": "model"})).collect::<Vec<_>>()
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}/v1")
}

impl Signed {
    async fn models(&self) -> Value {
        self.http
            .get(format!("{}/v1/models", self.base))
            .header("cookie", &self.cookie)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

fn ids(view: &Value) -> Vec<String> {
    view["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn the_model_list_follows_the_provider_chosen_in_the_app_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let s = start(dir.path()).await;
    let first = fake_local_server(&["qwen3-coder"]).await;
    let second = fake_local_server(&["llama-3.1", "mistral-small"]).await;

    let saved = s
        .put(json!({"provider": "openai-compat", "base_url": first}))
        .await;
    assert_eq!(saved.status(), 200);
    let view = s.models().await;
    assert_eq!(view["detected"], true);
    assert_eq!(ids(&view), ["qwen3-coder"]);
    assert_eq!(view["default_model"], "qwen3-coder");

    // Another server: the list changes straight away, without asking to detect again.
    let saved = s
        .put(json!({"provider": "openai-compat", "base_url": second}))
        .await;
    assert_eq!(saved.status(), 200);
    let view = s.models().await;
    assert_eq!(ids(&view), ["llama-3.1", "mistral-small"]);
    assert_eq!(view["default_model"], "llama-3.1");
}

#[tokio::test]
async fn more_keys_and_a_backup_are_kept_sealed_and_end_with_the_provider_they_fit() {
    let dir = tempfile::tempdir().unwrap();
    let s = start(dir.path()).await;
    let send = |method: reqwest::Method, path: String, body: Value| {
        s.http
            .request(method, format!("{}/v1/settings/model{path}", s.base))
            .header("cookie", &s.cookie)
            .header("x-csrf-token", &s.csrf)
            .json(&body)
            .send()
    };
    let post = reqwest::Method::POST;
    let refused = send(post.clone(), "/keys".into(), json!({"api_key": "k"}))
        .await
        .unwrap();
    assert_eq!(refused.status(), 400, "a provider comes first");
    let main = json!({
        "provider": "openai-compat",
        "base_url": "http://127.0.0.1:9",
        "api_key": "canary-first-1111",
    });
    assert_eq!(s.put(main).await.status(), 200);
    let extra = json!({"api_key": "canary-second-2222"});
    let added: Value = send(post.clone(), "/keys".into(), extra.clone())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let keys = added["settings"]["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 2, "{added}");
    assert_eq!(keys[1]["hint"], "…2222");
    assert_eq!(keys[1]["state"], "ready");
    let twice = send(post, "/keys".into(), extra).await.unwrap();
    assert_eq!(twice.status(), 400);
    let backup = json!({
        "provider": "openai-compat",
        "base_url": "http://127.0.0.1:9",
        "model": "other-model",
        "api_key": "canary-backup-3333",
    });
    let res = send(reqwest::Method::PUT, "/backup".into(), backup)
        .await
        .unwrap();
    assert_eq!(res.status(), 200);

    let file = std::fs::read_to_string(dir.path().join("m.model.json")).unwrap();
    let after = start(dir.path()).await.get().await;
    for text in [file, after.to_string()] {
        assert!(!text.contains("canary"), "a key is readable: {text}");
    }
    assert_eq!(after["keys"].as_array().unwrap().len(), 2);
    assert_eq!(after["backup"]["model"], "other-model");
    assert_eq!(after["backup"]["key_hint"], "…3333");

    // Another address is another server: its keys go, the backup stays.
    let moved = json!({"provider": "openai-compat", "base_url": "http://127.0.0.1:10"});
    assert_eq!(s.put(moved).await.status(), 200);
    let now = s.get().await;
    assert_eq!(now["keys"].as_array().unwrap().len(), 1);
    assert_eq!(now["backup"]["model"], "other-model");
    let gone = send(reqwest::Method::DELETE, "/backup".into(), json!({}))
        .await
        .unwrap();
    assert_eq!(gone.json::<Value>().await.unwrap()["backup"], Value::Null);
}
