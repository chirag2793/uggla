//! Pins what one run of the agent loop does, step by step: the events it sends, the steps it
//! stores, the state it ends in and the audit rows it writes, each in order.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;
use uggla_agent::{
    AgentError, AgentEvent, GovernanceContext, RunConfig, ToolExecutor, ToolOutput,
    execute_or_resume_run_governed,
};
use uggla_approvals::decision::{ApprovalSigner, compute_request_hash};
use uggla_approvals::queue::ApprovalService;
use uggla_core::{OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, LlmError, PriceTable, ProviderCallContext,
    ToolCall, ToolDefinition,
};
use uggla_store::{
    ApprovalRecord, BotRecord, BotState, BudgetRecord, MessageRole, OrgScope, PolicyRuleRecord,
    RunRecord, RunState, SessionRecord, Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_vault::{LocalKeySource, LocalKeychainBackend, VaultService};
use uuid::Uuid;
use zeroize::Zeroizing;

const ORG: uggla_core::OrgId = uggla_core::LOCAL_ORG_ID;

/// Tools that note each call. `read_*` may be repeated safely, anything else may not.
#[derive(Default)]
struct Tools {
    ran: Mutex<Vec<String>>,
    /// Cancels the run from inside a call, so the cancel is seen before the next step.
    cancel_after_call: AtomicBool,
    cancel: Mutex<CancellationToken>,
}

#[async_trait]
impl ToolExecutor for Tools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        ["read_a", "read_b", "post_x"]
            .into_iter()
            .map(|name| ToolDefinition {
                name: name.into(),
                description: name.into(),
                input_schema: json!({"type": "object"}),
            })
            .collect()
    }
    fn is_idempotent(&self, name: &str) -> bool {
        name.starts_with("read_")
    }
    async fn execute(&self, call: &ToolCall, key: &str) -> Result<ToolOutput, AgentError> {
        let step = key.rsplit(':').next().unwrap_or_default();
        self.ran
            .lock()
            .await
            .push(format!("{} {} step{step}", call.name, call.arguments_json));
        if self.cancel_after_call.load(Ordering::SeqCst) {
            self.cancel.lock().await.cancel();
        }
        Ok(ToolOutput {
            summary: format!("{} ok", call.name),
            raw_json: json!({}),
            idempotent: self.is_idempotent(&call.name),
            tainted: false,
        })
    }
}

struct World {
    _dir: tempfile::TempDir,
    scope: Box<dyn OrgScope>,
    owner: SubjectId,
    bot_id: Uuid,
    run_id: Uuid,
    provider: FakeProvider,
    tools: Tools,
    signer: ApprovalSigner,
    gov: GovernanceContext,
    max_steps: u32,
    /// Cancels the run as soon as it has sent its first piece of text.
    cancel_on_text: bool,
}

/// What one call to the loop did.
struct Trace {
    outcome: Result<RunState, AgentError>,
    events: Vec<String>,
}

impl World {
    async fn new(script: Vec<FakeResponse>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("trace.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x41u8; 32])),
            audit_kek: Some([0x42u8; 32]),
            max_connections: 2,
        })
        .await
        .unwrap();
        store.migrate().await.unwrap();
        store.ensure_org(ORG, OrgResidency::Eu).await.unwrap();
        let scope = store.scope(ORG).await.unwrap();
        let (owner, now) = (SubjectId::new(), Utc::now());
        let (bot_id, session_id, run_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        scope
            .bots()
            .upsert(BotRecord {
                id: bot_id,
                org_id: ORG,
                name: "trace-bot".into(),
                owner_subject: owner,
                config: json!({}),
                state: BotState::Active,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        scope
            .sessions()
            .create(SessionRecord {
                id: session_id,
                org_id: ORG,
                bot_id,
                subject_id: owner,
                title: None,
                created_at: now,
            })
            .await
            .unwrap();
        let ask = scope
            .seal_interim(b"Please write to canary.person@example.eu")
            .unwrap();
        scope
            .messages()
            .append(session_id, owner, MessageRole::User, ask, "interim", false)
            .await
            .unwrap();
        scope
            .runs()
            .create(RunRecord {
                id: run_id,
                org_id: ORG,
                session_id,
                bot_id,
                state: RunState::Queued,
                claimed_by: None,
                claim_expires_at: None,
                tainted: false,
                created_at: now,
                finished_at: None,
            })
            .await
            .unwrap();
        let provider = FakeProvider::new(Some(ProviderZdrMetadata {
            region: Region::EuCentral1,
            zdr_status: ZdrStatus::PlatformManagedZdr,
        }));
        for response in script {
            provider.push_response(response).await;
        }
        let signer = ApprovalSigner::generate();
        let gov = GovernanceContext::enforced(Some(signer.verifying_key()));
        let world = Self {
            _dir: dir,
            scope,
            owner,
            bot_id,
            run_id,
            provider,
            tools: Tools::default(),
            signer,
            gov,
            max_steps: 12,
            cancel_on_text: false,
        };
        world.rule("read_*", "read", "allow").await;
        world
    }

    async fn rule(&self, tool: &str, risk: &str, effect: &str) {
        self.scope
            .policy_rules()
            .upsert(PolicyRuleRecord {
                id: Uuid::new_v4(),
                org_id: ORG,
                bot_id: Some(self.bot_id),
                tool_glob: tool.into(),
                risk_class: risk.into(),
                origin_matcher: None,
                taint_condition: "any".into(),
                effect: effect.into(),
                taint_safe: true,
                scope: "always".into(),
                expires_at: None,
                created_by: self.owner,
                version: 1,
            })
            .await
            .unwrap();
    }

    async fn budget(&self, cap: i64, on_cap: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.scope
            .budgets()
            .upsert(BudgetRecord {
                id,
                org_id: ORG,
                scope: "org".into(),
                scope_id: None,
                period: "monthly".into(),
                cap_micro_eur: cap,
                spent_micro_eur: 0,
                reserved_micro_eur: 0,
                on_cap: on_cap.into(),
            })
            .await
            .unwrap();
        id
    }

    async fn reserved(&self, budget: Uuid) -> i64 {
        let budget = self.scope.budgets().get(budget).await.unwrap().unwrap();
        budget.reserved_micro_eur
    }

    async fn run(&self) -> Trace {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        *self.tools.cancel.lock().await = cancel.clone();
        let (cancel_on_text, seen_cancel) = (self.cancel_on_text, cancel.clone());
        let listener = tokio::spawn(async move {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                if cancel_on_text && matches!(event, AgentEvent::Delta { .. }) {
                    seen_cancel.cancel();
                }
                events.push(show(event));
            }
            events
        });
        let cfg = RunConfig {
            worker_id: "w1".into(),
            provider_ctx: ProviderCallContext {
                org_residency: OrgResidency::Eu,
                waiver: None,
                now: Utc::now(),
            },
            model: "fake-model".into(),
            system_prompt: None,
            max_steps: self.max_steps,
            sandbox_id: None,
        };
        let outcome = execute_or_resume_run_governed(
            &*self.scope,
            &self.provider,
            &self.tools,
            self.run_id,
            &cfg,
            &PriceTable::embedded_v1(),
            Some(tx),
            cancel,
            &self.gov,
        )
        .await;
        Trace {
            outcome,
            events: listener.await.unwrap(),
        }
    }

    /// Stored steps as `number kind idempotent|once done|open`.
    async fn steps(&self) -> Vec<String> {
        let steps = self.scope.steps().list_steps(self.run_id).await.unwrap();
        steps
            .iter()
            .map(|s| {
                let repeat = if s.idempotent { "idempotent" } else { "once" };
                let result = if s.result_enc.is_some() {
                    "done"
                } else {
                    "open"
                };
                format!("{} {} {repeat} {result}", s.step_no, s.kind)
            })
            .collect()
    }

    async fn audit(&self) -> Vec<String> {
        let rows = self.scope.audit().list_from(1).await.unwrap();
        rows.into_iter().map(|r| r.action_class).collect()
    }

    async fn state(&self) -> RunState {
        let run = self.scope.runs().get(self.run_id).await.unwrap().unwrap();
        run.state
    }

    async fn ran(&self) -> Vec<String> {
        self.tools.ran.lock().await.clone()
    }

    async fn pending(&self) -> ApprovalRecord {
        let mut pending = self.scope.approvals().list_pending().await.unwrap();
        assert_eq!(pending.len(), 1, "one approval is waiting");
        pending.remove(0)
    }

    async fn decide(&self, approve: bool) {
        let approval = self.pending().await;
        ApprovalService::decide_approval(
            &*self.scope,
            approval.id,
            approve,
            "once",
            &self.signer,
            self.owner,
            approval.request_hash,
            None,
            Utc::now(),
        )
        .await
        .unwrap();
    }
}

fn show(event: AgentEvent) -> String {
    match event {
        AgentEvent::Delta { text, .. } => format!("text {text}"),
        AgentEvent::ToolCall {
            call_id,
            tool,
            args_redacted,
            ..
        } => format!("call {call_id} {tool} {args_redacted}"),
        AgentEvent::ToolResult {
            call_id,
            summary_redacted,
            tainted,
            ..
        } => format!("result {call_id} {summary_redacted} tainted={tainted}"),
        AgentEvent::RunState { state, reason, .. } => match reason {
            Some(reason) => format!("{state:?}: {reason}"),
            None => format!("{state:?}"),
        },
        AgentEvent::Usage { .. } => "usage".into(),
        AgentEvent::Error { message, .. } => format!("error {message}"),
        other => format!("{other:?}"),
    }
}

fn stream(deltas: Vec<Delta>) -> FakeResponse {
    FakeResponse::Stream {
        deltas,
        per_delta_delay: Duration::ZERO,
    }
}

fn answer(text: &str) -> FakeResponse {
    stream(vec![
        Delta::Text(text.into()),
        Delta::Done(FinishReason::Stop),
    ])
}

/// A model step asking for these `(id, tool, arguments)` calls at once.
fn calls(calls: &[(&str, &str, &str)]) -> FakeResponse {
    let mut deltas = Vec::new();
    for (index, (id, name, args)) in calls.iter().enumerate() {
        deltas.push(Delta::ToolCallStart {
            index,
            id: (*id).into(),
            name: (*name).into(),
        });
        deltas.push(Delta::ToolCallArgsDelta {
            index,
            json_fragment: (*args).into(),
        });
    }
    deltas.push(Delta::Done(FinishReason::ToolUse));
    stream(deltas)
}

const RESIDENCY: &str = "zdr.allow";

#[tokio::test]
async fn a_text_only_answer() {
    let w = World::new(vec![answer("Hello.")]).await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Completed);
    assert_eq!(t.events, ["Running", "text Hello.", "usage", "Completed"]);
    assert_eq!(w.steps().await, ["1 llm_call idempotent done"]);
    assert_eq!(w.state().await, RunState::Completed);
    assert_eq!(w.audit().await, [RESIDENCY]);
}

#[tokio::test]
async fn two_tool_calls_in_one_model_step_run_in_order_then_an_answer() {
    let w = World::new(vec![
        calls(&[("c1", "read_a", "{}"), ("c2", "read_b", r#"{"n":2}"#)]),
        answer("Both read."),
    ])
    .await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Completed);
    assert_eq!(
        t.events,
        [
            "Running",
            "usage",
            "call c1 read_a {}",
            "result c1 read_a ok tainted=false",
            r#"call c2 read_b {"n":2}"#,
            "result c2 read_b ok tainted=false",
            "text Both read.",
            "usage",
            "Completed",
        ]
    );
    assert_eq!(
        w.steps().await,
        [
            "1 llm_call idempotent done",
            "2 tool_call idempotent done",
            "3 tool_call idempotent done",
            "4 llm_call idempotent done",
        ]
    );
    assert_eq!(
        w.ran().await,
        ["read_a {} step2", r#"read_b {"n":2} step3"#]
    );
    assert_eq!(w.audit().await, [RESIDENCY, RESIDENCY]);
}

#[tokio::test]
async fn a_denied_tool_fails_the_run_before_it_is_stored_or_run() {
    let w = World::new(vec![calls(&[("c1", "post_x", "{}")])]).await;
    w.rule("post_x", "external_write", "deny").await;
    let t = w.run().await;
    assert!(matches!(t.outcome, Err(AgentError::PolicyDenied(_))));
    assert_eq!(t.events, ["Running", "usage"]);
    assert_eq!(w.steps().await, ["1 llm_call idempotent done"]);
    assert_eq!(w.state().await, RunState::Failed);
    assert_eq!(w.audit().await, [RESIDENCY, "policy.denied"]);
    assert!(w.ran().await.is_empty());
}

#[tokio::test]
async fn a_tool_that_needs_approval_waits_then_runs_once_approved() {
    let w = World::new(vec![
        calls(&[("c1", "post_x", r#"{"to":"team"}"#)]),
        answer("Posted."),
    ])
    .await;
    w.rule("post_x", "external_write", "ask").await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::SuspendedApproval);
    assert_eq!(
        t.events,
        ["Running", "usage", "SuspendedApproval: awaiting_approval"]
    );
    assert_eq!(w.steps().await, ["1 llm_call idempotent done"]);
    assert_eq!(w.state().await, RunState::SuspendedApproval);
    assert!(w.ran().await.is_empty());

    // Resumed while still waiting: it asks nothing new.
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::SuspendedApproval);
    assert_eq!(
        t.events,
        ["Running", "SuspendedApproval: awaiting_approval"]
    );

    w.decide(true).await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Completed);
    assert_eq!(
        t.events,
        [
            "Running",
            r#"call c1 post_x {"to":"team"}"#,
            "result c1 post_x ok tainted=false",
            "text Posted.",
            "usage",
            "Completed",
        ]
    );
    assert_eq!(
        w.steps().await,
        [
            "1 llm_call idempotent done",
            "2 tool_call once done",
            "3 llm_call idempotent done",
        ]
    );
    assert_eq!(w.ran().await, [r#"post_x {"to":"team"} step2"#]);
    assert_eq!(
        w.audit().await,
        [
            RESIDENCY,
            "approval.requested",
            "approval.decided",
            RESIDENCY
        ]
    );
}

#[tokio::test]
async fn a_refused_approval_fails_the_run_without_running_the_tool() {
    let w = World::new(vec![calls(&[("c1", "post_x", "{}")])]).await;
    w.rule("post_x", "external_write", "ask").await;
    assert_eq!(w.run().await.outcome.unwrap(), RunState::SuspendedApproval);
    w.decide(false).await;
    let t = w.run().await;
    assert!(matches!(t.outcome, Err(AgentError::PolicyDenied(_))));
    assert_eq!(t.events, ["Running"]);
    assert_eq!(w.steps().await, ["1 llm_call idempotent done"]);
    assert_eq!(w.state().await, RunState::Failed);
    assert_eq!(
        w.audit().await,
        [RESIDENCY, "approval.requested", "approval.decided"]
    );
    assert!(w.ran().await.is_empty());
}

/// The approval covers the arguments the model wrote. The private value goes in afterwards, and
/// reaches the tool but not the trace.
#[tokio::test]
async fn an_approval_covers_the_arguments_before_private_values_go_back() {
    let asked = r#"{"to":"[EMAIL_1]"}"#;
    let mut w = World::new(vec![calls(&[("c1", "post_x", asked)]), answer("Sent.")]).await;
    let backend = LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x43u8; 32])));
    let vault = VaultService::new(Arc::new(backend.unwrap()), "local://trace-kek");
    w.gov = w.gov.with_vault_tokenization(Arc::new(vault), false);
    w.rule("post_x", "external_write", "ask").await;
    assert_eq!(w.run().await.outcome.unwrap(), RunState::SuspendedApproval);
    assert_eq!(
        w.pending().await.request_hash,
        compute_request_hash(w.run_id, 2, "post_x", asked.as_bytes(), None, false)
    );
    w.decide(true).await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Completed);
    assert_eq!(t.events[1], format!("call c1 post_x {asked}"));
    assert_eq!(
        w.ran().await,
        [r#"post_x {"to":"canary.person@example.eu"} step2"#]
    );
}

#[tokio::test]
async fn asking_a_person_for_help_stops_the_run_until_it_is_resumed() {
    let w = World::new(vec![
        calls(&[("c1", "ask_human", r#"{"reason":"captcha"}"#)]),
        answer("Thanks."),
    ])
    .await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::NeedsAttention);
    assert_eq!(
        t.events,
        ["Running", "usage", "NeedsAttention: help_requested:captcha"]
    );
    let stored = ["1 llm_call idempotent done", "2 tool_call idempotent done"];
    assert_eq!(w.steps().await, stored);
    assert_eq!(w.state().await, RunState::NeedsAttention);
    assert_eq!(w.audit().await, [RESIDENCY, "help.requested"]);

    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Completed);
    assert_eq!(t.events, ["Running", "text Thanks.", "usage", "Completed"]);
    assert!(w.ran().await.is_empty(), "no tool stands in for the person");
}

#[tokio::test]
async fn a_budget_that_stops_at_its_cap_fails_the_run() {
    let w = World::new(vec![answer("never")]).await;
    let roomy = w.budget(1_000_000, "stop").await;
    w.budget(0, "stop").await;
    let t = w.run().await;
    assert!(matches!(
        t.outcome,
        Err(AgentError::Llm(LlmError::BudgetCapReached { .. }))
    ));
    assert_eq!(t.events, ["Running"]);
    assert_eq!(w.steps().await, ["1 llm_call idempotent open"]);
    assert_eq!(w.state().await, RunState::Failed);
    assert_eq!(w.audit().await, [RESIDENCY, "budget.cap_reached"]);
    assert_eq!(w.reserved(roomy).await, 0, "nothing stays reserved");
    assert!(w.provider.recorded_calls().await.is_empty());
}

#[tokio::test]
async fn a_budget_that_asks_at_its_cap_waits_for_approval() {
    let w = World::new(vec![answer("never")]).await;
    let roomy = w.budget(1_000_000, "stop").await;
    w.budget(0, "ask").await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::SuspendedApproval);
    assert_eq!(
        t.events,
        ["Running", "SuspendedApproval: budget_cap_approval_required"]
    );
    assert_eq!(w.steps().await, ["1 llm_call idempotent open"]);
    assert_eq!(w.state().await, RunState::SuspendedApproval);
    assert_eq!(
        w.audit().await,
        [RESIDENCY, "budget.cap_reached", "approval.requested"]
    );
    assert_eq!(w.pending().await.risk_class, "budget_override");
    assert_eq!(w.reserved(roomy).await, 0, "nothing stays reserved");
    assert!(w.provider.recorded_calls().await.is_empty());
}

#[tokio::test]
async fn a_budget_that_degrades_at_its_cap_shortens_the_answer() {
    let w = World::new(vec![answer("Short.")]).await;
    let roomy = w.budget(1_000_000, "stop").await;
    w.budget(0, "degrade").await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Completed);
    assert_eq!(t.events, ["Running", "text Short.", "usage", "Completed"]);
    assert_eq!(w.audit().await, [RESIDENCY, "budget.cap_reached"]);
    assert_eq!(w.provider.recorded_calls().await[0].max_tokens, Some(128));
    assert_eq!(w.reserved(roomy).await, 0, "the reservation was settled");
}

fn refused() -> LlmError {
    LlmError::HttpStatus {
        status: 400,
        body: "no".into(),
    }
}

/// The loop leaves the state alone here; its caller marks the run failed.
#[tokio::test]
async fn an_error_opening_the_model_stream_is_returned_without_touching_the_run() {
    let w = World::new(vec![FakeResponse::FailBeforeStream(refused())]).await;
    let budget = w.budget(1_000_000, "stop").await;
    let t = w.run().await;
    assert!(matches!(t.outcome, Err(AgentError::Llm(_))));
    assert_eq!(t.events, ["Running"]);
    assert_eq!(w.steps().await, ["1 llm_call idempotent open"]);
    assert_eq!(w.state().await, RunState::Running);
    assert_eq!(w.audit().await, [RESIDENCY]);
    assert_eq!(w.reserved(budget).await, 0);
}

#[tokio::test]
async fn an_error_in_the_middle_of_the_stream_fails_the_run_and_says_so() {
    let w = World::new(vec![FakeResponse::FailMidStream {
        before_error: vec![Delta::Text("Hel".into())],
        error: refused(),
    }])
    .await;
    let budget = w.budget(1_000_000, "stop").await;
    let t = w.run().await;
    assert!(matches!(t.outcome, Err(AgentError::Llm(_))));
    assert_eq!(
        t.events,
        [
            "Running",
            "text Hel",
            "error provider returned HTTP 400: no"
        ]
    );
    assert_eq!(w.steps().await, ["1 llm_call idempotent open"]);
    assert_eq!(w.state().await, RunState::Failed);
    assert_eq!(w.audit().await, [RESIDENCY]);
    assert_eq!(w.reserved(budget).await, 0);
}

#[tokio::test]
async fn a_cancel_is_seen_before_the_next_step() {
    let w = World::new(vec![
        calls(&[("c1", "read_a", "{}"), ("c2", "read_b", "{}")]),
        answer("never"),
    ])
    .await;
    w.tools.cancel_after_call.store(true, Ordering::SeqCst);
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Cancelled);
    assert_eq!(
        t.events,
        [
            "Running",
            "usage",
            "call c1 read_a {}",
            "result c1 read_a ok tainted=false",
            "Cancelled: cancelled",
        ]
    );
    assert_eq!(
        w.steps().await,
        ["1 llm_call idempotent done", "2 tool_call idempotent done"]
    );
    assert_eq!(w.state().await, RunState::Cancelled);
    assert_eq!(w.ran().await, ["read_a {} step2"]);
}

/// Unlike a cancel between steps, this one sends no `RunState` event.
#[tokio::test]
async fn a_cancel_during_the_stream_sets_the_state_only() {
    let mut w = World::new(vec![FakeResponse::Stream {
        deltas: vec![
            Delta::Text("one".into()),
            Delta::Text("two".into()),
            Delta::Done(FinishReason::Stop),
        ],
        // The cancel arrives during the wait for the second piece.
        per_delta_delay: Duration::from_millis(500),
    }])
    .await;
    w.cancel_on_text = true;
    let budget = w.budget(1_000_000, "stop").await;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Cancelled);
    assert_eq!(t.events, ["Running", "text one"]);
    assert_eq!(w.steps().await, ["1 llm_call idempotent open"]);
    assert_eq!(w.state().await, RunState::Cancelled);
    assert_eq!(w.audit().await, [RESIDENCY]);
    assert_eq!(w.reserved(budget).await, 0);
}

#[tokio::test]
async fn a_run_that_uses_up_its_steps_fails_and_says_how_many() {
    let mut w = World::new(vec![calls(&[("c1", "read_a", "{}")])]).await;
    w.max_steps = 2;
    let t = w.run().await;
    assert_eq!(t.outcome.unwrap(), RunState::Failed);
    assert_eq!(
        t.events,
        [
            "Running",
            "usage",
            "call c1 read_a {}",
            "result c1 read_a ok tainted=false",
            "Failed: step limit reached (2 steps) without a final answer",
        ]
    );
    assert_eq!(
        w.steps().await,
        ["1 llm_call idempotent done", "2 tool_call idempotent done"]
    );
    assert_eq!(w.state().await, RunState::Failed);
}
