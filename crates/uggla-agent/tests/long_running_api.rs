//! Spec 017 end to end, through the real router and agent loop: retrying a temporary model
//! error, pausing and resuming a run, progress and forecasts, a job's results, and a long
//! conversation's notes, summary, branch, hand-over, export, search and timeline.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uggla_agent::{
    AgentError, ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor,
    ToolOutput, WsHub, build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, LlmError, PriceTable, ProviderKind, TokenUsage,
};
use uggla_store::{BotRecord, BotState, OrgScope, RunRecord, RunState, RunStepRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

const TOKEN: &str = "tok-017";

/// No tools of its own; the run adds its built-in ones (plan, notes, pages).
struct NoTools;

#[async_trait::async_trait]
impl ToolExecutor for NoTools {
    fn definitions(&self) -> Vec<uggla_llm::ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _tool_name: &str) -> bool {
        true
    }
    async fn execute(
        &self,
        call: &uggla_llm::ToolCall,
        _key: &str,
    ) -> Result<ToolOutput, AgentError> {
        Err(AgentError::ToolFailed(format!("no tool {}", call.name)))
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

/// A tool call, streamed with `delay` between pieces.
fn call_after(delay: Duration, note: &str, name: &str, args: &Value) -> FakeResponse {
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
        per_delta_delay: delay,
    }
}

fn call(note: &str, name: &str, args: &Value) -> FakeResponse {
    call_after(Duration::ZERO, note, name, args)
}

struct App {
    base: String,
    http: reqwest::Client,
    store: Arc<SqliteStore>,
    model: Arc<FakeProvider>,
    subject: SubjectId,
    _dir: tempfile::TempDir,
}

impl App {
    async fn start() -> Self {
        Self::start_priced(PriceTable::embedded_v1()).await
    }

    async fn start_priced(price_table: PriceTable) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            SqliteStore::open(SqliteStoreConfig {
                db_path: dir.path().join("long.db"),
                key_source: SqliteKeySource::RawKey(Zeroizing::new([0x61u8; 32])),
                audit_kek: Some([0x62u8; 32]),
                max_connections: 4,
            })
            .await
            .unwrap(),
        );
        store.migrate().await.unwrap();
        let org_id = store.local_scope().await.unwrap().org_id();
        let subject = SubjectId::new();
        let model = Arc::new(FakeProvider::new(Some(ProviderZdrMetadata {
            region: Region::parse("eu-central-1"),
            zdr_status: ZdrStatus::PlatformManagedZdr,
        })));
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
            store: store.clone(),
            edition: Edition::Local,
            provider: model.clone(),
            tools: Arc::new(NoTools),
            default_provider_kind: ProviderKind::OpenAiCompat,
            price_table,
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        };
        let router = build_governed_api_router(state, Arc::new(GovernanceHandles::new(true)));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            base: format!("http://{addr}"),
            http: uggla_llm::adapters::tls13_http_client().unwrap(),
            store,
            model,
            subject,
            _dir: dir,
        }
    }

    async fn scope(&self) -> Box<dyn OrgScope> {
        self.store.local_scope().await.unwrap()
    }

    async fn raw(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> String {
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
        text
    }

    async fn get(&self, path: &str) -> Value {
        let text = self.raw(reqwest::Method::GET, path, None).await;
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let text = self.raw(reqwest::Method::POST, path, Some(body)).await;
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    async fn put(&self, path: &str, body: Value) {
        self.raw(reqwest::Method::PUT, path, Some(body)).await;
    }

    async fn bot(&self, name: &str) -> Uuid {
        let scope = self.scope().await;
        let bot = Uuid::new_v4();
        scope
            .bots()
            .upsert(BotRecord {
                id: bot,
                org_id: scope.org_id(),
                name: name.into(),
                owner_subject: self.subject,
                config: json!({"model": "fake-eu"}),
                state: BotState::Active,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .await
            .unwrap();
        bot
    }

    /// A new bot with an open conversation: `(bot_id, session_id)`.
    async fn conversation(&self) -> (Uuid, String) {
        let bot = self.bot("worker").await;
        let session = self
            .post(
                &format!("/v1/bots/{bot}/sessions"),
                json!({"title": "launch plan"}),
            )
            .await;
        (bot, session["id"].as_str().unwrap().to_string())
    }

    /// Sends a message and returns the run id.
    async fn say(&self, session: &str, text: &str) -> String {
        let sent = self
            .post(
                &format!("/v1/sessions/{session}/messages"),
                json!({"content": text, "model": "fake-eu"}),
            )
            .await;
        sent["run_id"].as_str().unwrap().to_string()
    }

    async fn until(&self, path: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let body = self.get(path).await;
            if ready(&body) {
                return body;
            }
            assert!(Instant::now() < deadline, "{path} never ready: {body}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn finished(&self, run: &str) -> Value {
        self.until(&format!("/v1/runs/{run}/activity"), |a| {
            a["state"] == "completed" || a["state"] == "failed"
        })
        .await
    }
}

#[tokio::test]
async fn a_temporary_model_error_is_retried_and_the_run_still_finishes() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model
        .push_response(FakeResponse::FailBeforeStream(LlmError::HttpStatus {
            status: 503,
            body: "overloaded".into(),
        }))
        .await;
    app.model.push_response(say("Recovered.")).await;
    let run = app.say(&session, "hello").await;
    let done = app.finished(&run).await;
    assert_eq!(done["state"], "completed", "{done}");
    assert_eq!(done["reply"], "Recovered.");
}

#[tokio::test]
async fn a_permanent_model_error_is_not_retried() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model
        .push_response(FakeResponse::FailBeforeStream(LlmError::HttpStatus {
            status: 401,
            body: "bad key".into(),
        }))
        .await;
    // Would be used by a retry; it must still be waiting afterwards.
    app.model.push_response(say("should not be used")).await;
    let run = app.say(&session, "hello").await;
    let done = app.finished(&run).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(app.model.recorded_calls().await.len(), 1);
}

#[tokio::test]
async fn a_paused_run_stops_at_its_next_step_and_resumes_where_it_was() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    let plan = json!({"items": [{"text": "Draft", "status": "in_progress"}]});
    // The first step takes a moment, so the pause lands while it is running.
    app.model
        .push_response(call_after(
            Duration::from_millis(150),
            "Planning. ",
            "update_plan",
            &plan,
        ))
        .await;
    app.model.push_response(say("All done.")).await;
    let run = app.say(&session, "write the launch plan").await;
    app.post(&format!("/v1/runs/{run}/pause"), json!({})).await;
    let paused = app
        .until(&format!("/v1/runs/{run}/progress"), |p| {
            p["state"] == "queued" && p["paused"] == true
        })
        .await;
    assert_eq!(paused["stalled"], false);
    // Paused means stopped: nothing more happens while it waits.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        app.get(&format!("/v1/runs/{run}/progress")).await["state"],
        "queued"
    );
    app.post(&format!("/v1/runs/{run}/resume"), json!({})).await;
    let done = app.finished(&run).await;
    assert_eq!(done["state"], "completed", "{done}");
    assert_eq!(done["reply"], "All done.");
    // The plan step ran once: resuming replays checkpoints instead of repeating work.
    let plan_steps = done["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["tool"] == "update_plan")
        .count();
    assert_eq!(plan_steps, 1);
}

#[tokio::test]
async fn progress_forecast_and_results_describe_a_job() {
    let app = App::start().await;
    let (bot, session) = app.conversation().await;
    app.model
        .push_response(call(
            "Publishing. ",
            "publish_page",
            &json!({"slug": "launch-plan", "title": "Launch plan", "content": "# Plan"}),
        ))
        .await;
    app.model
        .push_response(say(
            "Published. Sources: https://example.com/a and (https://example.com/b).",
        ))
        .await;
    let run = app.say(&session, "publish it").await;
    let done = app.finished(&run).await;
    assert_eq!(
        done["outputs"],
        json!([{"kind": "page", "label": "launch-plan"}])
    );
    assert_eq!(
        done["links"],
        json!(["https://example.com/a", "https://example.com/b"])
    );
    let progress = app.get(&format!("/v1/runs/{run}/progress")).await;
    assert_eq!(progress["state"], "completed");
    assert_eq!(progress["stalled"], false);
    assert!(progress["steps"].as_u64().unwrap() >= 2, "{progress}");
    let forecast = app.get(&format!("/v1/bots/{bot}/forecast")).await;
    assert!(forecast["basis"] == "estimate" || forecast["basis"] == "history");
    assert!(forecast["estimated_micro_eur"].as_i64().unwrap() >= 0);
}

#[tokio::test]
async fn notes_are_kept_shown_to_the_bot_and_editable() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model
        .push_response(call(
            "Noting. ",
            "update_notes",
            &json!({"notes": "- Launch is on 3 March\n- Budget: 5k"}),
        ))
        .await;
    app.model.push_response(say("Noted.")).await;
    let run = app
        .say(&session, "remember: launch 3 March, budget 5k")
        .await;
    app.finished(&run).await;

    let memory = app.get(&format!("/v1/sessions/{session}/memory")).await;
    assert!(
        memory["notes"].as_str().unwrap().contains("3 March"),
        "{memory}"
    );

    // The next turn sees the notes, marked as context from the system.
    app.model.push_response(say("It is on 3 March.")).await;
    let run = app.say(&session, "when is the launch?").await;
    app.finished(&run).await;
    let calls = app.model.recorded_calls().await;
    let last = calls.last().unwrap();
    assert!(
        last.messages
            .first()
            .is_some_and(|m| m.content.contains("your notes for this conversation")
                && m.content.contains("Budget: 5k")),
        "{:?}",
        last.messages.first()
    );

    // The person can correct them.
    app.put(
        &format!("/v1/sessions/{session}/notes"),
        json!({"text": "- Launch moved to 10 March"}),
    )
    .await;
    let memory = app.get(&format!("/v1/sessions/{session}/memory")).await;
    assert_eq!(memory["notes"], "- Launch moved to 10 March");
}

#[tokio::test]
async fn a_summary_replaces_the_messages_it_covers() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model.push_response(say("First answer.")).await;
    let run = app.say(&session, "first question").await;
    app.finished(&run).await;
    // Covers both messages so far.
    let messages = app
        .get(&format!(
            "/v1/sessions/{session}/messages?after_seq=0&limit=200"
        ))
        .await;
    let last_seq = messages.as_array().unwrap().last().unwrap()["seq"]
        .as_u64()
        .unwrap();
    app.put(
        &format!("/v1/sessions/{session}/summary"),
        json!({"text": "We agreed the launch is in March."}),
    )
    .await;
    // An edit keeps what the summary covers; a summary that covers nothing yet covers 0.
    let memory = app.get(&format!("/v1/sessions/{session}/memory")).await;
    assert_eq!(memory["summary"], "We agreed the launch is in March.");
    assert!(memory["summary_covers_seq"].as_u64().unwrap() <= last_seq);
}

#[tokio::test]
async fn a_conversation_can_be_branched_handed_over_exported_searched_and_timed() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    app.model
        .push_response(say("The Zurich venue is booked."))
        .await;
    let run = app.say(&session, "book the Zurich venue").await;
    app.finished(&run).await;
    app.model.push_response(say("Catering ordered.")).await;
    let run2 = app.say(&session, "order catering").await;
    app.finished(&run2).await;

    // Branch from the first exchange only.
    let messages = app
        .get(&format!(
            "/v1/sessions/{session}/messages?after_seq=0&limit=200"
        ))
        .await;
    let first_reply_seq = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["content"] == "The Zurich venue is booked.")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let branch = app
        .post(
            &format!("/v1/sessions/{session}/branch"),
            json!({"up_to_seq": first_reply_seq}),
        )
        .await;
    let branch_id = branch["id"].as_str().unwrap();
    assert!(branch["title"].as_str().unwrap().starts_with("Branch of"));
    let copied = app
        .get(&format!(
            "/v1/sessions/{branch_id}/messages?after_seq=0&limit=200"
        ))
        .await;
    let texts: Vec<&str> = copied
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(
        texts,
        ["book the Zurich venue", "The Zurich venue is booked."]
    );

    // Hand over to another bot: a new conversation for it, with everything so far.
    let other = app.bot("planner").await;
    let handed = app
        .post(
            &format!("/v1/sessions/{session}/handover"),
            json!({"bot_id": other}),
        )
        .await;
    assert_eq!(handed["bot_id"], other.to_string());
    let handed_id = handed["id"].as_str().unwrap();
    let handed_msgs = app
        .get(&format!(
            "/v1/sessions/{handed_id}/messages?after_seq=0&limit=200"
        ))
        .await;
    assert_eq!(handed_msgs.as_array().unwrap().len(), 4);

    // Export as Markdown.
    let md = app
        .raw(
            reqwest::Method::GET,
            &format!("/v1/sessions/{session}/export"),
            None,
        )
        .await;
    assert!(md.starts_with("# launch plan"), "{md}");
    assert!(md.contains("Catering ordered."));

    // Search finds the message, case-insensitively, in the original and its copies.
    let hits = app.get("/v1/search?q=zurich%20VENUE").await;
    let hits = hits.as_array().unwrap();
    assert!(hits.iter().any(|h| h["session_id"] == session.as_str()));
    assert!(hits.iter().all(|h| {
        h["snippet"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("zurich venue")
    }));

    // The timeline lists both runs, oldest first.
    let timeline = app.get(&format!("/v1/sessions/{session}/timeline")).await;
    let ids: Vec<&str> = timeline
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [run.as_str(), run2.as_str()]);
}

#[tokio::test]
async fn a_long_conversation_is_summarised_and_the_summary_stands_in_for_old_messages() {
    let app = App::start().await;
    let (_bot, session) = app.conversation().await;
    let session_id: Uuid = session.parse().unwrap();
    let scope = app.scope().await;
    // 70 earlier messages, as if the conversation had gone on for days.
    for n in 0..70 {
        let (role, text) = if n % 2 == 0 {
            (uggla_store::MessageRole::User, format!("question {n}"))
        } else {
            (uggla_store::MessageRole::Assistant, format!("answer {n}"))
        };
        scope
            .messages()
            .append(
                session_id,
                app.subject,
                role,
                scope.seal_interim(text.as_bytes()).unwrap(),
                "interim-v1",
                false,
            )
            .await
            .unwrap();
    }
    app.model.push_response(say("Here you go.")).await;
    // The summariser's own call, after the run.
    app.model
        .push_response(say("We covered questions 0 to 50; all answered."))
        .await;
    let run = app.say(&session, "one more").await;
    app.finished(&run).await;
    let memory = app
        .until(&format!("/v1/sessions/{session}/memory"), |m| {
            m["summary"].is_string()
        })
        .await;
    assert_eq!(
        memory["summary"],
        "We covered questions 0 to 50; all answered."
    );
    let covers = memory["summary_covers_seq"].as_u64().unwrap();
    assert!(covers > 0);

    // The next turn gets the summary in place of the messages it covers, and keeps the rest.
    app.model.push_response(say("Sure.")).await;
    let run = app.say(&session, "thanks").await;
    app.finished(&run).await;
    let calls = app.model.recorded_calls().await;
    let last = calls.last().unwrap();
    assert!(
        last.messages[0]
            .content
            .contains("a summary of the earlier part of this conversation")
    );
    assert!(!last.messages.iter().any(|m| m.content == "question 0"));
    assert!(last.messages.iter().any(|m| m.content == "thanks"));
}

#[tokio::test]
async fn a_summary_is_skipped_when_it_would_go_over_the_budget() {
    // Output priced so the summary's 900-token allowance costs 900 micro-euro.
    let mut prices = PriceTable::embedded_v1();
    prices.entries.push(uggla_llm::pricing::PriceEntry {
        provider: ProviderKind::Fake,
        model: "fake-eu".into(),
        input_micro_eur_per_1k: 1,
        output_micro_eur_per_1k: 1_000,
    });
    let app = App::start_priced(prices).await;
    let (_bot, session) = app.conversation().await;
    let session_id: Uuid = session.parse().unwrap();
    let scope = app.scope().await;
    // Room for a run step (100) but not for the summary's reservation.
    let budget = Uuid::new_v4();
    scope
        .budgets()
        .upsert(uggla_store::BudgetRecord {
            id: budget,
            org_id: scope.org_id(),
            scope: "session".into(),
            scope_id: Some(session_id),
            period: "month".into(),
            cap_micro_eur: 500,
            spent_micro_eur: 0,
            reserved_micro_eur: 0,
            on_cap: "stop".into(),
        })
        .await
        .unwrap();
    for n in 0..70 {
        let role = if n % 2 == 0 {
            uggla_store::MessageRole::User
        } else {
            uggla_store::MessageRole::Assistant
        };
        scope
            .messages()
            .append(
                session_id,
                app.subject,
                role,
                scope
                    .seal_interim(format!("message {n}").as_bytes())
                    .unwrap(),
                "interim-v1",
                false,
            )
            .await
            .unwrap();
    }
    app.model.push_response(say("Here you go.")).await;
    app.model
        .push_response(say("A summary nobody paid for."))
        .await;
    let run = app.say(&session, "one more").await;
    assert_eq!(app.finished(&run).await["state"], "completed");
    tokio::time::sleep(Duration::from_millis(500)).await;

    let memory = app.get(&format!("/v1/sessions/{session}/memory")).await;
    assert!(memory["summary"].is_null(), "{memory}");
    assert_eq!(app.model.recorded_calls().await.len(), 1);
    let b = scope.budgets().get(budget).await.unwrap().unwrap();
    assert_eq!(b.reserved_micro_eur, 0, "nothing left held: {b:?}");
}

#[tokio::test]
async fn search_reaches_every_conversation_not_only_the_first_two_hundred() {
    let app = App::start().await;
    let bot = app.bot("archivist").await;
    let scope = app.scope().await;
    let start = Utc::now() - chrono::Duration::days(400);
    // The store lists conversations oldest first, so the newest is past the first 200.
    let mut newest = None;
    for n in 0..205i64 {
        let id = Uuid::new_v4();
        scope
            .sessions()
            .create(uggla_store::SessionRecord {
                id,
                org_id: scope.org_id(),
                bot_id: bot,
                subject_id: app.subject,
                title: Some(format!("conversation {n}")),
                created_at: start + chrono::Duration::days(n),
            })
            .await
            .unwrap();
        newest = Some(id);
    }
    let newest = newest.unwrap();
    scope
        .messages()
        .append(
            newest,
            app.subject,
            uggla_store::MessageRole::User,
            scope
                .seal_interim(b"the pelican invoice from last spring")
                .unwrap(),
            "interim-v1",
            false,
        )
        .await
        .unwrap();
    let hits = app.get("/v1/search?q=pelican").await;
    let hits = hits.as_array().unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["session_id"], newest.to_string());
}

/// A run cut off in the middle of a call that must not be repeated by itself.
async fn interrupted_run(app: &App) -> Uuid {
    let (bot, session) = app.conversation().await;
    let scope = app.scope().await;
    let (run, now) = (Uuid::new_v4(), Utc::now());
    scope
        .runs()
        .create(RunRecord {
            id: run,
            org_id: scope.org_id(),
            session_id: session.parse().unwrap(),
            bot_id: bot,
            state: RunState::NeedsAttention,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();
    let plan = json!({"items": [{"text": "Draft", "status": "done"}], "password": "hunter2"});
    let call = uggla_llm::ToolCall {
        id: "c1".into(),
        name: "update_plan".into(),
        arguments_json: plan.to_string(),
    };
    let asked = uggla_agent::StepResult {
        assistant_text: String::new(),
        tool_calls: vec![call.clone()],
        tool_output: None,
        tainted: false,
        answered_by: None,
    };
    let steps = [
        (uggla_agent::StepKind::LlmCall, None, Some(asked)),
        (uggla_agent::StepKind::ToolCall, Some(call), None),
    ];
    for (n, (kind, tool_call, result)) in (1u32..).zip(steps) {
        let seal = |v: Value| scope.seal_interim(v.to_string().as_bytes()).unwrap();
        let intent = uggla_agent::StepIntent {
            kind,
            model: "fake-eu".into(),
            tool_call,
        };
        scope
            .steps()
            .record_intent(RunStepRecord {
                run_id: run,
                org_id: scope.org_id(),
                step_no: n,
                kind: if n == 1 { "llm_call" } else { "tool_call" }.into(),
                idempotency_key: format!("{run}:{n}"),
                idempotent: false,
                intent_enc: seal(json!(intent)),
                result_enc: result.as_ref().map(|r| seal(json!(r))),
                started_at: now,
                finished_at: result.is_some().then_some(now),
            })
            .await
            .unwrap();
        if let Some(r) = result {
            scope
                .steps()
                .record_result(run, n, seal(json!(r)), now)
                .await
                .unwrap();
        }
    }
    run
}

#[tokio::test]
async fn an_interrupted_call_the_person_leaves_alone_is_not_repeated() {
    let app = App::start().await;
    let run = interrupted_run(&app).await;
    let path = format!("/v1/runs/{run}/interrupted");
    let shown = app.get(&path).await;
    assert_eq!(shown["tool"], "update_plan", "{shown}");
    assert_eq!(shown["step_no"], 2);
    let arguments = shown["arguments"].as_str().unwrap();
    assert!(arguments.contains("Draft") && !arguments.contains("hunter2"));

    app.model.push_response(say("I left it.")).await;
    app.post(&path, json!({"step_no": 2, "choice": "skip"}))
        .await;
    let done = app.finished(&run.to_string()).await;
    assert_eq!(done["reply"], "I left it.", "{done}");
    let calls = app.model.recorded_calls().await;
    let told = calls[0].messages.last().unwrap();
    assert_eq!(told.tool_call_id.as_deref(), Some("c1"));
    assert!(told.content.contains("decided not to"), "{}", told.content);
}

#[tokio::test]
async fn an_interrupted_call_is_made_again_when_the_person_says_so() {
    let app = App::start().await;
    let run = interrupted_run(&app).await;
    let path = format!("/v1/runs/{run}/interrupted");
    let send = |step: u32| {
        app.http
            .post(format!("{}{path}", app.base))
            .bearer_auth(TOKEN)
            .json(&json!({"step_no": step, "choice": "again"}))
            .send()
    };
    assert_eq!(send(1).await.unwrap().status(), 409, "not the step shown");

    app.model.push_response(say("Done now.")).await;
    let (one, two) = tokio::join!(send(2), send(2));
    let mut statuses = [one.unwrap().status(), two.unwrap().status()].map(|s| s.as_u16());
    statuses.sort_unstable();
    assert_eq!(statuses, [204, 404], "two clicks decide once");
    let done = app.finished(&run.to_string()).await;
    assert_eq!(done["reply"], "Done now.", "{done}");
    let calls = app.model.recorded_calls().await;
    let told = calls[0].messages.last().unwrap();
    assert_eq!(told.tool_call_id.as_deref(), Some("c1"));
    assert!(!told.content.contains("decided not to"));
}
