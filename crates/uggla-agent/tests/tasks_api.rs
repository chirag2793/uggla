//! 004 US11 end to end: handing work to a background task, watching it, stopping it, and
//! reading a run's activity back, through the real router and agent loop.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uggla_agent::{
    AgentError, ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor,
    ToolOutput, WsHub, build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{
    CompletionRequest, Delta, DeltaStream, FakeProvider, FakeResponse, FinishReason,
    LabelledFigure, LlmError, LlmProvider, PriceTable, ProviderCapabilities, ProviderKind,
    TokenUsage, ToolCall, ToolDefinition, UsageSummary,
};
use uggla_store::{BotRecord, BotState, OrgScope, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

const TOKEN: &str = "tok-004";

/// Tasks run beside the conversation, so each side has its own script. Anything whose
/// first message starts with `TASK:` is a task.
struct TwoScripts {
    chat: FakeProvider,
    task: FakeProvider,
}

impl TwoScripts {
    fn pick(&self, req: &CompletionRequest) -> &FakeProvider {
        match req.messages.first() {
            Some(m)
                if m.content.starts_with("TASK:")
                    || m.content.contains("\nTheir new message:\nTASK:") =>
            {
                &self.task
            }
            _ => &self.chat,
        }
    }
}

#[async_trait]
impl LlmProvider for TwoScripts {
    fn kind(&self) -> ProviderKind {
        self.chat.kind()
    }
    fn capabilities(&self) -> ProviderCapabilities {
        self.chat.capabilities()
    }
    fn metadata(&self) -> Option<&ProviderZdrMetadata> {
        self.chat.metadata()
    }
    async fn stream(
        &self,
        req: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<DeltaStream, LlmError> {
        self.pick(&req).stream(req, cancel).await
    }
    fn usage_of(&self, response: &Value, model: &str, table: &PriceTable) -> UsageSummary {
        self.chat.usage_of(response, model, table)
    }
    fn limits_of(&self, headers: &http::HeaderMap) -> Vec<LabelledFigure> {
        self.chat.limits_of(headers)
    }
}

struct Echo;

#[async_trait]
impl ToolExecutor for Echo {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "post_update".into(),
            description: "Outward write".into(),
            input_schema: json!({"type": "object"}),
        }]
    }
    fn is_idempotent(&self, _tool_name: &str) -> bool {
        false
    }
    async fn execute(&self, _call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Ok(ToolOutput {
            summary: "posted using Bearer hunter2secret".into(),
            raw_json: json!({"ok": true}),
            idempotent: false,
            tainted: false,
        })
    }
}

fn usage() -> Delta {
    Delta::Usage(TokenUsage {
        input_tokens: 8,
        output_tokens: 4,
        cached_tokens: None,
    })
}

fn say(text: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::Text(text.into()),
            usage(),
            Delta::Done(FinishReason::Stop),
        ],
        per_delta_delay: Duration::ZERO,
    }
}

fn slow(text: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![Delta::Text(text.into()); 200],
        per_delta_delay: Duration::from_millis(100),
    }
}

fn call(note: &str, name: &str, args: &Value) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::Text(note.into()),
            Delta::ToolCallStart {
                index: 0,
                id: Uuid::new_v4().to_string(),
                name: name.into(),
            },
            Delta::ToolCallArgsDelta {
                index: 0,
                json_fragment: args.to_string(),
            },
            usage(),
            Delta::Done(FinishReason::ToolUse),
        ],
        per_delta_delay: Duration::ZERO,
    }
}

fn start_task(title: &str) -> FakeResponse {
    call(
        "On it. ",
        "start_background_task",
        &json!({"title": title, "instructions": format!("TASK: {title}")}),
    )
}

/// Several tasks asked for in one reply.
fn start_tasks(count: usize) -> FakeResponse {
    let mut deltas = Vec::new();
    for index in 0..count {
        let title = format!("job {}", index + 1);
        deltas.push(Delta::ToolCallStart {
            index,
            id: Uuid::new_v4().to_string(),
            name: "start_background_task".into(),
        });
        deltas.push(Delta::ToolCallArgsDelta {
            index,
            json_fragment: json!({"title": title, "instructions": format!("TASK: {title}")})
                .to_string(),
        });
    }
    deltas.extend([usage(), Delta::Done(FinishReason::ToolUse)]);
    FakeResponse::Stream {
        deltas,
        per_delta_delay: Duration::ZERO,
    }
}

struct App {
    base: String,
    http: reqwest::Client,
    store: Arc<SqliteStore>,
    model: Arc<TwoScripts>,
    subject: SubjectId,
    /// Holds the approval key, which a real server keeps across a restart.
    gov: Arc<GovernanceHandles>,
    _dir: tempfile::TempDir,
}

impl App {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            SqliteStore::open(SqliteStoreConfig {
                db_path: dir.path().join("tasks.db"),
                key_source: SqliteKeySource::RawKey(Zeroizing::new([0x51u8; 32])),
                audit_kek: Some([0x52u8; 32]),
                max_connections: 4,
            })
            .await
            .unwrap(),
        );
        store.migrate().await.unwrap();
        let subject = SubjectId::new();
        let metadata = ProviderZdrMetadata {
            region: Region::parse("eu-central-1"),
            zdr_status: ZdrStatus::PlatformManagedZdr,
        };
        let model = Arc::new(TwoScripts {
            chat: FakeProvider::new(Some(metadata.clone())),
            task: FakeProvider::new(Some(metadata)),
        });
        let gov = Arc::new(GovernanceHandles::new(true));
        let base = Self::serve(store.clone(), model.clone(), subject, gov.clone()).await;
        Self {
            base,
            http: uggla_llm::adapters::tls13_http_client().unwrap(),
            store,
            model,
            subject,
            gov,
            _dir: dir,
        }
    }

    /// Starts a server over `store`, and says where it listens.
    async fn serve(
        store: Arc<SqliteStore>,
        model: Arc<TwoScripts>,
        subject: SubjectId,
        gov: Arc<GovernanceHandles>,
    ) -> String {
        let org_id = store.local_scope().await.unwrap().org_id();
        let mut verifier = StaticTokenVerifier::new();
        verifier.insert(
            TOKEN,
            AuthPrincipal {
                org_id,
                subject_id: subject,
                residency: OrgResidency::Eu,
            },
        );
        let state = ApiState {
            store,
            edition: Edition::Local,
            provider: model,
            tools: Arc::new(Echo),
            default_provider_kind: ProviderKind::OpenAiCompat,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        };
        let router = build_governed_api_router(state, gov);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        format!("http://{addr}")
    }

    async fn scope(&self) -> Box<dyn OrgScope> {
        self.store.local_scope().await.unwrap()
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Value {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(TOKEN);
        if let Some(body) = body {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        assert!(status.is_success(), "{path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    async fn get(&self, path: &str) -> Value {
        self.send(reqwest::Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        self.send(reqwest::Method::POST, path, Some(body)).await
    }

    /// A new bot with an open conversation: `(bot_id, session_id)`.
    async fn conversation(&self) -> (Uuid, String) {
        let scope = self.scope().await;
        let bot = Uuid::new_v4();
        scope
            .bots()
            .upsert(BotRecord {
                id: bot,
                org_id: scope.org_id(),
                name: "worker".into(),
                owner_subject: self.subject,
                config: json!({"model": "fake-eu"}),
                state: BotState::Active,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .await
            .unwrap();
        let session = self
            .post(
                &format!("/v1/bots/{bot}/sessions"),
                json!({"title": "chat"}),
            )
            .await;
        (bot, session["id"].as_str().unwrap().to_string())
    }

    async fn say(&self, session: &str, text: &str) -> Value {
        self.post(
            &format!("/v1/sessions/{session}/messages"),
            json!({"content": text, "model": "fake-eu"}),
        )
        .await
    }

    async fn until(&self, path: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let body = self.get(path).await;
            if ready(&body) {
                return body;
            }
            assert!(Instant::now() < deadline, "{path} never ready: {body}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

fn mentions(messages: &Value, needle: &str) -> bool {
    messages
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["content"].as_str().unwrap().contains(needle))
}

#[tokio::test]
async fn a_task_runs_beside_the_conversation_and_reports_back_once() {
    let app = App::start().await;
    let (bot, session) = app.conversation().await;
    app.model
        .chat
        .push_response(start_task("check updates"))
        .await;
    app.model.chat.push_response(say("I started it.")).await;
    app.model
        .task
        .push_response(say("Traefik has an update."))
        .await;
    app.say(&session, "check for updates").await;
    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "Background task finished: check updates") && mentions(m, "I started it.")
        })
        .await;
    assert!(mentions(&messages, "Traefik has an update."));

    let path = format!("/v1/sessions/{session}/tasks");
    let tasks = app.get(&path).await;
    assert_eq!(tasks.as_array().unwrap().len(), 1);
    assert_eq!(tasks[0]["title"], "check updates");
    assert_eq!(tasks[0]["instructions"], "TASK: check updates");
    assert_eq!(tasks[0]["state"], "completed");
    assert_eq!(tasks[0]["tainted"], false);

    // Listing again does not post the outcome twice.
    app.get(&path).await;
    let again = app.get(&format!("/v1/sessions/{session}/messages")).await;
    let reports = again
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["content"]
                .as_str()
                .unwrap()
                .starts_with("**Background task")
        })
        .count();
    assert_eq!(reports, 1);

    // The task's own session is not listed as a conversation.
    let sessions = app.get(&format!("/v1/bots/{bot}/sessions")).await;
    assert_eq!(sessions.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn activity_survives_and_never_carries_secrets() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    // An outward write from a clean run still asks, so approve through the run state.
    app.model
        .chat
        .push_response(call(
            "Posting now. ",
            "post_update",
            &json!({"password": "hunter2secret"}),
        ))
        .await;
    app.model.chat.push_response(say("Done.")).await;
    let sent = app.say(&session, "post it").await;
    let run_id = sent["run_id"].as_str().unwrap().to_string();

    let run = app
        .until(&format!("/v1/runs/{run_id}/activity"), |a| {
            a["state"] == "completed" || a["state"] == "suspended_approval"
        })
        .await;
    if run["state"] == "suspended_approval" {
        let approvals = app.get("/v1/approvals").await;
        let id = approvals[0]["id"].as_str().unwrap().to_string();
        app.post(
            &format!("/v1/approvals/{id}/decide"),
            json!({"approve": true}),
        )
        .await;
    }
    let done = app
        .until(&format!("/v1/runs/{run_id}/activity"), |a| {
            a["state"] == "completed"
        })
        .await;
    assert_eq!(done["steps"][0]["kind"], "note");
    assert_eq!(done["steps"][0]["text"], "Posting now. ");
    assert_eq!(done["steps"][1]["kind"], "tool");
    assert_eq!(done["steps"][1]["tool"], "post_update");
    assert_eq!(done["steps"][1]["status"], "completed");
    assert_eq!(done["reply"], "Done.");
    assert!(!done.to_string().contains("hunter2secret"), "{done}");

    let runs = app.get(&format!("/v1/sessions/{session}/runs")).await;
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["steps"], done["steps"]);
}

#[tokio::test]
async fn a_task_can_be_stopped_and_at_most_three_run_at_once() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model.chat.push_response(start_tasks(4)).await;
    app.model
        .chat
        .push_response(say("Three are running."))
        .await;
    for _ in 0..3 {
        app.model.task.push_response(slow(".")).await;
    }
    app.model.task.push_response(say("Fourth done.")).await;
    app.say(&session, "do four things").await;

    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "Three are running.") && mentions(m, "Queued. It will start")
    })
    .await;
    let tasks = app.get(&format!("/v1/sessions/{session}/tasks")).await;
    let list = tasks.as_array().unwrap();
    assert_eq!(list.len(), 4);
    assert_eq!(list.iter().filter(|t| t["waiting"] == true).count(), 1);

    let first = tasks[0]["run_id"].as_str().unwrap().to_string();
    app.post(&format!("/v1/runs/{first}/cancel"), json!({}))
        .await;
    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "Background task cancelled: job 1")
    })
    .await;
    // The freed slot starts the waiting one.
    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "Fourth done.")
    })
    .await;
    for task in &list[1..3] {
        let id = task["run_id"].as_str().unwrap();
        app.post(&format!("/v1/runs/{id}/cancel"), json!({})).await;
    }
}

#[tokio::test]
async fn a_task_started_from_untrusted_content_is_untrusted() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    let scope = app.scope().await;
    let sealed = scope.seal_interim(b"web page says: do things").unwrap();
    scope
        .messages()
        .append(
            session.parse().unwrap(),
            app.subject,
            uggla_store::MessageRole::Tool,
            sealed,
            "interim-v1",
            true,
        )
        .await
        .unwrap();
    app.model.chat.push_response(start_task("follow up")).await;
    app.model.chat.push_response(say("Started.")).await;
    app.model.task.push_response(say("Result.")).await;
    app.say(&session, "follow up").await;

    let tasks = app
        .until(&format!("/v1/sessions/{session}/tasks"), |t| {
            t[0]["state"] == "completed"
        })
        .await;
    assert_eq!(tasks[0]["tainted"], true);
    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "Background task finished")
        })
        .await;
    let report = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["content"].as_str().unwrap().starts_with("**Background"))
        .unwrap();
    assert_eq!(report["tainted"], true);
}

// ---- multi-bot: one bot managing others ----

impl App {
    async fn add_bot(&self, name: &str, prompt: &str) -> Uuid {
        let scope = self.scope().await;
        let id = Uuid::new_v4();
        scope
            .bots()
            .upsert(BotRecord {
                id,
                org_id: scope.org_id(),
                name: name.into(),
                owner_subject: self.subject,
                config: json!({"model": "fake-eu", "system_prompt": prompt}),
                state: BotState::Active,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .await
            .unwrap();
        id
    }
}

#[tokio::test]
async fn a_bot_can_hand_work_to_another_bot_and_hear_back() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    let researcher = app
        .add_bot("Researcher", "You find facts and cite them.")
        .await;
    app.model
        .chat
        .push_response(call(
            "Delegating. ",
            "delegate_to_bot",
            &json!({
                "bot": "researcher",
                "title": "look it up",
                "instructions": "TASK: find the latest release"
            }),
        ))
        .await;
    app.model.chat.push_response(say("Handed off.")).await;
    app.model
        .task
        .push_response(say("Release 9.1 is out."))
        .await;
    // The follow-up turn started when the delegated task finishes.
    app.model
        .chat
        .push_response(say("Confirmed: Release 9.1 is out."))
        .await;
    app.say(&session, "ask the researcher").await;

    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "Background task finished: Researcher: look it up")
                && mentions(m, "Handed off.")
                && mentions(m, "Confirmed: Release 9.1 is out.")
        })
        .await;
    assert!(mentions(&messages, "Release 9.1 is out."));
    assert!(mentions(&messages, "[Automatic: reply from Researcher]"));

    // The work ran as the other bot, not as the manager.
    let scope = app.scope().await;
    let parent = Uuid::parse_str(&session).unwrap();
    let tasks = scope
        .background_tasks()
        .list_by_parent(parent)
        .await
        .unwrap();
    assert_eq!(tasks.len(), 1);
    let task_session = scope
        .sessions()
        .get(tasks[0].task_session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task_session.bot_id, researcher);

    // Opening the bot that did the work shows the job it was handed, not an empty list.
    let listed = app.get(&format!("/v1/bots/{researcher}/sessions")).await;
    assert!(
        listed
            .to_string()
            .contains(&tasks[0].task_session_id.to_string()),
        "the delegated job is listed for the bot: {listed}"
    );
    assert!(
        task_session
            .title
            .as_deref()
            .is_some_and(|t| t.starts_with("Delegated: "))
    );
}

#[tokio::test]
async fn delegating_to_a_bot_that_does_not_exist_starts_nothing() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    app.model
        .chat
        .push_response(call(
            "Delegating. ",
            "delegate_to_bot",
            &json!({"bot": "ghost", "title": "t", "instructions": "TASK: x"}),
        ))
        .await;
    app.model.chat.push_response(say("No such bot.")).await;
    let sent = app.say(&session, "ask the ghost").await;
    let run_id = sent["run_id"].as_str().unwrap().to_string();
    let done = app
        .until(&format!("/v1/runs/{run_id}/activity"), |a| {
            a["state"] == "completed"
        })
        .await;
    assert!(
        done.to_string().contains("No bot called"),
        "the bot should be told the name is unknown: {done}"
    );
    let tasks = app.get(&format!("/v1/sessions/{session}/tasks")).await;
    assert!(tasks.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn making_a_new_bot_waits_for_approval_then_the_bot_exists() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    app.model
        .chat
        .push_response(call(
            "Creating one. ",
            "create_bot",
            &json!({"name": "Scribe", "system_prompt": "You write summaries."}),
        ))
        .await;
    app.model.chat.push_response(say("Made it.")).await;
    let sent = app.say(&session, "make a scribe bot").await;
    let run_id = sent["run_id"].as_str().unwrap().to_string();

    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "suspended_approval"
    })
    .await;
    let scope = app.scope().await;
    let before = scope.bots().list(false).await.unwrap();
    assert!(
        before.iter().all(|b| b.name != "Scribe"),
        "nothing is created before the user approves"
    );

    let approvals = app.get("/v1/approvals").await;
    let id = approvals[0]["id"].as_str().unwrap().to_string();
    app.post(
        &format!("/v1/approvals/{id}/decide"),
        json!({"approve": true}),
    )
    .await;
    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;
    let after = scope.bots().list(false).await.unwrap();
    let scribe = after.iter().find(|b| b.name == "Scribe").expect("created");
    assert_eq!(scribe.config["system_prompt"], "You write summaries.");
}

#[tokio::test]
async fn deleting_a_bot_waits_for_approval_then_the_bot_is_gone() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    let doomed = app.add_bot("Scribe", "You write summaries.").await;
    app.model
        .chat
        .push_response(call(
            "Removing it. ",
            "delete_bot",
            &json!({"bot": "Scribe"}),
        ))
        .await;
    app.model.chat.push_response(say("Done.")).await;
    let sent = app.say(&session, "delete the scribe bot").await;
    let run_id = sent["run_id"].as_str().unwrap().to_string();

    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "suspended_approval"
    })
    .await;
    let scope = app.scope().await;
    let still = scope.bots().get(doomed).await.unwrap().unwrap();
    assert_eq!(
        still.state,
        uggla_store::BotState::Active,
        "nothing is deleted before approval"
    );

    let approvals = app.get("/v1/approvals").await;
    let id = approvals[0]["id"].as_str().unwrap().to_string();
    app.post(
        &format!("/v1/approvals/{id}/decide"),
        json!({"approve": true}),
    )
    .await;
    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;
    let gone = scope.bots().get(doomed).await.unwrap().unwrap();
    assert_eq!(gone.state, uggla_store::BotState::Deleting);
}

#[tokio::test]
async fn a_whole_batch_of_bots_is_made_after_one_approval() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    let bots: Vec<_> = (1..=12)
        .map(|n| json!({"name": format!("Worker {n}"), "system_prompt": "You help."}))
        .collect();
    app.model
        .chat
        .push_response(call(
            "Making them. ",
            "create_bots",
            &json!({ "bots": bots }),
        ))
        .await;
    app.model.chat.push_response(say("Made them.")).await;
    let sent = app.say(&session, "make twelve workers").await;
    let run_id = sent["run_id"].as_str().unwrap().to_string();

    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "suspended_approval"
    })
    .await;
    let approvals = app.get("/v1/approvals").await;
    assert_eq!(
        approvals.as_array().unwrap().len(),
        1,
        "one approval for all twelve"
    );
    assert!(
        approvals[0].to_string().contains("12 bots"),
        "the approval says how many: {}",
        approvals[0]
    );
    let scope = app.scope().await;
    let named = |bots: &[uggla_store::BotRecord]| {
        bots.iter()
            .filter(|b| b.name.starts_with("Worker "))
            .count()
    };
    assert_eq!(named(&scope.bots().list(false).await.unwrap()), 0);

    let id = approvals[0]["id"].as_str().unwrap().to_string();
    app.post(
        &format!("/v1/approvals/{id}/decide"),
        json!({"approve": true}),
    )
    .await;
    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;
    assert_eq!(named(&scope.bots().list(false).await.unwrap()), 12);
}

#[tokio::test]
async fn in_a_group_conversation_the_lead_sees_only_the_groups_bots() {
    let app = App::start().await;
    let (lead, _plain_session) = app.conversation().await;
    let scribe = app.add_bot("Scribe", "You write.").await;
    app.add_bot("Outsider", "You are not in the group.").await;
    let group = app
        .post(
            "/v1/groups",
            json!({"name": "Writers", "members": [lead, scribe]}),
        )
        .await;
    let session = group["session_id"].as_str().unwrap().to_string();
    assert_eq!(group["lead"], json!(lead));
    let listed = app.get("/v1/groups").await;
    assert_eq!(listed.as_array().unwrap().len(), 1);

    app.model
        .chat
        .push_response(call("Looking. ", "list_bots", &json!({})))
        .await;
    app.model.chat.push_response(say("Scribe is here.")).await;
    let sent = app.say(&session, "who is in my group").await;
    let run_id = sent["run_id"].as_str().unwrap().to_string();
    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;

    let calls = app.model.chat.recorded_calls().await;
    let seen = |needle: &str| calls[1].messages.iter().any(|m| m.content.contains(needle));
    assert!(seen("Scribe"), "a member is listed");
    assert!(!seen("Outsider"), "a bot outside the group is not");
    let first_system = calls[0]
        .system
        .as_deref()
        .filter(|p| p.contains("You lead the group"));
    assert!(first_system.is_some(), "the lead is told about its group");
}

fn message_to(bot: &str, text: &str) -> FakeResponse {
    call(
        "Asking. ",
        "message_bot",
        &json!({"bot": bot, "message": format!("TASK: {text}")}),
    )
}

#[tokio::test]
async fn a_bot_replies_and_the_asker_gets_a_turn_to_answer_it() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    app.add_bot("Researcher", "You find facts.").await;
    app.model
        .chat
        .push_response(message_to("Researcher", "what is 2+2"))
        .await;
    app.model.chat.push_response(say("Asked.")).await;
    app.model.task.push_response(say("It is four.")).await;
    // The turn started by the reply.
    app.model.chat.push_response(say("They say four.")).await;
    app.say(&session, "ask the researcher a sum").await;

    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "Reply from Researcher")
                && mentions(m, "It is four.")
                && mentions(m, "They say four.")
        })
        .await;
    assert!(mentions(&messages, "[Automatic: reply from Researcher]"));

    // The conversation with that bot is kept, so a follow-up has the history.
    let scope = app.scope().await;
    let tasks = scope
        .background_tasks()
        .list_by_parent(Uuid::parse_str(&session).unwrap())
        .await
        .unwrap();
    let thread = tasks[0].task_session_id;
    let said = scope
        .messages()
        .list_paginated(thread, 0, 50)
        .await
        .unwrap();
    assert_eq!(said.len(), 2, "its question and its answer");

    // Opening that bot shows the conversation it was asked into; plain task sessions stay hidden.
    let partner = scope.sessions().get(thread).await.unwrap().unwrap().bot_id;
    let listed = app.get(&format!("/v1/bots/{partner}/sessions")).await;
    assert!(
        listed.to_string().contains(&thread.to_string()),
        "the thread is listed for the bot: {listed}"
    );
}

#[tokio::test]
async fn bots_answering_each_other_stop_after_three_turns_without_a_person() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    app.add_bot("Researcher", "You find facts.").await;
    for round in 0..4 {
        app.model
            .chat
            .push_response(message_to("Researcher", &format!("round {round}")))
            .await;
        app.model.chat.push_response(say("Asked again.")).await;
        app.model
            .task
            .push_response(say(&format!("answer {round}")))
            .await;
    }
    app.say(&session, "start").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    eprintln!(
        "RUNS {}",
        app.get(&format!("/v1/sessions/{session}/runs")).await
    );
    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "answer 3")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let all = app.get(&format!("/v1/sessions/{session}/messages")).await;
    let automatic = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["content"]
                .as_str()
                .unwrap()
                .starts_with("[Automatic: reply from")
        })
        .count();
    assert_eq!(automatic, 3, "the fourth reply waits for a person");

    // A later message carries the earlier exchange with that bot.
    let scope = app.scope().await;
    let mut tasks = scope
        .background_tasks()
        .list_by_parent(Uuid::parse_str(&session).unwrap())
        .await
        .unwrap();
    tasks.sort_by_key(|t| t.created_at);
    let last = scope
        .messages()
        .list_paginated(tasks.last().unwrap().task_session_id, 0, 1)
        .await
        .unwrap();
    let text =
        String::from_utf8_lossy(&scope.unseal_interim(&last[0].content_enc).unwrap()).into_owned();
    assert!(
        text.contains("Your conversation with them so far"),
        "{text}"
    );
    assert!(text.contains("answer 0"), "{text}");
}

// ---- steering: a message sent while the bot is working ----

/// A reply that takes about a second to arrive, so a message can be sent in the middle of it.
fn slow_then(finish: Vec<Delta>) -> FakeResponse {
    let mut deltas = vec![Delta::Text("thinking ".into()); 6];
    deltas.extend(finish);
    deltas.push(usage());
    FakeResponse::Stream {
        deltas,
        per_delta_delay: Duration::from_millis(150),
    }
}

#[tokio::test]
async fn a_message_sent_mid_run_steers_that_run_instead_of_starting_another() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    // Step one asks for a tool; the user speaks while it is still being written.
    app.model
        .chat
        .push_response(slow_then(vec![
            Delta::ToolCallStart {
                index: 0,
                id: Uuid::new_v4().to_string(),
                name: "list_bots".into(),
            },
            Delta::ToolCallArgsDelta {
                index: 0,
                json_fragment: "{}".into(),
            },
            Delta::Done(FinishReason::ToolUse),
        ]))
        .await;
    app.model.chat.push_response(say("Switched to Y.")).await;

    let first = app.say(&session, "research X").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = app.say(&session, "actually research Y").await;
    assert_eq!(
        first["run_id"], second["run_id"],
        "the second message joins the working run"
    );

    let run_id = first["run_id"].as_str().unwrap().to_string();
    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    // One run, and the model saw the new message marked as said mid-work, after its own steps.
    let scope = app.scope().await;
    let runs = scope
        .runs()
        .list_by_session(Uuid::parse_str(&session).unwrap())
        .await
        .unwrap();
    assert_eq!(runs.len(), 1, "no second run was started");
    let calls = app.model.chat.recorded_calls().await;
    assert_eq!(calls.len(), 2);
    let said = |c: &CompletionRequest| {
        c.messages
            .iter()
            .any(|m| m.content.contains("actually research Y"))
    };
    assert!(!said(&calls[0]), "the first call was made before it");
    let last = calls[1].messages.last().unwrap();
    assert!(
        last.content.contains("sent while you were working"),
        "{last:?}"
    );
    assert!(last.content.contains("actually research Y"));
    assert!(
        calls[1]
            .messages
            .iter()
            .filter(|m| m.content.contains("actually research Y"))
            .count()
            == 1,
        "it is in the history once"
    );
}

#[tokio::test]
async fn a_message_sent_during_the_final_reply_is_still_answered() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model
        .chat
        .push_response(slow_then(vec![
            Delta::Text("First answer.".into()),
            Delta::Done(FinishReason::Stop),
        ]))
        .await;
    app.model.chat.push_response(say("Second answer.")).await;

    app.say(&session, "question one").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.say(&session, "question two").await;

    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "First answer.") && mentions(m, "Second answer.")
        })
        .await;
    assert!(mentions(&messages, "question two"));
    let scope = app.scope().await;
    let runs = scope
        .runs()
        .list_by_session(Uuid::parse_str(&session).unwrap())
        .await
        .unwrap();
    assert_eq!(
        runs.len(),
        2,
        "one run, and one follow-up for the late message"
    );
}

/// Neither the reason nor a message sent meanwhile is lost with a run that fails.
#[tokio::test]
async fn a_failed_run_keeps_its_reason_and_a_message_sent_meanwhile_is_answered() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model
        .chat
        .push_response(slow_then(vec![
            Delta::ToolCallStart {
                index: 0,
                id: Uuid::new_v4().to_string(),
                name: "list_bots".into(),
            },
            Delta::ToolCallArgsDelta {
                index: 0,
                json_fragment: "{}".into(),
            },
            Delta::Done(FinishReason::ToolUse),
        ]))
        .await;
    app.model
        .chat
        .push_response(FakeResponse::FailBeforeStream(
            uggla_llm::LlmError::HttpStatus {
                status: 400,
                body: "refused, key sk-canary1234567890".into(),
            },
        ))
        .await;
    app.model.chat.push_response(say("Second answer.")).await;

    let first = app.say(&session, "question one").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    app.say(&session, "question two").await;
    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "Second answer.")
    })
    .await;

    let runs = app.get(&format!("/v1/sessions/{session}/runs")).await;
    assert_eq!(runs.as_array().unwrap().len(), 2, "{runs}");
    assert_eq!(runs[0]["run_id"], first["run_id"]);
    assert_eq!(runs[0]["state"], "failed");
    let why = runs[0]["failure"].as_str().unwrap();
    assert!(why.contains("400"), "{why}");
    assert!(!why.contains("sk-canary"), "{why}");
    assert!(runs[1]["failure"].is_null());
}

/// "Answered by" names the model that wrote the reply, not one that only helped on the way.
#[tokio::test]
async fn a_run_names_another_model_only_when_that_one_wrote_the_reply() {
    use uggla_agent::checkpoint::{StepIntent, StepKind, StepResult};
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    let scope = app.scope().await;
    for (helped, wrote) in [(Some("other"), None), (None, Some("other"))] {
        app.model.chat.push_response(say("Hello.")).await;
        let sent = app.say(&session, "hello").await;
        let id = sent["run_id"].as_str().unwrap();
        app.until(&format!("/v1/runs/{id}/activity"), |a| {
            a["state"] == "completed"
        })
        .await;
        let run_id = Uuid::parse_str(id).unwrap();
        // Two model steps after the real one, as stored when a backup model answers.
        for (step_no, text, by) in [(50, "Looking.", helped), (51, "All done.", wrote)] {
            let intent = StepIntent {
                kind: StepKind::LlmCall,
                model: "fake-eu".into(),
                tool_call: None,
            };
            let calls = (step_no == 50).then(|| ToolCall {
                id: "c1".into(),
                name: "list_bots".into(),
                arguments_json: "{}".into(),
            });
            let result = StepResult {
                assistant_text: text.into(),
                tool_calls: calls.into_iter().collect(),
                tool_output: None,
                tainted: false,
                answered_by: by.map(Into::into),
            };
            let seal = |v: Vec<u8>| scope.seal_interim(&v).unwrap();
            scope
                .steps()
                .record_intent(uggla_store::RunStepRecord {
                    run_id,
                    org_id: scope.org_id(),
                    step_no,
                    kind: "llm_call".into(),
                    idempotency_key: format!("{run_id}:{step_no}"),
                    idempotent: true,
                    intent_enc: seal(serde_json::to_vec(&intent).unwrap()),
                    result_enc: None,
                    started_at: Utc::now(),
                    finished_at: None,
                })
                .await
                .unwrap();
            let sealed = seal(serde_json::to_vec(&result).unwrap());
            scope
                .steps()
                .record_result(run_id, step_no, sealed, Utc::now())
                .await
                .unwrap();
        }
        let seen = app.get(&format!("/v1/runs/{id}/activity")).await;
        assert_eq!(seen["reply"], "All done.");
        assert_eq!(seen["answered_by"].as_str(), wrote, "{seen}");
    }
}

#[tokio::test]
async fn the_bot_keeps_a_task_list_the_person_can_read_back() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    let plan = json!({"items": [
        {"text": "Find the release notes", "status": "done"},
        {"text": "Summarise them", "status": "in_progress"}
    ]});
    app.model
        .chat
        .push_response(call("Planning. ", "update_plan", &plan))
        .await;
    app.model.chat.push_response(say("Done.")).await;
    let sent = app.say(&session, "summarise the release").await;
    let run_id = sent["run_id"].as_str().unwrap().to_string();
    let done = app
        .until(&format!("/v1/runs/{run_id}/activity"), |a| {
            a["state"] == "completed"
        })
        .await;
    let step = &done["steps"][1];
    assert_eq!(step["tool"], "update_plan");
    assert!(
        step["summary_redacted"]
            .as_str()
            .unwrap()
            .contains("Plan updated: 1 of 2 done."),
        "{step}"
    );
    assert!(
        step["args_redacted"]
            .as_str()
            .unwrap()
            .contains("Summarise them")
    );
}

fn publish(slug: &str, title: &str, content: &str) -> FakeResponse {
    call(
        "Writing it up. ",
        "publish_page",
        &json!({"slug": slug, "title": title, "content": content}),
    )
}

#[tokio::test]
async fn a_bot_writes_a_page_and_updates_the_same_one_later() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;

    app.model
        .chat
        .push_response(publish("weekly", "Weekly report", "# Week 1\n\nAll quiet."))
        .await;
    app.model.chat.push_response(say("Published.")).await;
    let sent = app.say(&session, "write the weekly report").await;
    let run = sent["run_id"].as_str().unwrap().to_string();
    app.until(&format!("/v1/runs/{run}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;

    let pages = app.get("/v1/pages").await;
    assert_eq!(pages.as_array().unwrap().len(), 1);
    assert_eq!(pages[0]["title"], "Weekly report");
    assert_eq!(pages[0]["version"], 1);
    assert_eq!(pages[0]["bot_name"], "worker");
    let id = pages[0]["id"].as_str().unwrap().to_string();
    let page = app.get(&format!("/v1/pages/{id}")).await;
    assert_eq!(page["content"], "# Week 1\n\nAll quiet.");

    // The next report goes to the same page.
    app.model
        .chat
        .push_response(publish("weekly", "Weekly report", "# Week 2\n\nBusy."))
        .await;
    app.model.chat.push_response(say("Updated.")).await;
    let sent = app.say(&session, "update the weekly report").await;
    let run = sent["run_id"].as_str().unwrap().to_string();
    app.until(&format!("/v1/runs/{run}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;
    let pages = app.get("/v1/pages").await;
    assert_eq!(pages.as_array().unwrap().len(), 1, "same page, not a copy");
    assert_eq!(pages[0]["version"], 2);
    assert_eq!(pages[0]["id"], id.as_str());
    let page = app.get(&format!("/v1/pages/{id}")).await;
    assert_eq!(page["content"], "# Week 2\n\nBusy.");

    app.send(reqwest::Method::DELETE, &format!("/v1/pages/{id}"), None)
        .await;
    assert!(app.get("/v1/pages").await.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_page_with_an_unsafe_slug_is_refused_with_a_reason() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model
        .chat
        .push_response(publish("../etc/passwd", "Oops", "x"))
        .await;
    app.model.chat.push_response(say("Could not.")).await;
    let sent = app.say(&session, "publish it").await;
    let run = sent["run_id"].as_str().unwrap().to_string();
    let done = app
        .until(&format!("/v1/runs/{run}/activity"), |a| {
            a["state"] == "completed"
        })
        .await;
    assert!(done.to_string().contains("slug"), "{done}");
    assert!(app.get("/v1/pages").await.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn an_unfinished_task_list_is_handed_to_the_next_run() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    let plan = json!({"items": [
        {"text": "Collect the logs", "status": "done"},
        {"text": "Write the postmortem", "status": "pending"}
    ]});
    app.model
        .chat
        .push_response(call("Planning. ", "update_plan", &plan))
        .await;
    app.model.chat.push_response(say("Logs collected.")).await;
    let first = app.say(&session, "start the postmortem").await;
    let run = first["run_id"].as_str().unwrap().to_string();
    app.until(&format!("/v1/runs/{run}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;

    app.model.chat.push_response(say("Continuing.")).await;
    let second = app.say(&session, "carry on").await;
    let run = second["run_id"].as_str().unwrap().to_string();
    app.until(&format!("/v1/runs/{run}/activity"), |a| {
        a["state"] == "completed"
    })
    .await;

    let calls = app.model.chat.recorded_calls().await;
    let system = calls.last().unwrap().system.clone().unwrap_or_default();
    assert!(system.contains("Write the postmortem"), "{system}");
    assert!(system.contains("Next: Write the postmortem"));
}

#[tokio::test]
async fn lending_a_computer_to_another_bot_waits_for_approval() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    app.add_bot("Researcher", "You find facts.").await;
    app.model
        .chat
        .push_response(call(
            "Lending it. ",
            "delegate_to_bot",
            &json!({
                "bot": "Researcher",
                "title": "use my browser",
                "instructions": "TASK: read the dashboard",
                "share_computer": true
            }),
        ))
        .await;
    app.model.chat.push_response(say("Handed over.")).await;
    app.model.task.push_response(say("Dashboard read.")).await;
    app.model
        .chat
        .push_response(say("Thanks, got the dashboard."))
        .await;
    let sent = app
        .say(&session, "have the researcher use my browser")
        .await;
    let run_id = sent["run_id"].as_str().unwrap().to_string();

    app.until(&format!("/v1/runs/{run_id}/activity"), |a| {
        a["state"] == "suspended_approval"
    })
    .await;
    let parent = Uuid::parse_str(&session).unwrap();
    let scope = app.scope().await;
    assert!(
        scope
            .background_tasks()
            .list_by_parent(parent)
            .await
            .unwrap()
            .is_empty(),
        "nothing starts before the person agrees"
    );

    let approvals = app.get("/v1/approvals").await;
    let id = approvals[0]["id"].as_str().unwrap().to_string();
    app.post(
        &format!("/v1/approvals/{id}/decide"),
        json!({"approve": true}),
    )
    .await;
    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "Dashboard read.")
    })
    .await;
    let tasks = scope
        .background_tasks()
        .list_by_parent(parent)
        .await
        .unwrap();
    let task_session = scope
        .sessions()
        .get(tasks[0].task_session_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        task_session.title.unwrap().ends_with("[shared computer]"),
        "the task is marked as working on the lender's computer"
    );
}

#[tokio::test]
async fn an_at_mention_goes_straight_to_that_bot_and_its_reply_lands_in_the_chat() {
    let app = App::start().await;
    let (_main, session) = app.conversation().await;
    app.add_bot("Scribe", "You write summaries.").await;
    app.model
        .task
        .push_response(say("Here is the summary."))
        .await;

    let sent = app
        .say(&session, "@Scribe TASK: summarise the meeting")
        .await;
    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "Reply from Scribe") && mentions(m, "Here is the summary.")
        })
        .await;
    assert!(mentions(&messages, "@Scribe TASK: summarise the meeting"));

    // The bot in this chat did not answer, and was not woken by the reply.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(app.model.chat.recorded_calls().await.is_empty());
    assert!(!mentions(
        &app.get(&format!("/v1/sessions/{session}/messages")).await,
        "[Automatic: reply from"
    ));
    assert!(sent["message_id"].is_string());
}

#[tokio::test]
async fn a_paused_task_gives_up_its_slot_and_waits_its_turn_when_resumed() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model.chat.push_response(start_tasks(4)).await;
    app.model.chat.push_response(say("Started.")).await;
    // Each running task writes one plan update slowly, so a pause lands during that step, also
    // on a slow machine that needs seconds to create the four tasks;
    // every later model call is slow enough to keep its slot for the whole test.
    let plan = json!({"items": [{"text": "work", "status": "in_progress"}]});
    for _ in 0..3 {
        let mut deltas = vec![Delta::Text("thinking ".into()); 40];
        deltas.extend([
            Delta::ToolCallStart {
                index: 0,
                id: Uuid::new_v4().to_string(),
                name: "update_plan".into(),
            },
            Delta::ToolCallArgsDelta {
                index: 0,
                json_fragment: plan.to_string(),
            },
            usage(),
            Delta::Done(FinishReason::ToolUse),
        ]);
        app.model
            .task
            .push_response(FakeResponse::Stream {
                deltas,
                per_delta_delay: Duration::from_millis(150),
            })
            .await;
    }
    for _ in 0..3 {
        app.model.task.push_response(slow(".")).await;
    }
    app.say(&session, "do four things").await;

    let tasks_path = format!("/v1/sessions/{session}/tasks");
    let tasks = app
        .until(&tasks_path, |t| {
            t.as_array().is_some_and(|l| {
                l.len() == 4 && l.iter().filter(|t| t["waiting"] == true).count() == 1
            })
        })
        .await;
    let paused = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["waiting"] == false)
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    app.post(&format!("/v1/runs/{paused}/pause"), json!({}))
        .await;

    // Once it stops at its next step, the waiting task takes its slot.
    app.until(&tasks_path, |t| {
        t.as_array().unwrap().iter().all(|t| t["waiting"] == false)
    })
    .await;

    // Every slot is taken again, so resuming puts the paused task in the queue.
    app.post(&format!("/v1/runs/{paused}/resume"), json!({}))
        .await;
    let after = app.get(&tasks_path).await;
    let resumed = after
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["run_id"] == paused.as_str())
        .unwrap();
    assert_eq!(resumed["waiting"], true, "{after}");
    assert_eq!(resumed["paused"], false, "{after}");

    for t in after.as_array().unwrap() {
        let id = t["run_id"].as_str().unwrap();
        app.post(&format!("/v1/runs/{id}/cancel"), json!({})).await;
    }
}

#[tokio::test]
async fn a_delegated_task_gives_the_delegating_bot_a_follow_up_turn_and_no_sub_delegation() {
    let app = App::start().await;
    let lead = app.add_bot("Lead Bot", "You coordinate the group.").await;
    let math = app.add_bot("Math Bot", "You do arithmetic.").await;
    let ops = app.add_bot("Ops Bot", "You handle operations.").await;
    let group = app
        .post(
            "/v1/groups",
            json!({ "name": "Calc Team", "members": [lead, math, ops] }),
        )
        .await;
    let session = group["session_id"].as_str().unwrap().to_string();

    app.model
        .chat
        .push_response(call(
            "Delegating to Math Bot. ",
            "delegate_to_bot",
            &json!({
                "bot": "Math Bot",
                "title": "Compute 19 * 21",
                "instructions": "TASK: compute 19 * 21"
            }),
        ))
        .await;
    app.model
        .chat
        .push_response(say("I will multiply by 2 once Math Bot answers."))
        .await;
    app.model.task.push_response(say("399")).await;
    app.model.chat.push_response(say("798")).await;

    app.say(
        &session,
        "Lead Bot, please delegate to Math Bot to compute 19 * 21, then multiply by 2.",
    )
    .await;

    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "Background task finished: Math Bot: Compute 19 * 21")
                && mentions(m, "399")
                && mentions(m, "798")
        })
        .await;
    let auto_msgs: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["content"]
                .as_str()
                .is_some_and(|c| c.starts_with("[Automatic: reply from Math Bot]"))
        })
        .collect();
    assert_eq!(auto_msgs.len(), 1, "expected exactly one follow-up turn");
    assert!(
        auto_msgs[0]["content"].as_str().unwrap().contains("399"),
        "follow-up turn must contain the delegated result: {}",
        auto_msgs[0]
    );

    // The delegated bot must not receive `delegate_to_bot` in its tools.
    let task_reqs = app.model.task.recorded_calls().await;
    assert!(!task_reqs.is_empty());
    for req in &task_reqs {
        assert!(
            !req.tools.iter().any(|t| t.name == "delegate_to_bot"),
            "delegated bot must not be able to delegate further"
        );
    }
}

#[tokio::test]
async fn delegated_tasks_stop_after_three_automatic_turns_without_a_person() {
    let app = App::start().await;
    let (_manager, session) = app.conversation().await;
    app.add_bot("Helper", "You do tasks.").await;
    for round in 0..4 {
        app.model
            .chat
            .push_response(call(
                "Delegating. ",
                "delegate_to_bot",
                &json!({
                    "bot": "Helper",
                    "title": format!("round {round}"),
                    "instructions": format!("TASK: compute round {round}")
                }),
            ))
            .await;
        app.model.chat.push_response(say("Handed off.")).await;
        app.model
            .task
            .push_response(say(&format!("delegated answer {round}")))
            .await;
    }
    app.say(&session, "start").await;
    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "delegated answer 3")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let all = app.get(&format!("/v1/sessions/{session}/messages")).await;
    let automatic = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["content"]
                .as_str()
                .unwrap()
                .starts_with("[Automatic: reply from")
        })
        .count();
    assert_eq!(
        automatic, 3,
        "the fourth delegated reply waits for a person"
    );
}

/// One reply that hands work to `Helper 0`, `Helper 1` and so on.
fn hand_out(count: usize) -> FakeResponse {
    let mut deltas = Vec::new();
    for index in 0..count {
        deltas.push(Delta::ToolCallStart {
            index,
            id: Uuid::new_v4().to_string(),
            name: "delegate_to_bot".into(),
        });
        deltas.push(Delta::ToolCallArgsDelta {
            index,
            json_fragment: json!({
                "bot": format!("Helper {index}"),
                "title": format!("part {index}"),
                "instructions": format!("TASK: part {index}")
            })
            .to_string(),
        });
    }
    deltas.extend([usage(), Delta::Done(FinishReason::ToolUse)]);
    FakeResponse::Stream {
        deltas,
        per_delta_delay: Duration::ZERO,
    }
}

/// The messages that opened a follow-up turn, oldest first.
fn follow_ups(messages: &Value) -> Vec<String> {
    messages
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["content"].as_str())
        .filter(|c| c.starts_with("[Automatic: reply from "))
        .map(str::to_string)
        .collect()
}

impl App {
    /// Hands one part to a helper, then asks for a new bot, which waits for an approval. Returns
    /// the conversation and the approval, once the helper's answer is posted.
    async fn answered_while_the_lead_waits(&self) -> (String, String) {
        let (_lead, session) = self.conversation().await;
        self.add_bot("Helper 0", "You help.").await;
        self.model.chat.push_response(hand_out(1)).await;
        self.model
            .chat
            .push_response(call(
                "Also adding a bot. ",
                "create_bot",
                &json!({"name": "Scribe", "system_prompt": "You write summaries."}),
            ))
            .await;
        self.model.task.push_response(say("answer 0")).await;
        let sent = self.say(&session, "hand it over and add a scribe").await;
        let run_id = sent["run_id"].as_str().unwrap().to_string();
        self.until(&format!("/v1/runs/{run_id}/activity"), |a| {
            a["state"] == "suspended_approval"
        })
        .await;
        self.until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "answer 0")
        })
        .await;
        let approvals = self.get("/v1/approvals").await;
        (session, approvals[0]["id"].as_str().unwrap().to_string())
    }

    async fn decide(&self, approval: &str, approve: bool) {
        self.post(
            &format!("/v1/approvals/{approval}/decide"),
            json!({"approve": approve}),
        )
        .await;
    }
}

/// However long the approval takes, and even if the server restarts meanwhile, the answer that
/// arrived during the wait still gets its turn.
#[test]
fn a_result_that_arrives_while_the_lead_waits_for_approval_survives_a_restart() {
    let before = tokio::runtime::Runtime::new().unwrap();
    let (mut app, session, approval) = before.block_on(async {
        let app = App::start().await;
        let (session, approval) = app.answered_while_the_lead_waits().await;
        // Time for the finished task to do everything it does at its end.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let messages = app.get(&format!("/v1/sessions/{session}/messages")).await;
        assert!(follow_ups(&messages).is_empty(), "the lead is still busy");
        (app, session, approval)
    });
    // Everything the old server was still doing is gone.
    before.shutdown_timeout(Duration::from_secs(5));

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        app.http = uggla_llm::adapters::tls13_http_client().unwrap();
        app.base = App::serve(
            app.store.clone(),
            app.model.clone(),
            app.subject,
            app.gov.clone(),
        )
        .await;
        app.model.chat.push_response(say("Scribe is there.")).await;
        app.model.chat.push_response(say("All put together.")).await;
        app.decide(&approval, true).await;
        let messages = app
            .until(&format!("/v1/sessions/{session}/messages"), |m| {
                mentions(m, "All put together.")
            })
            .await;
        let turns = follow_ups(&messages);
        assert_eq!(turns.len(), 1, "{turns:?}");
        assert!(turns[0].contains("answer 0"), "{turns:?}");
    });
}

#[tokio::test]
async fn a_result_still_reaches_the_lead_after_its_own_request_was_denied() {
    let app = App::start().await;
    let (session, approval) = app.answered_while_the_lead_waits().await;
    app.model.chat.push_response(say("Done without it.")).await;
    app.decide(&approval, false).await;
    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "Done without it.")
        })
        .await;
    assert_eq!(follow_ups(&messages).len(), 1);
}

#[tokio::test]
async fn every_result_of_many_reaches_the_lead_in_at_most_three_turns_one_at_a_time() {
    const HELPERS: usize = 5;
    let app = App::start().await;
    let (_lead, session) = app.conversation().await;
    for i in 0..HELPERS {
        app.add_bot(&format!("Helper {i}"), "You help.").await;
    }
    app.model.chat.push_response(hand_out(HELPERS)).await;
    app.model.chat.push_response(say("Handed out.")).await;
    for i in 0..HELPERS {
        app.model
            .task
            .push_response(say(&format!("answer <{i}>")))
            .await;
    }
    for _ in 0..HELPERS {
        app.model
            .chat
            .push_response(slow_then(vec![usage(), Delta::Done(FinishReason::Stop)]))
            .await;
    }
    app.say(&session, "split this up").await;

    let all_heard = |m: &Value| {
        let heard = follow_ups(m).concat();
        (0..HELPERS).all(|i| heard.contains(&format!("answer <{i}>")))
    };
    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), all_heard)
        .await;
    let turns = follow_ups(&messages);
    assert!((1..=3).contains(&turns.len()), "{turns:?}");
    // The message of a turn is stored a moment before its run, so wait for that run too.
    app.until(&format!("/v1/sessions/{session}/runs"), |runs| {
        let runs = runs.as_array().unwrap();
        runs.len() > turns.len() && runs.iter().all(|r| r["state"] == "completed")
    })
    .await;
    for i in 0..HELPERS {
        let answer = format!("answer <{i}>");
        let times = turns.iter().filter(|t| t.contains(&answer)).count();
        assert_eq!(times, 1, "{answer} is handed over once: {turns:?}");
    }

    let scope = app.scope().await;
    let mut runs = scope
        .runs()
        .list_by_session(Uuid::parse_str(&session).unwrap())
        .await
        .unwrap();
    assert_eq!(runs.len(), turns.len() + 1, "one run for each turn");
    runs.sort_by_key(|r| r.created_at);
    for pair in runs.windows(2) {
        assert!(
            pair[0].finished_at.unwrap() <= pair[1].created_at,
            "the lead has one turn at a time: {runs:?}"
        );
    }
}

#[tokio::test]
async fn the_lead_hears_that_delegated_work_failed_but_not_that_a_person_stopped_it() {
    let app = App::start().await;
    let (_lead, session) = app.conversation().await;
    app.add_bot("Helper 0", "You help.").await;
    app.model.chat.push_response(hand_out(1)).await;
    app.model.chat.push_response(say("Handed out.")).await;
    // The helper's model has nothing to say, so its run fails.
    app.model
        .chat
        .push_response(say("I will do it myself."))
        .await;
    app.say(&session, "go").await;
    let messages = app
        .until(&format!("/v1/sessions/{session}/messages"), |m| {
            mentions(m, "I will do it myself.")
        })
        .await;
    let turns = follow_ups(&messages);
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert!(
        turns[0].starts_with("[Automatic: reply from Helper 0]\nThis work failed"),
        "{turns:?}"
    );

    app.model.chat.push_response(hand_out(1)).await;
    app.model.chat.push_response(say("Handed out again.")).await;
    app.model.task.push_response(slow("working ")).await;
    app.say(&session, "try once more").await;
    let tasks = app
        .until(&format!("/v1/sessions/{session}/tasks"), |t| {
            t.as_array()
                .unwrap()
                .iter()
                .any(|t| t["state"] == "running")
        })
        .await;
    let running = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["state"] == "running")
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    app.post(&format!("/v1/runs/{running}/cancel"), json!({}))
        .await;
    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "It was stopped before it finished.")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let messages = app.get(&format!("/v1/sessions/{session}/messages")).await;
    assert_eq!(follow_ups(&messages).len(), 1, "a person stopped that work");
}

#[tokio::test]
async fn what_the_lead_does_in_a_follow_up_turn_still_waits_for_approval() {
    let app = App::start().await;
    let (_lead, session) = app.conversation().await;
    app.add_bot("Helper 0", "You help.").await;
    app.model.chat.push_response(hand_out(1)).await;
    app.model.chat.push_response(say("Handed out.")).await;
    app.model.task.push_response(say("answer 0")).await;
    app.model
        .chat
        .push_response(call(
            "Now a new bot. ",
            "create_bot",
            &json!({"name": "Scribe", "system_prompt": "You write summaries."}),
        ))
        .await;
    app.model.chat.push_response(say("Scribe is ready.")).await;
    app.say(&session, "go").await;
    app.until(&format!("/v1/sessions/{session}/runs"), |runs| {
        runs.as_array()
            .unwrap()
            .iter()
            .any(|r| r["state"] == "suspended_approval")
    })
    .await;
    let messages = app.get(&format!("/v1/sessions/{session}/messages")).await;
    assert_eq!(follow_ups(&messages).len(), 1, "it is the follow-up turn");
    let exists = async || {
        let bots = app.scope().await.bots().list(false).await.unwrap();
        bots.iter().any(|b| b.name == "Scribe")
    };
    assert!(!exists().await, "nothing happens before the person agrees");

    let approvals = app.get("/v1/approvals").await;
    app.decide(approvals[0]["id"].as_str().unwrap(), true).await;
    app.until(&format!("/v1/sessions/{session}/messages"), |m| {
        mentions(m, "Scribe is ready.")
    })
    .await;
    assert!(exists().await);
}
