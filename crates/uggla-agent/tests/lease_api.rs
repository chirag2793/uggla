//! The control lease over the API: who may type into a bot's terminal, and when.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;
use uggla_agent::{AgentError, ToolExecutor, ToolOutput};
use uggla_core::{OrgResidency, SandboxId, SubjectId};
use uggla_llm::{FakeProvider, PriceTable, ToolCall, ToolDefinition};
use uggla_store::{BotRecord, BotState, OrgScope, SandboxRecord, SessionRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

struct NoTools;

#[async_trait]
impl ToolExecutor for NoTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _tool_name: &str) -> bool {
        true
    }
    async fn execute(&self, _call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Err(AgentError::ToolFailed("no tools here".into()))
    }
}

async fn setup_store(dir: &tempfile::TempDir, name: &str) -> Arc<SqliteStore> {
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join(name),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
            audit_kek: Some([0x32u8; 32]),
            max_connections: 8,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    store
        .ensure_org(uggla_core::LOCAL_ORG_ID, OrgResidency::Eu)
        .await
        .unwrap();
    store
}

async fn seed_sandbox(scope: &dyn OrgScope, owner: SubjectId) -> (Uuid, Uuid, SandboxId) {
    let now = Utc::now();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: uggla_core::LOCAL_ORG_ID,
            name: "lease-bot".into(),
            owner_subject: owner,
            config: json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let sandbox_id = SandboxId::new();
    scope
        .sandboxes()
        .upsert(SandboxRecord {
            id: sandbox_id,
            org_id: uggla_core::LOCAL_ORG_ID,
            bot_id,
            driver: "container".into(),
            state: "running".into(),
            host_ref: None,
            created_at: now,
        })
        .await
        .unwrap();
    let session_id = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: session_id,
            org_id: uggla_core::LOCAL_ORG_ID,
            bot_id,
            subject_id: owner,
            title: Some("lease session".into()),
            created_at: now,
        })
        .await
        .unwrap();
    (bot_id, session_id, sandbox_id)
}

#[tokio::test]
async fn rest_and_ws_stream_terminal_enforce_control_lease_handoff() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMsg;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use uggla_agent::{ApiState, AuthPrincipal, StaticTokenVerifier, WsHub, build_api_router};
    use uggla_core::Edition;
    use uggla_llm::ProviderKind;

    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let dir = tempfile::tempdir().unwrap();
    let store = setup_store(&dir, "stream_handoff.db").await;
    let scope = store.local_scope().await.unwrap();
    let human = SubjectId::new();
    let (_bot_id, _session_id, sandbox_id) = seed_sandbox(&*scope, human).await;

    let token = "stream-lease-token-1".to_string();
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        token.clone(),
        AuthPrincipal {
            org_id: uggla_core::LOCAL_ORG_ID,
            subject_id: human,
            residency: OrgResidency::Eu,
        },
    );

    let state = ApiState {
        store: store.clone(),
        edition: Edition::Local,
        provider: Arc::new(FakeProvider::new(None)),
        tools: Arc::new(NoTools),
        default_provider_kind: ProviderKind::Fake,
        price_table: PriceTable::embedded_v1(),
        auth: Arc::new(verifier),
        allowed_origins: vec!["https://app.uggla.local".into()],
        ws_hub: Arc::new(WsHub::new(32)),
        run_cancels: Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new())),
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_api_router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Terminal WS in ViewOnly mode rejects typing without lease
    let term_url = format!("ws://{addr}/v1/sandboxes/{}/terminal", sandbox_id.as_uuid());
    let mut term_req = term_url.as_str().into_client_request().unwrap();
    term_req
        .headers_mut()
        .insert("Origin", "https://app.uggla.local".parse().unwrap());
    term_req
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut term_ws, _) = tokio_tungstenite::connect_async(term_req).await.unwrap();
    term_ws
        .send(WsMsg::Text(
            json!({"type":"terminal_input","session_id":Uuid::new_v4(),"data":[108,115,10]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let denied = match term_ws.next().await.unwrap().unwrap() {
        WsMsg::Text(t) => serde_json::from_str::<serde_json::Value>(&t).unwrap(),
        other => panic!("expected error JSON, got {other:?}"),
    };
    assert_eq!(denied["type"], "error");

    // 2. Human acquires lease over REST -> control stream accepts input -> human releases -> input denied
    let client = reqwest::Client::new();
    let lease: uggla_store::ControlLeaseRecord = client
        .post(format!(
            "http://{addr}/v1/sandboxes/{}/lease",
            sandbox_id.as_uuid()
        ))
        .bearer_auth(&token)
        .json(&json!({"ttl_secs":60}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let ctrl_url = format!(
        "ws://{addr}/v1/sandboxes/{}/terminal?lease_id={}",
        sandbox_id.as_uuid(),
        lease.id
    );
    let mut ctrl_req = ctrl_url.as_str().into_client_request().unwrap();
    ctrl_req
        .headers_mut()
        .insert("Origin", "https://app.uggla.local".parse().unwrap());
    ctrl_req
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut ctrl_ws, _) = tokio_tungstenite::connect_async(ctrl_req).await.unwrap();

    ctrl_ws
        .send(WsMsg::Text(
            json!({"type":"terminal_input","session_id":Uuid::new_v4(),"data":[111,107,10]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let ok_msg = match ctrl_ws.next().await.unwrap().unwrap() {
        WsMsg::Text(t) => serde_json::from_str::<serde_json::Value>(&t).unwrap(),
        other => panic!("expected terminal_output, got {other:?}"),
    };
    // No sandbox is configured here, so input that passes the lease check reaches the
    // "no terminal" answer instead of the lease refusal.
    assert_eq!(ok_msg["message"], "no sandbox terminal is available");

    let del = client
        .delete(format!(
            "http://{addr}/v1/sandboxes/{}/lease?lease_id={}",
            sandbox_id.as_uuid(),
            lease.id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status().as_u16(), 204);

    // Subsequent typing on open WS is rejected once lease is released
    ctrl_ws
        .send(WsMsg::Text(
            json!({"type":"terminal_input","session_id":Uuid::new_v4(),"data":[120]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let post_release = match ctrl_ws.next().await.unwrap().unwrap() {
        WsMsg::Text(t) => serde_json::from_str::<serde_json::Value>(&t).unwrap(),
        other => panic!("expected error JSON, got {other:?}"),
    };
    assert_eq!(post_release["type"], "error");
}
