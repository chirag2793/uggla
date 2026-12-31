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
use uggla_agent::harness::acp::{
    AcpAuthMethod, AcpClient, AcpError, AcpSpawnSpec, Dialect, ModelChoice,
};
use uggla_agent::harness::confine::Confine;
#[cfg(target_os = "linux")]
use uggla_agent::harness::confine::{self, Confinement};
use uggla_agent::harness::{
    HarnessAdapter, HarnessDiscovery, HarnessManager, SignIn, discover_via_acp,
};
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

const DIR_ENV: &str = "UGGLA_TEST_TURN_DIR";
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
    if let Ok(dir) = std::env::var(DIR_ENV) {
        let starts = std::path::Path::new(&dir).join("starts");
        let mut file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(starts)
            .unwrap();
        file.write_all(b"x").unwrap();
    }
    if mode == "codex" {
        mock_codex(&mut next);
    } else if ["busy", "quota"].contains(&mode.as_str()) {
        mock_acp(&mode, &mut next);
    } else {
        mock_troubled(&mode, &mut next);
    }
}

/// How often the mock harness was started in `dir`.
fn starts(dir: &std::path::Path) -> usize {
    std::fs::read(dir.join("starts")).map_or(0, |s| s.len())
}

/// A long-running child, as a harness starts one for a shell command. `mark` makes its command
/// line one of a kind. It has a process group of its own, as `agy` gives each command.
fn start_child(mark: &str) {
    let mut command = std::process::Command::new("sleep");
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .arg(format!("120.{mark}"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::spawn(move || child.wait());
}

/// What a mock says about the prompt it was given: its text, and the pictures with it.
fn describe(params: &Value, model: &str) -> String {
    let blocks = params["prompt"].as_array().unwrap();
    let images: Vec<String> = blocks[1..]
        .iter()
        .map(|b| format!("{} {} {}", b["type"], b["mimeType"], b["data"]))
        .collect();
    format!("[{model}: {} {}]", blocks[0]["text"], images.join(";"))
}

/// The modes that need more than one start of the program to show anything.
fn mock_troubled(mode: &str, next: &mut dyn FnMut() -> Option<Value>) {
    let dir = std::path::PathBuf::from(std::env::var(DIR_ENV).unwrap());
    let first_start = starts(&dir) == 1;
    let mut model = "small".to_string();
    let mut prompts = 0;
    let options = |model: &str| {
        json!([
            { "id": "model", "category": "model", "type": "select", "currentValue": model,
              "options": [{ "value": "small", "name": "Small" }, { "value": "big", "name": "Big" }] },
            { "id": "thought_level", "category": "thought_level", "type": "select",
              "currentValue": "low", "options": [{ "value": "low" }, { "value": "high" }] },
        ])
    };
    while let Some(m) = next() {
        let id = m["id"].clone();
        match m["method"].as_str().unwrap_or("") {
            "initialize" => ok(
                &id,
                json!({ "protocolVersion": 1,
                        "agentCapabilities": { "promptCapabilities": { "image": true } } }),
            ),
            "session/new" => ok(
                &id,
                json!({ "sessionId": "s", "configOptions": options(&model) }),
            ),
            "session/set_config_option" => {
                if m["params"]["configId"] == "model" {
                    model = m["params"]["value"].as_str().unwrap().into();
                }
                ok(&id, json!({ "configOptions": options(&model) }));
            }
            "session/prompt" => {
                prompts += 1;
                match mode {
                    "crash" if first_start => {
                        #[cfg(target_os = "linux")]
                        start_child(&std::env::var("UGGLA_TEST_MARK").unwrap());
                        chunk("half a rep");
                        std::process::exit(1);
                    }
                    "crash-between" if first_start => {
                        chunk("fine");
                        ok(&id, json!({ "stopReason": "end_turn" }));
                        std::process::exit(1);
                    }
                    // Busy with a command. One ignores the stop, the other obeys it and leaves
                    // the command running.
                    "deaf" | "careless" if first_start => {
                        start_child(&std::env::var("UGGLA_TEST_MARK").unwrap());
                        chunk("working");
                        while let Some(m) = next() {
                            if m["method"] == "session/cancel" && mode == "careless" {
                                ok(&id, json!({ "stopReason": "cancelled" }));
                            }
                        }
                    }
                    "forbidden" => send(&json!({ "id": id, "error": { "code": 403,
                        "message": "PERMISSION_DENIED" } })),
                    "limited" => send(&json!({ "id": id, "error": { "code": -32603,
                        "message": "429 RESOURCE_EXHAUSTED" } })),
                    "retrying" => {
                        chunk("Let me look. ");
                        chunk("API error (attempt 1): RESOURCE_EXHAUSTED");
                        // Goes on trying for ever.
                        while next().is_some() {}
                    }
                    "usage" => {
                        let used = |n: u64, turn: Value| {
                            note(
                                "session/update",
                                json!({ "sessionId": "s", "update": {
                                "sessionUpdate": "usage_update", "used": n, "size": 1000,
                                "_meta": turn } }),
                            );
                        };
                        used(700, Value::Null);
                        if prompts == 1 {
                            for (i, o) in [(100, 5), (250, 12)] {
                                used(
                                    700,
                                    json!({ "antigravity": { "turnUsage":
                                    { "inputTokens": i, "outputTokens": o } } }),
                                );
                            }
                        }
                        chunk("ok");
                        ok(&id, json!({ "stopReason": "end_turn" }));
                    }
                    _ => {
                        chunk(&describe(&m["params"], &model));
                        ok(&id, json!({ "stopReason": "end_turn" }));
                    }
                }
            }
            _ => ok(&id, json!({})),
        }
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
    dir: Option<std::path::PathBuf>,
    /// Shut in, as the real programs are.
    confined: bool,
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
            env: [
                Some((MODE_ENV.into(), self.mode.into())),
                self.dir
                    .as_ref()
                    .map(|d| (DIR_ENV.into(), d.display().to_string())),
                self.dir
                    .as_ref()
                    .map(|d| ("UGGLA_TEST_MARK".into(), mark(d))),
            ]
            .into_iter()
            .flatten()
            .collect(),
            dialect: self.dialect,
            confine: self.confined.then(|| Confine {
                writable: self.dir.clone().into_iter().collect(),
                ..Confine::default()
            }),
            ..AcpSpawnSpec::default()
        })
    }
    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        discover_via_acp(self.spawn_spec(), timeout, "").await
    }
    fn can_choose_model(&self) -> bool {
        true
    }
    fn sign_in_method(&self, _: bool, _: &[AcpAuthMethod]) -> Result<String, String> {
        Ok("device".into())
    }
}

/// Digits that belong to one test's folder only.
fn mark(dir: &std::path::Path) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    dir.hash(&mut h);
    h.finish().to_string()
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

/// A manager as a server started in `dir` has it: a second one is that server started again.
fn manager_in(
    dir: &std::path::Path,
    mode: &'static str,
    dialect: Dialect,
    confined: bool,
) -> Arc<HarnessManager> {
    let mock = Mock {
        mode,
        dialect,
        dir: Some(dir.join("mock")),
        confined,
    };
    HarnessManager::kept_in(
        vec![Arc::new(mock)],
        TIMEOUT,
        TIMEOUT,
        Some(dir.join("harness.json")),
    )
}

struct App {
    dir: tempfile::TempDir,
    base: String,
    store: Arc<SqliteStore>,
    gov: Arc<GovernanceHandles>,
    session: Uuid,
    client: reqwest::Client,
}

async fn start(mode: &'static str, dialect: Dialect) -> App {
    start_as(mode, dialect, false).await
}

async fn start_as(mode: &'static str, dialect: Dialect, confined: bool) -> App {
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
    let work = dir.path().join("mock");
    std::fs::create_dir(&work).unwrap();
    gov.harnesses = manager_in(dir.path(), mode, dialect, confined);
    gov.harnesses.select("mock", false).await.unwrap();
    // The look at it that choosing it takes does not count.
    let _ = std::fs::remove_file(work.join("starts"));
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
        dir,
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

    fn starts(&self) -> usize {
        starts(&self.dir.path().join("mock"))
    }

    /// Why a run failed, as the chat shows it.
    async fn failure(&self, run: Uuid) -> String {
        self.until_state(run, RunState::Failed).await;
        let scope = self.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
        let steps = scope.steps().list_steps(run).await.unwrap();
        let step = steps.iter().find(|s| s.kind == "failed").unwrap();
        let sealed = step.result_enc.as_ref().unwrap();
        String::from_utf8(scope.unseal_interim(sealed).unwrap().to_vec()).unwrap()
    }

    async fn usage(&self) -> Vec<uggla_store::UsageRecord> {
        let scope = self.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
        let mut all = scope.usage().list_org(50).await.unwrap();
        all.sort_by_key(|u| u.created_at);
        all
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

/// The one card of a codex turn is for a command on the person's own computer.
#[tokio::test]
async fn a_command_on_their_computer_goes_ahead_only_when_the_person_said_so() {
    let app = start("codex", Dialect::Codex).await;
    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let bot = scope.bots().list(false).await.unwrap().remove(0).id;
    let url = format!("{}/v1/bots/{bot}/flight", app.base);
    let set = async |level: &str| {
        let put = app.client.put(&url).bearer_auth("tok");
        let sent = put.json(&json!({ "level": level })).send().await.unwrap();
        sent.status()
    };
    let got = app.client.get(&url).bearer_auth("tok").send().await;
    assert_eq!(
        got.unwrap().json::<Value>().await.unwrap(),
        json!({ "level": "glide" })
    );
    assert_eq!(set("fly").await, 422);
    let nobody = app.client.put(&url).json(&json!({ "level": "soar" }));
    assert_eq!(nobody.send().await.unwrap().status(), 401);

    for level in ["perch", "glide"] {
        assert!(set(level).await.is_success());
        let run = app.say("run the tests").await;
        app.until_state(run, RunState::SuspendedApproval).await;
        app.post(&format!("/v1/runs/{run}/cancel"), json!({})).await;
        app.until_state(run, RunState::Cancelled).await;
    }

    assert!(set("soar").await.is_success());
    let run = app.say("run the tests").await;
    // The mock waits for a second message before it ends its turn.
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if scope.runs().get(run).await.unwrap().unwrap().state == RunState::Running {
            break;
        }
    }
    assert_eq!(app.say("only the unit tests").await, run);
    app.until_state(run, RunState::Completed).await;
    assert!(scope.approvals().list_by_run(run).await.unwrap().is_empty());
    assert!(app.replies().await[0].contains("[accept;"));

    // A choice nobody can read means asking.
    let key = format!("flight:{bot}");
    let desktop = scope.desktop();
    desktop.set_app_setting(&key, json!("fly")).await.unwrap();
    let run = app.say("run the tests").await;
    app.until_state(run, RunState::SuspendedApproval).await;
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

#[tokio::test]
async fn a_harness_that_crashed_is_started_again_for_the_next_message() {
    let app = start("crash", Dialect::Acp).await;
    let run = app.say("my number is 41").await;
    let why = app.failure(run).await;
    assert!(why.contains("stopped unexpectedly"), "{why}");
    #[cfg(target_os = "linux")]
    assert!(!child_runs(&app), "the command it was running still runs");

    let run = app.say("what is my number?").await;
    app.until_state(run, RunState::Completed).await;
    let reply = app.replies().await.remove(0);
    let (earlier, new) = reply.split_once("new message:").unwrap();
    assert!(
        earlier.contains("my number is 41\\n(An error ended this."),
        "the new one is told what was said: {reply}"
    );
    assert!(
        new.contains("what is my number?") && !new.contains("41"),
        "{reply}"
    );
    assert_eq!(app.starts(), 2);
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn a_harness_that_ended_between_two_messages_costs_no_message() {
    let app = start("crash-between", Dialect::Acp).await;
    let run = app.say("one").await;
    app.until_state(run, RunState::Completed).await;
    let run = app.say("two").await;
    app.until_state(run, RunState::Completed).await;
    let reply = app.replies().await.remove(1);
    assert!(
        reply.contains("Person: one") && reply.contains("two"),
        "{reply}"
    );
    assert_eq!(app.starts(), 2);
    app.gov.harnesses.shutdown_all().await;
}

/// Whether the command a mock started for this test still runs, inside a sandbox or not.
#[cfg(target_os = "linux")]
fn child_runs(app: &App) -> bool {
    let wanted = format!("sleep\0120.{}\0", mark(&app.dir.path().join("mock")));
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|p| std::fs::read(p.path().join("cmdline")).ok())
        .any(|c| c == wanted.as_bytes())
}

/// Stop ends what the harness started, whether it obeys or not and shut in or not, and the next
/// message is answered.
#[cfg(target_os = "linux")]
async fn stop_ends_everything(mode: &'static str, confined: bool) {
    if confined && confine::planned(&Confine::default()) != Confinement::Bubblewrap {
        eprintln!("skipped: bwrap does not work here");
        return;
    }
    let app = start_as(mode, Dialect::Acp, confined).await;
    let run = app.say("run a long command").await;
    let until = async |want: bool| {
        for _ in 0..100 {
            if child_runs(&app) == want {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    };
    assert!(until(true).await, "the command started");
    app.post(&format!("/v1/runs/{run}/cancel"), json!({})).await;
    app.until_state(run, RunState::Cancelled).await;
    // Sent at once, while the old one may still be in its grace.
    let next = app.say("and now?").await;
    assert_ne!(next, run);
    app.until_state(next, RunState::Completed).await;
    assert!(until(false).await, "the command still runs");
    let reply = &app.replies().await[0];
    let (earlier, new) = reply.split_once("new message:").unwrap();
    assert!(new.contains("and now?") && !new.contains("a long command"));
    assert!(
        earlier.contains("a long command\\n(The person stopped this."),
        "{reply}"
    );
    assert_eq!(app.starts(), 2);
    app.gov.harnesses.shutdown_all().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_kills_a_harness_that_does_not_listen_and_its_command() {
    stop_ends_everything("deaf", false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_kills_a_shut_in_harness_that_does_not_listen_and_its_command() {
    stop_ends_everything("deaf", true).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_ends_the_command_a_harness_left_running() {
    stop_ends_everything("careless", false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_ends_the_command_a_shut_in_harness_left_running() {
    stop_ends_everything("careless", true).await;
}

/// Refused for now, by this server and by the same one started again, without a start.
async fn rests(app: &App, mode: &'static str) {
    let before = app.starts();
    let run = app.say("again").await;
    let why = app.failure(run).await;
    assert!(why.contains("can be used again in"), "{why}");
    let restarted = manager_in(app.dir.path(), mode, Dialect::Acp, false);
    let refused = restarted.session_for("c", "mock", None, None, None).await;
    let Err(AcpError::Resting { left, .. }) = refused else {
        panic!("a restart must not end the rest");
    };
    assert!(left <= Duration::from_secs(60) && left > Duration::from_secs(30));
    assert_eq!(app.starts(), before, "nothing was started");
}

#[tokio::test]
async fn a_refused_account_stops_the_harness_at_once_for_a_minute() {
    let app = start("forbidden", Dialect::Acp).await;
    let run = app.say("hi").await;
    let why = app.failure(run).await;
    assert!(why.contains("403"), "{why}");
    rests(&app, "forbidden").await;
}

#[tokio::test]
async fn a_second_rate_limit_without_an_end_stops_the_harness() {
    let app = start("limited", Dialect::Acp).await;
    let run = app.say("hi").await;
    let why = app.failure(run).await;
    assert!(
        !why.contains("can be used again in"),
        "once is no pattern: {why}"
    );
    let run = app.say("hi again").await;
    let why = app.failure(run).await;
    assert!(why.contains("429"), "{why}");
    assert_eq!(app.starts(), 1, "the first one did not cost the session");
    rests(&app, "limited").await;
}

#[tokio::test]
async fn a_harness_that_keeps_trying_a_failed_call_is_stopped_in_the_middle_of_it() {
    let app = start("retrying", Dialect::Acp).await;
    let begun = std::time::Instant::now();
    let run = app.say("hi").await;
    let why = app.failure(run).await;
    assert!(why.contains("API error (attempt 1)"), "{why}");
    assert!(begun.elapsed() < Duration::from_secs(10));
    rests(&app, "retrying").await;
}

#[tokio::test]
async fn what_a_turn_used_is_on_the_usage_page() {
    let app = start("usage", Dialect::Acp).await;
    for text in ["one", "two"] {
        let run = app.say(text).await;
        app.until_state(run, RunState::Completed).await;
    }
    let usage = app.usage().await;
    assert_eq!(usage.len(), 2);
    let first = &usage[0];
    assert_eq!(
        (first.input_tokens, first.output_tokens),
        (Some(250), Some(12))
    );
    assert_eq!(first.figure_kind, "provider_reported");
    assert_eq!(
        (first.provider.as_str(), first.model.as_str()),
        ("mock", "small (low)")
    );
    assert_eq!(first.cost_micro_eur, None);
    // No count for the turn: the filled context stands in for it, and is marked as a guess.
    assert_eq!(
        (usage[1].input_tokens, usage[1].output_tokens),
        (Some(700), None)
    );
    assert_eq!(usage[1].figure_kind, "estimated");
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn another_model_answers_the_same_chat_and_knows_what_was_said() {
    let app = start("models", Dialect::Acp).await;
    let run = app.say("my number is 41").await;
    app.until_state(run, RunState::Completed).await;
    let put = async |body: Value| {
        app.client
            .put(format!("{}/v1/settings/harnesses/mock/model", app.base))
            .bearer_auth("tok")
            .json(&body)
            .send()
            .await
            .unwrap()
    };
    assert_eq!(put(json!({ "model": "huge" })).await.status(), 400);
    assert_eq!(put(json!({ "effort": "wild" })).await.status(), 400);
    let res = put(json!({ "model": "big", "effort": "high" })).await;
    assert!(res.status().is_success());
    let view: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    let card = &view["harnesses"][0];
    assert_eq!(
        (&card["model"], &card["effort"]),
        (&json!("big"), &json!("high"))
    );
    assert_eq!(card["models"][1]["id"], "big");

    let run = app.say("what is my number?").await;
    app.until_state(run, RunState::Completed).await;
    let replies = app.replies().await;
    assert!(replies[0].starts_with("[small:"), "{replies:?}");
    assert!(
        replies[1].starts_with("[big:") && replies[1].contains("my number is 41"),
        "{replies:?}"
    );
    // The list and the choice are there before any session after a restart.
    let again = manager_in(app.dir.path(), "models", Dialect::Acp, false);
    let card = again.list(false).await.harnesses.remove(0);
    assert_eq!((card.model.as_deref(), card.models.len()), (Some("big"), 2));
    again
        .choose_model("mock", ModelChoice::default())
        .await
        .unwrap();
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn an_attached_picture_goes_with_the_message_and_not_with_the_next() {
    let app = start("pictures", Dialect::Acp).await;
    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let bot = scope
        .sessions()
        .get(app.session)
        .await
        .unwrap()
        .unwrap()
        .bot_id;
    let file = json!({ "filename": "dot.png", "content_base64": "aGVsbG8=" });
    app.post(&format!("/v1/bots/{bot}/files"), file).await;
    let run = app
        .say("what is this?\n[Attached file: dot.png]\n[Attached file: gone.png]")
        .await;
    app.until_state(run, RunState::Completed).await;
    let run = app.say("thanks").await;
    app.until_state(run, RunState::Completed).await;
    let replies = app.replies().await;
    assert_eq!(replies[0].matches("\"image\"").count(), 1, "{replies:?}");
    assert!(
        replies[0].contains("\"image\" \"image/png\" \"aGVsbG8=\""),
        "{replies:?}"
    );
    assert!(!replies[1].contains("image/png"), "{replies:?}");
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn a_device_sign_in_gives_the_person_the_page_and_the_code() {
    let mgr = HarnessManager::with_timeouts(
        vec![Arc::new(Mock {
            mode: "codex",
            dialect: Dialect::Codex,
            dir: None,
            confined: false,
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
