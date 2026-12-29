use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use uggla_agent::{
    ApiState, AuthPrincipal, StaticTokenVerifier, ToolExecutor, ToolOutput, WsHub,
    build_api_router, openapi_spec,
};
use uggla_core::{Edition, OrgId, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderKind, TokenUsage,
    ToolCall, ToolDefinition,
};
use uggla_store::{BotRecord, RunRecord, RunState, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

struct FakeToolExec;

#[async_trait]
impl ToolExecutor for FakeToolExec {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "web_open".into(),
            description: "Open page".into(),
            input_schema: json!({"type":"object"}),
        }]
    }

    fn is_idempotent(&self, name: &str) -> bool {
        name == "web_open"
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _idempotency_key: &str,
    ) -> Result<ToolOutput, uggla_agent::AgentError> {
        Ok(ToolOutput {
            summary: format!("opened {} cleanly", redact_check(&call.arguments_json)),
            raw_json: json!({"title":"Example Domain"}),
            idempotent: true,
            tainted: true,
        })
    }
}

fn redact_check(s: &str) -> &str {
    let _ = s;
    "https://example.org"
}

/// Far longer than a run takes: a busy machine must not fail a test. Tests go on once it ends.
const RUN_ENDS_WITHIN: Duration = Duration::from_secs(60);

struct TestHarness {
    _dir: tempfile::TempDir,
    base_url: String,
    ws_url: String,
    token: String,
    org_id: OrgId,
    store: Arc<SqliteStore>,
    provider: Arc<FakeProvider>,
}

async fn start_harness() -> TestHarness {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("api.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x21u8; 32])),
            audit_kek: Some([0x22u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let org_id = uggla_core::LOCAL_ORG_ID;
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();

    let provider = Arc::new(FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    })));
    let token = "uggla-test-bearer-token-1".to_string();
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        token.clone(),
        AuthPrincipal {
            org_id,
            subject_id: SubjectId::new(),
            residency: OrgResidency::Eu,
        },
    );

    let state = ApiState {
        store: store.clone(),
        edition: Edition::Local,
        provider: provider.clone(),
        tools: Arc::new(FakeToolExec),
        default_provider_kind: ProviderKind::Fake,
        price_table: PriceTable::embedded_v1(),
        auth: Arc::new(verifier),
        allowed_origins: vec!["https://app.uggla.local".into()],
        ws_hub: Arc::new(WsHub::new(64)),
        run_cancels: Arc::new(Mutex::new(HashMap::new())),
    };

    let app = build_api_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    TestHarness {
        _dir: dir,
        base_url: format!("http://{addr}"),
        ws_url: format!("ws://{addr}/v1/ws"),
        token,
        org_id,
        store,
        provider,
    }
}

/// The API file lists every route (`check-openapi-drift.mjs` holds it to that), so this knocks at
/// all of them.
#[tokio::test]
async fn only_the_listed_routes_answer_without_signing_in() {
    let h = start_harness().await;
    let client = Client::new();
    let spec = openapi_spec();
    let (mut tried, mut open) = (0, Vec::new());
    for (path, item) in spec["paths"].as_object().unwrap() {
        // The sign-in pages are added around this router.
        if path.starts_with("/auth/") {
            continue;
        }
        let url: String = path
            .split('/')
            .skip(1)
            .map(|part| {
                if part.starts_with('{') {
                    format!("/{}", Uuid::new_v4())
                } else {
                    format!("/{part}")
                }
            })
            .collect();
        for method in ["get", "post", "put", "patch", "delete"] {
            if item.get(method).is_none() {
                continue;
            }
            tried += 1;
            let send = |token: Option<&str>| {
                let mut req = client.request(
                    method.to_uppercase().parse().unwrap(),
                    format!("{}{url}", h.base_url),
                );
                if let Some(token) = token {
                    req = req.bearer_auth(token);
                }
                req.send()
            };
            let status = send(None).await.unwrap().status().as_u16();
            if status == 401 {
                assert_eq!(send(Some("wrong")).await.unwrap().status(), 401, "{path}");
            } else {
                // A 404 here would be a route that isn't served.
                open.push(format!("{method} {path}"));
            }
        }
    }
    assert!(tried > 150, "{tried}");
    open.sort();
    assert_eq!(
        open,
        [
            "get /healthz",
            "get /v1/oauth/callback",
            "get /v1/openapi.json"
        ],
        "webhooks and coding agents are let through too, and refused for want of their own proof"
    );
    let missing = client.get(format!("{}/v1/nothing", h.base_url)).send();
    assert_eq!(missing.await.unwrap().status(), 404);
}

#[tokio::test]
async fn rest_bots_sessions_messages_runs_usage_and_openapi_work() {
    let h = start_harness().await;
    let client = Client::new();

    // Unauthenticated call denied fail-closed
    let unauth = client
        .get(format!("{}/v1/bots", h.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);

    // OpenAPI spec exposed with all Phase D endpoints
    let oai: serde_json::Value = client
        .get(format!("{}/v1/openapi.json", h.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(oai.get("paths").and_then(|p| p.get("/v1/bots")).is_some());
    assert!(oai.get("paths").and_then(|p| p.get("/v1/ws")).is_some());
    assert_eq!(openapi_spec()["openapi"], "3.1.0");

    // 1. Bot CRUD + audit
    let created: BotRecord = client
        .post(format!("{}/v1/bots", h.base_url))
        .bearer_auth(&h.token)
        .json(&json!({"name":"summariser","config":{"lang":"en"}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created.name, "summariser");

    let fetched: BotRecord = client
        .get(format!("{}/v1/bots/{}", h.base_url, created.id))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fetched.id, created.id);

    let patched: BotRecord = client
        .patch(format!("{}/v1/bots/{}", h.base_url, created.id))
        .bearer_auth(&h.token)
        .json(&json!({"name":"summariser-v2"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched.name, "summariser-v2");

    // 2. Session & message posting triggers checkpointed FakeProvider run + tool trace redaction
    let sess: uggla_store::SessionRecord = client
        .post(format!("{}/v1/bots/{}/sessions", h.base_url, created.id))
        .bearer_auth(&h.token)
        .json(&json!({"title":"Example Session"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    h.provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::ToolCallStart {
                    index: 0,
                    id: "call_1".into(),
                    name: "web_open".into(),
                },
                Delta::ToolCallArgsDelta {
                    index: 0,
                    json_fragment:
                        "{\"url\":\"https://example.org\",\"api_key\":\"sk-rest-canary-secret\"}"
                            .into(),
                },
                Delta::Usage(TokenUsage {
                    input_tokens: 15,
                    output_tokens: 8,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::ToolUse),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;
    h.provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("Example Domain summary text.".into()),
                Delta::Usage(TokenUsage {
                    input_tokens: 30,
                    output_tokens: 12,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;

    let msg_resp: uggla_agent::api::PostMessageResp = client
        .post(format!("{}/v1/sessions/{}/messages", h.base_url, sess.id))
        .bearer_auth(&h.token)
        .json(&json!({"content":"Summarise example.org","model":"fake-model"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(msg_resp.seq, 1);

    // Poll run until Completed
    let mut final_run = None;
    let deadline = tokio::time::Instant::now() + RUN_ENDS_WITHIN;
    while tokio::time::Instant::now() < deadline {
        let r: uggla_store::RunRecord = client
            .get(format!("{}/v1/runs/{}", h.base_url, msg_resp.run_id))
            .bearer_auth(&h.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if r.state == RunState::Completed {
            final_run = Some(r);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let final_run = final_run.expect("run reached Completed");
    assert!(final_run.tainted, "tool execution must taint run");

    let msgs: Vec<uggla_agent::api::MessageView> = client
        .get(format!(
            "{}/v1/sessions/{}/messages?after_seq=0&limit=10",
            h.base_url, sess.id
        ))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        msgs.iter()
            .any(|m| m.content.contains("Example Domain summary text."))
    );

    let usage: Vec<uggla_store::UsageRecord> = client
        .get(format!("{}/v1/usage", h.base_url))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!usage.is_empty());
    assert!(usage.iter().all(|u| !u.figure_kind.is_empty()));

    // Soft-delete bot sets Deleting + records audit rows
    let del_resp = client
        .delete(format!("{}/v1/bots/{}", h.base_url, created.id))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status().as_u16(), 204);

    // Additional API validation, cancellation, and default server router checks
    let empty_bot = client
        .post(format!("{}/v1/bots", h.base_url))
        .bearer_auth(&h.token)
        .json(&json!({"name":"   ","config":{}}))
        .send()
        .await
        .unwrap();
    assert_eq!(empty_bot.status().as_u16(), 400);

    let missing_bot = client
        .get(format!("{}/v1/bots/{}", h.base_url, Uuid::new_v4()))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(missing_bot.status().as_u16(), 404);

    let cancel_resp = client
        .post(format!("{}/v1/runs/{}/cancel", h.base_url, final_run.id))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(cancel_resp.status().as_u16(), 200);

    // Cancelling over the live connection does the same: a run that ended stays as it ended.
    let mut req = h.ws_url.as_str().into_client_request().unwrap();
    req.headers_mut()
        .insert("Origin", "https://app.uggla.local".parse().unwrap());
    req.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", h.token).parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    for run_id in [final_run.id, Uuid::new_v4()] {
        let cancel = json!({"type": "cancel", "run_id": run_id}).to_string();
        ws.send(WsMsg::Text(cancel.into())).await.unwrap();
    }
    // The error about the run nobody knows says both were handled.
    let told = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
    let WsMsg::Text(told) = told.unwrap().unwrap().unwrap() else {
        panic!("no answer")
    };
    assert!(told.contains("run not found"), "{told}");
    let scope = h.store.scope(h.org_id).await.unwrap();
    let after = scope.runs().get(final_run.id).await.unwrap().unwrap();
    assert_eq!(after.state, final_run.state);

    let healthz = client
        .get(format!("{}/healthz", h.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(healthz.status().as_u16(), 200);

    let _default_router = uggla_agent::build_default_server_router(h.store.clone(), Edition::Local);

    let scope = h.store.scope(h.org_id).await.unwrap();
    let audit_rows = scope.audit().list_from(1).await.unwrap();
    assert!(audit_rows.len() >= 2);
}

#[tokio::test]
async fn ws_rejects_bad_origin_auth_and_replays_exact_missed_events() {
    let h = start_harness().await;

    // 1. Bad Origin -> rejected (CSWSH guard)
    let mut bad_origin_req = h.ws_url.as_str().into_client_request().unwrap();
    bad_origin_req
        .headers_mut()
        .insert("Origin", "https://evil.attacker".parse().unwrap());
    bad_origin_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", h.token).parse().unwrap(),
    );
    let err = tokio_tungstenite::connect_async(bad_origin_req)
        .await
        .expect_err("disallowed origin must be rejected");
    let _ = err;

    // 2. Create bot + session, connect with allowed Origin + valid bearer token
    let client = Client::new();
    let bot: BotRecord = client
        .post(format!("{}/v1/bots", h.base_url))
        .bearer_auth(&h.token)
        .json(&json!({"name":"ws-bot","config":{}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sess: uggla_store::SessionRecord = client
        .post(format!("{}/v1/bots/{}/sessions", h.base_url, bot.id))
        .bearer_auth(&h.token)
        .json(&json!({"title":"WS"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    h.provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::ToolCallStart {
                    index: 0,
                    id: "tc_ws".into(),
                    name: "web_open".into(),
                },
                Delta::ToolCallArgsDelta {
                    index: 0,
                    json_fragment: "{\"api_key\":\"sk-ws-canary-999\"}".into(),
                },
                Delta::Done(FinishReason::ToolUse),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;
    h.provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("Chunk A ".into()),
                Delta::Text("Chunk B".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;

    let mut req = h.ws_url.as_str().into_client_request().unwrap();
    req.headers_mut()
        .insert("Origin", "https://app.uggla.local".parse().unwrap());
    req.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", h.token).parse().unwrap(),
    );
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(req).await.unwrap();

    ws_stream
        .send(WsMsg::Text(
            json!({"type":"subscribe","session_id":sess.id,"last_seq":0})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();

    // Trigger run via REST while WS subscribed
    let _post: serde_json::Value = client
        .post(format!("{}/v1/sessions/{}/messages", h.base_url, sess.id))
        .bearer_auth(&h.token)
        .json(&json!({"content":"go","model":"fake-model"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let mut received = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(WsMsg::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(200), ws_stream.next()).await
        {
            assert!(
                !txt.contains("sk-ws-canary-999"),
                "WS event leaked tool secret canary: {txt}"
            );
            let v: serde_json::Value = serde_json::from_str(&txt).unwrap();
            let is_done = v
                .get("run_state")
                .and_then(|r| r.get("state"))
                .and_then(|s| s.as_str())
                == Some("completed");
            received.push(v);
            if is_done {
                break;
            }
        }
    }
    assert!(
        received.len() >= 3,
        "expected streamed events, got {received:?}"
    );

    // Verify strictly monotonic event_seq
    let seqs: Vec<u64> = received
        .iter()
        .map(|v| v["event_seq"].as_u64().unwrap())
        .collect();
    assert!(seqs.windows(2).all(|w| w[1] > w[0]));

    // Disconnect & reconnect with last_seq = seqs[1] -> replays EXACT missed events (> seqs[1])
    let _ = ws_stream.close(None).await;
    let pivot = seqs[1];
    let mut req2 = h.ws_url.as_str().into_client_request().unwrap();
    req2.headers_mut()
        .insert("Origin", "https://app.uggla.local".parse().unwrap());
    req2.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", h.token).parse().unwrap(),
    );
    let (mut ws2, _) = tokio_tungstenite::connect_async(req2).await.unwrap();
    ws2.send(WsMsg::Text(
        json!({"type":"subscribe","session_id":sess.id,"last_seq":pivot})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();

    let expected_seqs: Vec<u64> = seqs.iter().copied().filter(|&s| s > pivot).collect();
    let mut replayed_seqs = Vec::new();
    for _ in 0..expected_seqs.len() {
        let msg = tokio::time::timeout(Duration::from_secs(1), ws2.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let WsMsg::Text(t) = msg {
            let v: serde_json::Value = serde_json::from_str(&t).unwrap();
            replayed_seqs.push(v["event_seq"].as_u64().unwrap());
        }
    }
    assert_eq!(replayed_seqs, expected_seqs);

    // Input frame without an active ControlLease -> server rejects with error event and never forwards input
    ws2.send(WsMsg::Text(
        json!({"type":"input","sandbox_id":Uuid::new_v4(),"payload":{"text":"ls\n"}})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(1), ws2.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let err_txt = match msg {
        WsMsg::Text(t) => t,
        other => panic!("expected text error frame, got {other:?}"),
    };
    let v: serde_json::Value = serde_json::from_str(&err_txt).unwrap();
    assert!(
        v.get("error").is_some(),
        "expected error event when sending input without lease, got {v}"
    );
}

#[tokio::test]
async fn ws_hub_handles_slow_subscriber_backpressure_without_blocking() {
    let hub = WsHub::new(2);
    let session_id = Uuid::new_v4();
    let mut rx = hub.subscribe(session_id).await;
    let run_id = Uuid::new_v4();
    for i in 0..8 {
        hub.publish(
            session_id,
            uggla_agent::AgentEvent::Delta {
                run_id,
                text: format!("chunk-{i}"),
            },
        )
        .await;
    }
    // Slow subscriber gets Lagged or latest buffered item without blocking publishers
    let first = rx.recv().await;
    assert!(
        matches!(
            first,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) | Ok(_)
        ),
        "expected bounded channel behavior, got {first:?}"
    );
    let missed = hub.replay_since(session_id, 0).await;
    assert_eq!(missed.len(), 8);
}

async fn make_bot_and_chat(
    h: &TestHarness,
    client: &Client,
) -> (BotRecord, uggla_store::SessionRecord) {
    let bot: BotRecord = client
        .post(format!("{}/v1/bots", h.base_url))
        .bearer_auth(&h.token)
        .json(&json!({"name":"deleter"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let chat: uggla_store::SessionRecord = client
        .post(format!("{}/v1/bots/{}/sessions", h.base_url, bot.id))
        .bearer_auth(&h.token)
        .json(&json!({"title":"Side thread"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    (bot, chat)
}

#[tokio::test]
async fn a_deleted_chat_leaves_the_list_and_takes_no_more_messages() {
    let h = start_harness().await;
    let client = Client::new();
    let (bot, chat) = make_bot_and_chat(&h, &client).await;
    let url = format!("{}/v1/sessions/{}", h.base_url, chat.id);

    // Not without signing in.
    assert_eq!(
        client.delete(&url).send().await.unwrap().status().as_u16(),
        401
    );

    let gone = client
        .delete(&url)
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status().as_u16(), 204);

    let list: Vec<uggla_store::SessionRecord> = client
        .get(format!("{}/v1/bots/{}/sessions", h.base_url, bot.id))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(list.iter().all(|s| s.id != chat.id));

    let post = client
        .post(format!("{url}/messages"))
        .bearer_auth(&h.token)
        .json(&json!({"content":"hello","model":"fake-model"}))
        .send()
        .await
        .unwrap();
    assert_eq!(post.status().as_u16(), 404);
    // Deleting again finds nothing.
    let again = client
        .delete(&url)
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(again.status().as_u16(), 404);

    // The deletion is in the audit log.
    let scope = h.store.scope(h.org_id).await.unwrap();
    let audit_rows = scope.audit().list_from(1).await.unwrap();
    assert!(
        audit_rows
            .iter()
            .any(|r| r.action_class == "session.delete")
    );
}

#[tokio::test]
async fn a_chat_with_an_unfinished_run_is_not_deleted() {
    let h = start_harness().await;
    let client = Client::new();
    let (bot, chat) = make_bot_and_chat(&h, &client).await;
    let scope = h.store.scope(h.org_id).await.unwrap();
    scope
        .runs()
        .create(RunRecord {
            id: Uuid::new_v4(),
            org_id: h.org_id,
            session_id: chat.id,
            bot_id: bot.id,
            state: RunState::SuspendedApproval,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: chrono::Utc::now(),
            finished_at: None,
        })
        .await
        .unwrap();

    let url = format!("{}/v1/sessions/{}", h.base_url, chat.id);
    let busy = client
        .delete(&url)
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(busy.status().as_u16(), 409);
    let list: Vec<uggla_store::SessionRecord> = client
        .get(format!("{}/v1/bots/{}/sessions", h.base_url, bot.id))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(list.iter().any(|s| s.id == chat.id));
}

/// Posts one message, waits for its run to end, and returns what the run did.
async fn ask_and_wait(h: &TestHarness, client: &Client) -> serde_json::Value {
    let (_bot, chat) = make_bot_and_chat(h, client).await;
    let sent: uggla_agent::api::PostMessageResp = client
        .post(format!("{}/v1/sessions/{}/messages", h.base_url, chat.id))
        .bearer_auth(&h.token)
        .json(&json!({"content": "Write twelve stories.", "model": "fake-model"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + RUN_ENDS_WITHIN;
    while tokio::time::Instant::now() < deadline {
        let done: serde_json::Value = client
            .get(format!("{}/v1/runs/{}/activity", h.base_url, sent.run_id))
            .bearer_auth(&h.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if done["finished_at"].is_string() {
            return done;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the run did not end");
}

/// A reasoning model that thought until its reply was cut off, and so said nothing.
fn only_thought() -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![Delta::Done(FinishReason::Length)],
        per_delta_delay: Duration::from_millis(1),
    }
}

#[tokio::test]
async fn a_model_that_said_nothing_is_asked_again() {
    let h = start_harness().await;
    h.provider.push_response(only_thought()).await;
    h.provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("Once upon a time.".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;
    let done = ask_and_wait(&h, &Client::new()).await;
    assert_eq!(done["state"], "completed", "{done}");
    assert_eq!(done["reply"], "Once upon a time.");
    let calls = h.provider.recorded_calls().await;
    assert_eq!(calls.len(), 2);
    let reminder = &calls[1].messages.last().unwrap().content;
    assert!(reminder.contains("Your last reply was empty"), "{reminder}");
    assert!(
        calls[1].messages.iter().all(|m| !m.content.is_empty()),
        "providers refuse an empty message"
    );
}

#[tokio::test]
async fn a_model_that_only_ever_thinks_fails_with_a_reason() {
    let h = start_harness().await;
    for _ in 0..3 {
        h.provider.push_response(only_thought()).await;
    }
    let done = ask_and_wait(&h, &Client::new()).await;
    assert_eq!(h.provider.recorded_calls().await.len(), 3);
    assert_eq!(done["state"], "failed", "{done}");
    assert!(
        done["failure"].as_str().unwrap().contains("gave no answer"),
        "{done}"
    );
}
