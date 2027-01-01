//! An Uggla whose chat is answered by a harness, through the real router.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uggla_agent::harness::HarnessManager;
use uggla_agent::{
    AgentError, ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor,
    ToolOutput, WsHub, build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{FakeProvider, PriceTable, ProviderKind, ToolCall, ToolDefinition};
use uggla_store::{BotRecord, BotState, MessageRole, RunState, SessionRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

struct NoTools;

#[async_trait]
impl ToolExecutor for NoTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _: &str) -> bool {
        false
    }
    async fn execute(&self, call: &ToolCall, _: &str) -> Result<ToolOutput, AgentError> {
        Err(AgentError::ToolFailed(call.name.clone()))
    }
}

pub struct App {
    _dir: tempfile::TempDir,
    pub base: String,
    pub store: Arc<SqliteStore>,
    pub gov: Arc<GovernanceHandles>,
    pub session: Uuid,
    pub client: reqwest::Client,
}

/// The real router with `harnesses`, where chat is answered by the harness `mock`.
pub async fn start_with(harnesses: Arc<HarnessManager>) -> App {
    start_using(harnesses, "mock").await
}

/// The same, answered by the harness `id`.
pub async fn start_using(harnesses: Arc<HarnessManager>, id: &str) -> App {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("turn.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x41u8; 32])),
            audit_kek: Some([0x42u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let org_id = uggla_core::LOCAL_ORG_ID;
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let subject = SubjectId::new();
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        "tok",
        AuthPrincipal {
            org_id,
            subject_id: subject,
            residency: OrgResidency::Eu,
        },
    );
    let mut gov = GovernanceHandles::new(true);
    gov.harnesses = harnesses;
    gov.harnesses.select(id, false).await.unwrap();
    let gov = Arc::new(gov);
    let app = build_governed_api_router(
        ApiState {
            store: store.clone(),
            edition: Edition::Local,
            provider: Arc::new(FakeProvider::new(Some(ProviderZdrMetadata {
                region: Region::parse("eu-central-1"),
                zdr_status: ZdrStatus::PlatformManagedZdr,
            }))),
            tools: Arc::new(NoTools),
            default_provider_kind: ProviderKind::OpenAiCompat,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        Arc::clone(&gov),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let scope = store.scope(org_id).await.unwrap();
    let bot_id = Uuid::new_v4();
    let now = Utc::now();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "Pip".into(),
            owner_subject: subject,
            config: json!({ "model": "fake-eu" }),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let session = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: session,
            org_id,
            bot_id,
            subject_id: subject,
            title: None,
            created_at: now,
        })
        .await
        .unwrap();
    App {
        _dir: dir,
        base,
        store,
        gov,
        session,
        client: uggla_llm::adapters::tls13_http_client().unwrap(),
    }
}

impl App {
    pub async fn post(&self, path: &str, body: Value) -> Value {
        let res = self
            .client
            .post(format!("{}{path}", self.base))
            .bearer_auth("tok")
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = res.status();
        let text = res.text().await.unwrap();
        assert!(status.is_success(), "{path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    pub async fn say(&self, text: &str) -> Uuid {
        let sent = self
            .post(
                &format!("/v1/sessions/{}/messages", self.session),
                json!({ "content": text, "model": "fake-eu" }),
            )
            .await;
        sent["run_id"].as_str().unwrap().parse().unwrap()
    }

    pub async fn until_state(&self, run: Uuid, want: RunState) {
        let scope = self.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
        for _ in 0..400 {
            if scope.runs().get(run).await.unwrap().unwrap().state == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let now = scope.runs().get(run).await.unwrap().unwrap().state;
        panic!("the run is {now:?}, not {want:?}");
    }

    pub async fn replies(&self) -> Vec<String> {
        let scope = self.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
        scope
            .messages()
            .list_paginated(self.session, 0, 200)
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .map(|m| {
                String::from_utf8(scope.unseal_interim(&m.content_enc).unwrap().to_vec()).unwrap()
            })
            .collect()
    }

    pub async fn runs(&self) -> usize {
        let scope = self.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
        let runs = scope.runs().list_by_session(self.session).await.unwrap();
        runs.len()
    }
}
