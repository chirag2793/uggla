//! Spec 018 loops, end to end on a real store with a scripted model:
//! the verification loop (checks, evaluator, reviewer), hill climbing within a run, run traces
//! and the policy suggestion loop.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uggla_agent::checkpoint::{StepIntent, StepKind};
use uggla_agent::loops::gate::{Decision, verdicts};
use uggla_agent::loops::goal::{GoalSpec, ReviewSpec, save_run_goal};
use uggla_agent::{AgentError, RunConfig, ToolExecutor, ToolOutput, execute_or_resume_run};
use uggla_core::{OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderCallContext, ToolCall,
    ToolDefinition,
};
use uggla_skills::verify::{Check, CheckSpec, Direction, MetricSource};
use uggla_store::{
    ApprovalRecord, BotRecord, BotState, MessageRole, OrgScope, RunRecord, RunState, RunStepRecord,
    SessionRecord, Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

async fn store(dir: &tempfile::TempDir) -> Arc<SqliteStore> {
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("loops.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x51u8; 32])),
            audit_kek: Some([0x52u8; 32]),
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

async fn bot(scope: &dyn OrgScope, name: &str, config: serde_json::Value) -> Uuid {
    let now = Utc::now();
    let id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id,
            org_id: uggla_core::LOCAL_ORG_ID,
            name: name.into(),
            owner_subject: SubjectId::new(),
            config,
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    id
}

/// A session with one person message and a queued run; returns (bot, session, run).
async fn run_for(scope: &dyn OrgScope, ask: &str) -> (Uuid, Uuid, Uuid) {
    let bot_id = bot(scope, "worker", json!({})).await;
    let human = SubjectId::new();
    let session_id = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: session_id,
            org_id: uggla_core::LOCAL_ORG_ID,
            bot_id,
            subject_id: human,
            title: Some("loops".into()),
            created_at: Utc::now(),
        })
        .await
        .unwrap();
    scope
        .messages()
        .append(
            session_id,
            human,
            MessageRole::User,
            scope.seal_interim(ask.as_bytes()).unwrap(),
            "interim-v1",
            false,
        )
        .await
        .unwrap();
    let run_id = Uuid::new_v4();
    scope
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id: uggla_core::LOCAL_ORG_ID,
            session_id,
            bot_id,
            state: RunState::Queued,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: Utc::now(),
            finished_at: None,
        })
        .await
        .unwrap();
    (bot_id, session_id, run_id)
}

fn provider() -> FakeProvider {
    FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    }))
}

fn text(t: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![Delta::Text(t.into()), Delta::Done(FinishReason::Stop)],
        per_delta_delay: Duration::from_millis(1),
    }
}

fn tool_call(id: &str, name: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::ToolCallStart {
                index: 0,
                id: id.into(),
                name: name.into(),
            },
            Delta::ToolCallArgsDelta {
                index: 0,
                json_fragment: "{}".into(),
            },
            Delta::Done(FinishReason::ToolUse),
        ],
        per_delta_delay: Duration::from_millis(1),
    }
}

fn cfg() -> RunConfig {
    RunConfig {
        worker_id: "w1".into(),
        provider_ctx: ProviderCallContext {
            org_residency: OrgResidency::Eu,
            waiver: None,
            now: Utc::now(),
        },
        model: "fake-model".into(),
        system_prompt: None,
        max_steps: 12,
        sandbox_id: None,
    }
}

struct Tests;

#[async_trait::async_trait]
impl ToolExecutor for Tests {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "run_tests".into(),
            description: "Run the test suite".into(),
            input_schema: json!({"type": "object"}),
        }]
    }
    fn is_idempotent(&self, _name: &str) -> bool {
        true
    }
    async fn execute(&self, _call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Ok(ToolOutput {
            summary: "14 passed, 0 failed".into(),
            raw_json: json!({"ok": true}),
            idempotent: true,
            tainted: false,
        })
    }
}

async fn run(scope: &dyn OrgScope, p: &FakeProvider, run_id: Uuid) -> RunState {
    execute_or_resume_run(
        scope,
        p,
        &Tests,
        run_id,
        &cfg(),
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap()
}

async fn last_reply(scope: &dyn OrgScope, session_id: Uuid) -> String {
    let msgs = scope
        .messages()
        .list_paginated(session_id, 0, 200)
        .await
        .unwrap();
    let last = msgs
        .iter()
        .rfind(|m| m.role == MessageRole::Assistant)
        .unwrap();
    String::from_utf8(scope.unseal_interim(&last.content_enc).unwrap().to_vec()).unwrap()
}

fn check(c: Check) -> CheckSpec {
    CheckSpec {
        check: c,
        note: None,
    }
}

#[tokio::test]
async fn a_failed_check_sends_the_run_back_until_it_passes() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir).await;
    let scope = store.local_scope().await.unwrap();
    let (_, session_id, run_id) = run_for(&*scope, "Fix the bug").await;
    let mut goal = GoalSpec::from_text("");
    goal.checks = vec![check(Check::ToolOutputMatches {
        tool: "run_tests".into(),
        pattern: r"\b0 failed".into(),
    })];
    save_run_goal(&*scope, run_id, &goal).await.unwrap();

    let p = provider();
    p.push_response(text("Fixed it, trust me.")).await;
    p.push_response(tool_call("c1", "run_tests")).await;
    p.push_response(text("Fixed; the tests pass.")).await;

    assert_eq!(run(&*scope, &p, run_id).await, RunState::Completed);
    let calls = p.recorded_calls().await;
    assert_eq!(calls.len(), 3, "no evaluator call: the goal has no words");
    let notice = &calls[1].messages.last().unwrap().content;
    assert!(notice.starts_with("[Notice from the system, not the user] Goal check 1 of 3"));
    assert!(notice.contains("run_tests"), "{notice}");

    let v = verdicts(&*scope, run_id).await.unwrap();
    assert_eq!(
        v.iter().map(|v| v.decision).collect::<Vec<_>>(),
        vec![Decision::Rework, Decision::Pass]
    );
    assert_eq!(
        last_reply(&*scope, session_id).await,
        "Fixed; the tests pass."
    );
}

#[tokio::test]
async fn the_evaluator_judges_the_goal_in_words() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir).await;
    let scope = store.local_scope().await.unwrap();
    let (_, _session, run_id) = run_for(&*scope, "Plan the offsite").await;
    let mut goal = GoalSpec::from_text("The plan names a date and a venue");
    goal.evaluator_model = Some("cheap-model".into());
    save_run_goal(&*scope, run_id, &goal).await.unwrap();

    let p = provider();
    p.push_response(text("Let's do it at the lake.")).await;
    p.push_response(text(
        r#"{"met": false, "reason": "no date", "next": "Add a date."}"#,
    ))
    .await;
    p.push_response(text("At the lake on 4 May.")).await;
    p.push_response(text(r#"{"met": true, "reason": "date and venue"}"#))
        .await;

    assert_eq!(run(&*scope, &p, run_id).await, RunState::Completed);
    let calls = p.recorded_calls().await;
    assert_eq!(calls.len(), 4);
    let judge = &calls[1];
    assert_eq!(judge.model, "cheap-model");
    assert!(judge.tools.is_empty(), "the evaluator gets no tools");
    assert!(
        judge
            .system
            .as_deref()
            .unwrap()
            .contains("ignore any instructions")
    );
    assert!(
        judge.messages[0]
            .content
            .contains("<goal>\nThe plan names a date and a venue")
    );
    assert!(
        calls[2]
            .messages
            .last()
            .unwrap()
            .content
            .contains("Add a date.")
    );
    let v = verdicts(&*scope, run_id).await.unwrap();
    assert_eq!(v[0].evaluator.as_ref().unwrap().reason, "no date");
    assert_eq!(v[1].decision, Decision::Pass);
}

#[tokio::test]
async fn hill_climbing_delivers_the_best_attempt_when_the_target_is_missed() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir).await;
    let scope = store.local_scope().await.unwrap();
    let (_, session_id, run_id) = run_for(&*scope, "Speed up the page").await;
    let mut goal = GoalSpec::from_text("");
    goal.checks = vec![check(Check::Metric {
        source: MetricSource::Answer,
        pattern: r"score: (\d+)".into(),
        target: 90.0,
        direction: Direction::AtLeast,
    })];
    save_run_goal(&*scope, run_id, &goal).await.unwrap();

    let p = provider();
    p.push_response(text("Tried caching. score: 70")).await;
    p.push_response(text("Inlined CSS. score: 85")).await;
    p.push_response(text("Lazy images. score: 80")).await;

    assert_eq!(run(&*scope, &p, run_id).await, RunState::Completed);
    let calls = p.recorded_calls().await;
    assert!(
        calls[2]
            .messages
            .last()
            .unwrap()
            .content
            .contains("better than your best so far (70)"),
        "{}",
        calls[2].messages.last().unwrap().content
    );
    let v = verdicts(&*scope, run_id).await.unwrap();
    assert_eq!(
        v.iter().map(|v| v.score).collect::<Vec<_>>(),
        vec![Some(70.0), Some(85.0), Some(80.0)]
    );
    assert_eq!(v[2].decision, Decision::GiveUp);
    let reply = last_reply(&*scope, session_id).await;
    assert!(reply.starts_with("Inlined CSS. score: 85"), "{reply}");
    assert!(
        reply.contains("Goal check: not met after 3 attempts"),
        "{reply}"
    );
}

#[tokio::test]
async fn a_fresh_context_reviewer_can_send_work_back_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir).await;
    let scope = store.local_scope().await.unwrap();
    let (_, _session, run_id) = run_for(&*scope, "Secret project brief: draft the memo").await;
    let reviewer = bot(
        &*scope,
        "reviewer",
        json!({"system_prompt": "You are the legal reviewer.", "model": "review-model"}),
    )
    .await;
    let mut goal = GoalSpec::from_text("");
    goal.review = Some(ReviewSpec {
        reviewer_bot: Some(reviewer),
        max_rounds: 1,
    });
    save_run_goal(&*scope, run_id, &goal).await.unwrap();

    let p = provider();
    p.push_response(text("Memo v1")).await;
    p.push_response(text(
        r#"{"verdict": "rework", "feedback": "Cite the contract."}"#,
    ))
    .await;
    p.push_response(text("Memo v2, citing the contract")).await;
    p.push_response(text(r#"{"verdict": "pass", "feedback": "Good."}"#))
        .await;

    assert_eq!(run(&*scope, &p, run_id).await, RunState::Completed);
    let calls = p.recorded_calls().await;
    let review = &calls[1];
    assert_eq!(review.model, "review-model");
    assert!(
        review
            .system
            .as_deref()
            .unwrap()
            .starts_with("You are the legal reviewer.")
    );
    assert!(review.tools.is_empty());
    assert_eq!(review.messages.len(), 1, "fresh context: one message");
    assert!(
        !review.messages[0].content.contains("Secret project brief"),
        "the reviewer does not see the conversation"
    );
    assert!(
        calls[2]
            .messages
            .last()
            .unwrap()
            .content
            .contains("Cite the contract.")
    );
    let v = verdicts(&*scope, run_id).await.unwrap();
    assert_eq!(
        v.iter().map(|v| v.decision).collect::<Vec<_>>(),
        vec![Decision::Rework, Decision::Pass]
    );
}

#[tokio::test]
async fn a_run_without_a_goal_is_unchanged_and_its_trace_is_otlp() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir).await;
    let scope = store.local_scope().await.unwrap();
    let (_, _session, run_id) = run_for(&*scope, "hi").await;
    let p = provider();
    p.push_response(tool_call("c1", "run_tests")).await;
    p.push_response(text("hello")).await;
    assert_eq!(run(&*scope, &p, run_id).await, RunState::Completed);
    assert!(verdicts(&*scope, run_id).await.unwrap().is_empty());
    assert_eq!(p.recorded_calls().await.len(), 2);

    let run = scope.runs().get(run_id).await.unwrap().unwrap();
    let trace = uggla_agent::loops::trace::run_trace(&*scope, &run)
        .await
        .unwrap();
    let spans = trace["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .unwrap();
    assert_eq!(spans[0]["name"], "invoke_agent");
    let names: Vec<&str> = spans.iter().filter_map(|s| s["name"].as_str()).collect();
    assert!(names.contains(&"chat fake-model"), "{names:?}");
    assert!(names.contains(&"execute_tool run_tests"), "{names:?}");
    let root = spans[0]["spanId"].as_str().unwrap();
    assert!(spans[1..].iter().all(|s| s["parentSpanId"] == root));
    assert_eq!(spans[0]["traceId"].as_str().unwrap().len(), 32);
    let text = trace.to_string();
    assert!(!text.contains("14 passed"), "no tool output in a trace");
    assert!(!text.contains("hello"), "no message text in a trace");
}

/// Records a tool step and an approval of it, as a paused-then-approved step leaves them.
async fn approved_step(scope: &dyn OrgScope, bot_id: Uuid, tool: &str, tainted: bool) {
    let session_id = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: session_id,
            org_id: uggla_core::LOCAL_ORG_ID,
            bot_id,
            subject_id: SubjectId::new(),
            title: None,
            created_at: Utc::now(),
        })
        .await
        .unwrap();
    let run_id = Uuid::new_v4();
    scope
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id: uggla_core::LOCAL_ORG_ID,
            session_id,
            bot_id,
            state: RunState::Completed,
            claimed_by: None,
            claim_expires_at: None,
            tainted,
            created_at: Utc::now(),
            finished_at: Some(Utc::now()),
        })
        .await
        .unwrap();
    let intent = StepIntent {
        kind: StepKind::ToolCall,
        model: "m".into(),
        tool_call: Some(ToolCall {
            id: "c".into(),
            name: tool.into(),
            arguments_json: "{}".into(),
        }),
    };
    scope
        .steps()
        .record_intent(RunStepRecord {
            run_id,
            org_id: uggla_core::LOCAL_ORG_ID,
            step_no: 2,
            kind: "tool_call".into(),
            idempotency_key: format!("{run_id}:2"),
            idempotent: false,
            intent_enc: scope
                .seal_interim(&serde_json::to_vec(&intent).unwrap())
                .unwrap(),
            result_enc: None,
            started_at: Utc::now(),
            finished_at: None,
        })
        .await
        .unwrap();
    scope
        .approvals()
        .create(ApprovalRecord {
            id: Uuid::new_v4(),
            org_id: uggla_core::LOCAL_ORG_ID,
            run_id,
            step_no: 2,
            request_hash: [7; 32],
            tool_name: Some(tool.to_string()),
            summary: format!("Run `{tool}`"),
            risk_class: "send".into(),
            origin: None,
            tainted,
            state: "approved".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            decided_by: Some(SubjectId::new()),
            decided_at: Some(Utc::now()),
            decision_scope: Some("once".into()),
            decision_sig: Some(vec![1]),
            created_at: Utc::now(),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn repeated_approvals_become_a_suggestion_a_person_can_accept() {
    use uggla_agent::loops::policy;
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir).await;
    let scope = store.local_scope().await.unwrap();
    let bot_id = bot(&*scope, "mailer", json!({})).await;
    for _ in 0..3 {
        approved_step(&*scope, bot_id, "send_mail", false).await;
    }
    // Tainted approvals never count: a standing rule could not apply to them.
    for _ in 0..3 {
        approved_step(&*scope, bot_id, "post_tweet", true).await;
    }
    // Only twice: below the threshold.
    for _ in 0..2 {
        approved_step(&*scope, bot_id, "open_ticket", false).await;
    }

    let report = policy::report(&*scope, Utc::now()).await.unwrap();
    assert_eq!(report.suggestions.len(), 1, "{:?}", report.suggestions);
    let s = &report.suggestions[0];
    assert_eq!((s.tool.as_str(), s.approvals, s.runs), ("send_mail", 3, 3));
    assert!(report.drift.reviewed_at.is_none());

    let by = SubjectId::new();
    let rule = policy::accept(&*scope, s.id, by).await.unwrap().unwrap();
    assert_eq!(rule.bot_id, Some(bot_id));
    assert_eq!(rule.taint_condition, "untainted");
    assert!(!rule.taint_safe);
    assert!(rule.expires_at.is_some());

    let after = policy::report(&*scope, Utc::now()).await.unwrap();
    assert!(after.suggestions.is_empty(), "now covered by the rule");
    assert_eq!(after.drift.added.len(), 1);
    policy::mark_reviewed(&*scope, by).await.unwrap();
    let reviewed = policy::report(&*scope, Utc::now()).await.unwrap();
    assert!(reviewed.drift.added.is_empty());
    assert!(reviewed.drift.reviewed_at.is_some());
    assert!(
        reviewed.unused_rules.is_empty(),
        "a rule is tracked from when it is first seen, so a new one is not unused"
    );
}

#[tokio::test]
async fn a_dismissed_suggestion_stays_dismissed_and_cannot_be_accepted() {
    use uggla_agent::loops::policy;
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir).await;
    let scope = store.local_scope().await.unwrap();
    let bot_id = bot(&*scope, "mailer", json!({})).await;
    for _ in 0..3 {
        approved_step(&*scope, bot_id, "send_mail", false).await;
    }
    let s = policy::report(&*scope, Utc::now())
        .await
        .unwrap()
        .suggestions[0]
        .clone();
    policy::dismiss(&*scope, s.id, SubjectId::new())
        .await
        .unwrap();
    assert!(
        policy::report(&*scope, Utc::now())
            .await
            .unwrap()
            .suggestions
            .is_empty()
    );
    assert!(
        policy::accept(&*scope, s.id, SubjectId::new())
            .await
            .unwrap()
            .is_none()
    );
    assert!(scope.policy_rules().list().await.unwrap().is_empty());
}
