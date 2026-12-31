//! A whole chat turn answered by a harness, through the real router: Codex's own protocol, a
//! message sent in the middle of a turn, and a quota that comes back.
//!
//! The mock harness is this same test binary, started again (see `tests/harness_acp.rs`).
//!
//! `real_*` start the installed programs, shut in as in production, when
//! `UGGLA_TEST_REAL_HARNESS=1` is set. They use a made-up key and stop before a model is called.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uggla_agent::harness::acp::{AcpAuthMethod, AcpClient, AcpError, AcpSpawnSpec, Dialect};
use uggla_agent::harness::{
    HarnessAdapter, HarnessDiscovery, HarnessManager, SignIn, discover_via_acp,
};
use uggla_agent::{
    AgentError, ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor,
    ToolOutput, WsHub, build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{FakeProvider, PriceTable, ProviderKind, ToolCall, ToolDefinition};
use uggla_store::{
    BackgroundTaskRecord, BotRecord, BotState, MessageRole, RunRecord, RunState, SessionRecord,
    Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

const MODE_ENV: &str = "UGGLA_TEST_TURN_MOCK";
const ENTRY: &str = "mock_harness_entry";
const TIMEOUT: Duration = Duration::from_secs(20);

fn send(v: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn ok(id: &Value, result: Value) {
    send(&json!({ "id": id, "result": result }));
}

fn chunk(text: &str) {
    send(
        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s",
        "update": { "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": text } } } }),
    );
}

/// Not a test of its own: does nothing unless the environment says to be the mock harness.
#[test]
fn mock_harness_entry() {
    let Ok(mode) = std::env::var(MODE_ENV) else {
        return;
    };
    println!();
    let mut lines = std::io::stdin().lock().lines();
    let mut next = move || -> Option<Value> {
        loop {
            if let Ok(v) = serde_json::from_str(&lines.next()?.ok()?) {
                return Some(v);
            }
        }
    };
    if mode == "codex" {
        mock_codex(&mut next);
    } else {
        mock_acp(&mode, &mut next);
    }
}

fn mock_acp(mode: &str, next: &mut dyn FnMut() -> Option<Value>) {
    let mut prompts = 0;
    while let Some(m) = next() {
        let id = m["id"].clone();
        match m["method"].as_str().unwrap_or("") {
            "initialize" => ok(&id, json!({ "protocolVersion": 1 })),
            "session/new" => ok(&id, json!({ "sessionId": "s" })),
            "session/prompt" => {
                prompts += 1;
                let text = m["params"]["prompt"][0]["text"].as_str().unwrap_or("");
                if prompts > 1 {
                    chunk(&format!("[again: {text}]"));
                    ok(&id, json!({ "stopReason": "end_turn" }));
                    continue;
                }
                chunk("started");
                if mode == "quota" {
                    send(&json!({ "id": id, "error": { "code": -32603,
                        "message": "Quota exceeded. Resets in 1s." } }));
                    continue;
                }
                // Busy until told to stop.
                while let Some(m) = next() {
                    if m["method"] == "session/cancel" {
                        break;
                    }
                }
                ok(&id, json!({ "stopReason": "cancelled" }));
            }
            _ => ok(&id, json!({})),
        }
    }
}

fn note(method: &str, params: Value) {
    send(&json!({ "method": method, "params": params }));
}

fn mock_codex(next: &mut dyn FnMut() -> Option<Value>) {
    while let Some(m) = next() {
        let id = m["id"].clone();
        let p = &m["params"];
        match m["method"].as_str().unwrap_or("") {
            "initialize" => ok(&id, json!({ "userAgent": "mock" })),
            "account/read" => ok(
                &id,
                json!({ "account": { "type": "apiKey" }, "requiresOpenaiAuth": true }),
            ),
            "account/login/start" => ok(
                &id,
                json!({ "type": "chatgptDeviceCode", "loginId": "l", "userCode": "AB-12",
                        "verificationUrl": "https://auth.example/device" }),
            ),
            "thread/start" => {
                let server = &p["config"]["mcp_servers"]["uggla"];
                let safe = p["approvalPolicy"] == "untrusted"
                    && p["sandbox"] == "workspace-write"
                    && server["http_headers"]["Authorization"]
                        .as_str()
                        .is_some_and(|a| a.starts_with("Bearer "));
                let policy = if safe { "untrusted" } else { "never" };
                ok(
                    &id,
                    json!({ "thread": { "id": "t" }, "model": "m", "approvalPolicy": policy,
                            "sandbox": { "type": "workspaceWrite" } }),
                );
            }
            "model/list" => ok(
                &id,
                json!({ "data": [{ "id": "m", "displayName": "Model M" }] }),
            ),
            "turn/start" => {
                ok(&id, json!({ "turn": { "id": "u" } }));
                note("turn/started", json!({ "turn": { "id": "u" } }));
                note("item/agentMessage/delta", json!({ "delta": "Looking. " }));
                note(
                    "item/started",
                    json!({ "item": { "type": "commandExecution", "id": "c1",
                                      "command": "make test" } }),
                );
                send(
                    &json!({ "id": 900, "method": "item/commandExecution/requestApproval",
                    "params": { "itemId": "c1", "command": "make test", "cwd": "/ws",
                                "reason": "to run the tests" } }),
                );
                let mut decision = String::new();
                let mut steered = String::new();
                while decision.is_empty() || steered.is_empty() {
                    let Some(m) = next() else { return };
                    if m["id"] == 900 && m.get("method").is_none() {
                        decision = m["result"]["decision"].as_str().unwrap_or("?").into();
                    } else if m["method"] == "turn/steer" {
                        steered = m["params"]["input"][0]["text"]
                            .as_str()
                            .unwrap_or("?")
                            .into();
                        ok(&m["id"], json!({ "turnId": "u" }));
                    }
                }
                note(
                    "item/completed",
                    json!({ "item": { "type": "commandExecution", "id": "c1",
                                      "status": "completed" } }),
                );
                note(
                    "item/agentMessage/delta",
                    json!({ "delta": format!("[{decision}; {steered}]") }),
                );
                note(
                    "turn/completed",
                    json!({ "turn": { "id": "u", "status": "completed" } }),
                );
            }
            _ => ok(&id, json!({})),
        }
    }
}

struct Mock {
    mode: &'static str,
    dialect: Dialect,
}

#[async_trait]
impl HarnessAdapter for Mock {
    fn id(&self) -> &'static str {
        "mock"
    }
    fn name(&self) -> &'static str {
        "Mocky"
    }
    fn install_command(&self) -> &'static str {
        ""
    }
    fn api_key_env_hint(&self) -> &'static str {
        ""
    }
    fn has_api_key(&self) -> bool {
        false
    }
    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        Ok(AcpSpawnSpec {
            program: std::env::current_exe().unwrap(),
            args: ["--exact", ENTRY, "--nocapture", "--test-threads=1"]
                .map(String::from)
                .to_vec(),
            env: vec![(MODE_ENV.into(), self.mode.into())],
            dialect: self.dialect,
            ..AcpSpawnSpec::default()
        })
    }
    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        discover_via_acp(self.spawn_spec(), timeout, "").await
    }
    fn sign_in_method(&self, _: bool, _: &[AcpAuthMethod]) -> Result<String, String> {
        Ok("device".into())
    }
}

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

struct App {
    _dir: tempfile::TempDir,
    base: String,
    store: Arc<SqliteStore>,
    gov: Arc<GovernanceHandles>,
    session: Uuid,
    client: reqwest::Client,
}

async fn start(mode: &'static str, dialect: Dialect) -> App {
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
    gov.harnesses =
        HarnessManager::with_timeouts(vec![Arc::new(Mock { mode, dialect })], TIMEOUT, TIMEOUT);
    gov.harnesses.select("mock", false).await.unwrap();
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
    async fn post(&self, path: &str, body: Value) -> Value {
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

    async fn say(&self, text: &str) -> Uuid {
        let sent = self
            .post(
                &format!("/v1/sessions/{}/messages", self.session),
                json!({ "content": text, "model": "fake-eu" }),
            )
            .await;
        sent["run_id"].as_str().unwrap().parse().unwrap()
    }

    async fn until_state(&self, run: Uuid, want: RunState) {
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

    async fn replies(&self) -> Vec<String> {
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

    async fn runs(&self) -> usize {
        let scope = self.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
        let runs = scope.runs().list_by_session(self.session).await.unwrap();
        runs.len()
    }
}

#[tokio::test]
async fn codex_asks_before_a_command_and_takes_a_message_in_the_middle_of_a_turn() {
    let app = start("codex", Dialect::Codex).await;
    let run = app.say("run the tests").await;
    app.until_state(run, RunState::SuspendedApproval).await;

    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let card = scope.approvals().list_by_run(run).await.unwrap().remove(0);
    let shown = app
        .client
        .get(format!("{}/v1/approvals/{}", app.base, card.id))
        .bearer_auth("tok")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        shown.contains("Mocky wants to") && shown.contains("make test"),
        "{shown}"
    );

    // Sent while the approval waits: it belongs to this run, not to one beside it.
    assert_eq!(app.say("only the unit tests").await, run);
    app.post(
        &format!("/v1/approvals/{}/decide", card.id),
        json!({ "approve": true, "scope": "once" }),
    )
    .await;
    app.until_state(run, RunState::Completed).await;
    assert_eq!(
        app.replies().await,
        ["Looking. [accept; only the unit tests]"]
    );
    // The message was read by this turn, so nothing follows it up.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(app.runs().await, 1);
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn a_harness_that_can_not_be_steered_is_stopped_and_told_in_the_same_run() {
    let app = start("busy", Dialect::Acp).await;
    let run = app.say("write a long story").await;
    app.until_state(run, RunState::Running).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(app.say("make it short").await, run);
    app.until_state(run, RunState::Completed).await;
    let replies = app.replies().await;
    assert_eq!(replies.len(), 1);
    assert!(
        replies[0].starts_with("started") && replies[0].contains("make it short]"),
        "{replies:?}"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(app.runs().await, 1);
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn a_turn_waits_for_a_quota_that_is_back_soon_and_carries_on() {
    let app = start("quota", Dialect::Acp).await;
    let run = app.say("count the files").await;
    app.until_state(run, RunState::Completed).await;
    let reply = app.replies().await.remove(0);
    assert!(reply.contains("out of quota"), "{reply}");
    // It had begun, so it is asked to carry on, not to start again.
    assert!(
        reply.contains("[again: Your quota is back.") && !reply.contains("count the files"),
        "{reply}"
    );
    app.gov.harnesses.shutdown_all().await;
}

/// The coding agent is the one that asked here, and was busy when the other bot answered.
#[tokio::test]
async fn a_harness_gets_its_turn_with_another_bots_result_once_it_is_free() {
    let app = start("quota", Dialect::Acp).await;
    let run = app.say("add it up").await;
    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let asked = scope.sessions().get(app.session).await.unwrap().unwrap();
    let now = Utc::now();
    let task_session = SessionRecord {
        id: Uuid::new_v4(),
        title: Some("Delegated: sum".into()),
        ..asked
    };
    scope.sessions().create(task_session.clone()).await.unwrap();
    scope
        .messages()
        .append(
            task_session.id,
            task_session.subject_id,
            MessageRole::Assistant,
            scope.seal_interim(b"399").unwrap(),
            "interim-v1",
            false,
        )
        .await
        .unwrap();
    let task_run = RunRecord {
        id: Uuid::new_v4(),
        session_id: task_session.id,
        state: RunState::Completed,
        finished_at: Some(now),
        ..scope.runs().get(run).await.unwrap().unwrap()
    };
    scope.runs().create(task_run.clone()).await.unwrap();
    scope
        .background_tasks()
        .insert(BackgroundTaskRecord {
            run_id: task_run.id,
            org_id: scope.org_id(),
            parent_session_id: app.session,
            parent_run_id: run,
            task_session_id: task_session.id,
            title_enc: scope.seal_interim(b"sum").unwrap(),
            created_at: now,
            reported_at: None,
        })
        .await
        .unwrap();
    // Listing the tasks reports the finished one, as the open chat does.
    let listed = app
        .client
        .get(format!("{}/v1/sessions/{}/tasks", app.base, app.session))
        .bearer_auth("tok")
        .send()
        .await
        .unwrap();
    assert!(listed.status().is_success());

    app.until_state(run, RunState::Completed).await;
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let replies = app.replies().await;
        if replies.iter().any(|r| {
            r.contains("[again: ") && r.contains("[Automatic: reply from Pip]") && r.contains("399")
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{replies:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(app.runs().await, 2);
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn a_device_sign_in_gives_the_person_the_page_and_the_code() {
    let mgr = HarnessManager::with_timeouts(
        vec![Arc::new(Mock {
            mode: "codex",
            dialect: Dialect::Codex,
        })],
        TIMEOUT,
        TIMEOUT,
    );
    let SignIn::Link(link) = mgr.begin_sign_in("mock", false).await.unwrap() else {
        panic!("the mock never finishes a sign-in");
    };
    assert_eq!(link.url, "https://auth.example/device");
    assert_eq!(link.code.as_deref(), Some("AB-12"));
}

fn real() -> bool {
    std::env::var("UGGLA_TEST_REAL_HARNESS").as_deref() == Ok("1")
}

/// Starts a real program as in production and opens a session with Uggla's server in it.
async fn open_real(adapter: &dyn HarnessAdapter) -> String {
    let spec = adapter.spawn_spec().expect("installed");
    assert!(spec.confine.is_some(), "never started unconfined");
    let client = AcpClient::spawn(&spec).await.unwrap();
    let init = client.initialize(Duration::from_secs(30)).await.unwrap();
    println!("{:?} {:?}", init.agent_name, init.agent_version);
    let workspace =
        std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".uggla/harness-workspace");
    let session = client
        .new_session_with(
            &workspace,
            Some("You are Pip."),
            Some(("http://127.0.0.1:9/v1/harness/mcp", "canary-token")),
            Duration::from_secs(90),
        )
        .await
        .unwrap();
    println!("{session:?}");
    client.shutdown().await;
    session.session_id
}

#[tokio::test]
async fn real_codex_opens_a_confined_thread() {
    if !real() {
        return;
    }
    let id = open_real(&uggla_agent::harness::codex::CodexAdapter::new(None)).await;
    assert!(!id.is_empty());
}

#[tokio::test]
async fn real_claude_code_opens_a_confined_session() {
    if !real() {
        return;
    }
    let adapter = uggla_agent::harness::claude_code::ClaudeCodeAdapter::new(None, None);
    assert!(!open_real(&adapter).await.is_empty());
}
