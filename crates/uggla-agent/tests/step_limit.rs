//! The last steps of a run are tool-free, so a run that is still working when it runs low on
//! steps ends with an answer instead of a bare "Failed".

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uggla_agent::{AgentError, RunConfig, ToolExecutor, ToolOutput, execute_or_resume_run};
use uggla_core::{OrgResidency, ProviderZdrMetadata, Region, SandboxId, SubjectId, ZdrStatus};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderCallContext, ToolCall,
    ToolDefinition,
};
use uggla_store::{
    BotRecord, BotState, MessageRole, OrgScope, RunRecord, RunState, SandboxRecord, SessionRecord,
    Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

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

struct Browse;

/// A tool whose output is large and always the same.
struct BigSame;

#[async_trait]
impl ToolExecutor for BigSame {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Browse.definitions()
    }
    fn is_idempotent(&self, _name: &str) -> bool {
        true
    }
    async fn execute(&self, _call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Ok(ToolOutput {
            summary: "the page text ".repeat(600),
            raw_json: json!({"ok": true}),
            idempotent: true,
            tainted: true,
        })
    }
}

#[async_trait]
impl ToolExecutor for Browse {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "browse".into(),
            description: "Open page".into(),
            input_schema: json!({"type":"object"}),
        }]
    }
    fn is_idempotent(&self, _name: &str) -> bool {
        true
    }
    async fn execute(&self, _call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Ok(ToolOutput {
            summary: "page opened".into(),
            raw_json: json!({"ok": true}),
            idempotent: true,
            tainted: true,
        })
    }
}

fn tool_call(id: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::ToolCallStart {
                index: 0,
                id: id.into(),
                name: "browse".into(),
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

#[tokio::test]
async fn a_run_that_runs_low_on_steps_is_told_to_answer_without_tools() {
    let dir = tempfile::tempdir().unwrap();
    let store = setup_store(&dir, "step_limit.db").await;
    let scope = store.local_scope().await.unwrap();
    let human = SubjectId::new();
    let (bot_id, session_id, sandbox_id) = seed_sandbox(&*scope, human).await;
    let msg_enc = scope.seal_interim(b"Summarise that page").unwrap();
    scope
        .messages()
        .append(
            session_id,
            human,
            MessageRole::User,
            msg_enc,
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

    let provider = FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    }));
    // Two tool rounds, then an answer.
    provider.push_response(tool_call("c1")).await;
    provider.push_response(tool_call("c2")).await;
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("Here is what I found so far.".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;

    let cfg = RunConfig {
        worker_id: "w1".into(),
        provider_ctx: ProviderCallContext {
            org_residency: OrgResidency::Eu,
            waiver: None,
            now: Utc::now(),
        },
        model: "fake-model".into(),
        system_prompt: None,
        max_steps: 5,
        sandbox_id: Some(sandbox_id),
    };
    let state = execute_or_resume_run(
        &*scope,
        &provider,
        &Browse,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(state, RunState::Completed);

    let calls = provider.recorded_calls().await;
    assert_eq!(calls.len(), 3);
    assert!(
        !calls[0].tools.is_empty() && !calls[1].tools.is_empty(),
        "early steps keep tools"
    );
    assert!(calls[2].tools.is_empty(), "the last step offers no tools");
    let last = calls[2].messages.last().unwrap();
    assert!(
        last.content.to_lowercase().contains("out of steps"),
        "the model is told why: {}",
        last.content
    );
}

#[tokio::test]
async fn tools_asked_for_together_cannot_use_up_the_last_step() {
    let dir = tempfile::tempdir().unwrap();
    let store = setup_store(&dir, "parallel.db").await;
    let scope = store.local_scope().await.unwrap();
    let human = SubjectId::new();
    let (bot_id, session_id, sandbox_id) = seed_sandbox(&*scope, human).await;
    let msg_enc = scope.seal_interim(b"Summarise that page").unwrap();
    scope
        .messages()
        .append(
            session_id,
            human,
            MessageRole::User,
            msg_enc,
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

    let provider = FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    }));
    // Three calls at a time: 1 + 3 + 1 + 3 is the whole run, with no step left for the answer.
    for round in 0..2 {
        let mut deltas = Vec::new();
        for index in 0..3 {
            deltas.push(Delta::ToolCallStart {
                index,
                id: format!("c{round}{index}"),
                name: "browse".into(),
            });
            deltas.push(Delta::ToolCallArgsDelta {
                index,
                json_fragment: "{}".into(),
            });
        }
        deltas.push(Delta::Done(FinishReason::ToolUse));
        provider
            .push_response(FakeResponse::Stream {
                deltas,
                per_delta_delay: Duration::from_millis(1),
            })
            .await;
    }
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("Here is what I found so far.".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;

    let cfg = RunConfig {
        worker_id: "w1".into(),
        provider_ctx: ProviderCallContext {
            org_residency: OrgResidency::Eu,
            waiver: None,
            now: Utc::now(),
        },
        model: "fake-model".into(),
        system_prompt: None,
        max_steps: 8,
        sandbox_id: Some(sandbox_id),
    };
    let state = execute_or_resume_run(
        &*scope,
        &provider,
        &Browse,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(state, RunState::Completed);

    let calls = provider.recorded_calls().await;
    assert_eq!(calls.len(), 3);
    let last = &calls[2];
    assert!(last.tools.is_empty());
    assert!(
        last.messages
            .last()
            .unwrap()
            .content
            .contains("out of steps")
    );
    // Every call has its answer, or the provider would refuse the request.
    for id in ["c00", "c01", "c02", "c10", "c11", "c12"] {
        let answers: Vec<_> = last
            .messages
            .iter()
            .filter(|m| m.tool_call_id.as_deref() == Some(id))
            .collect();
        assert_eq!(answers.len(), 1, "{id}");
        assert_eq!(answers[0].content.starts_with("Not run"), id == "c12");
    }
}

#[tokio::test]
async fn old_tool_output_is_shortened_and_a_stuck_run_is_told_so() {
    let dir = tempfile::tempdir().unwrap();
    let store = setup_store(&dir, "efficiency.db").await;
    let scope = store.local_scope().await.unwrap();
    let human = SubjectId::new();
    let (bot_id, session_id, sandbox_id) = seed_sandbox(&*scope, human).await;
    let msg_enc = scope.seal_interim(b"Read the page").unwrap();
    scope
        .messages()
        .append(
            session_id,
            human,
            MessageRole::User,
            msg_enc,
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
    let provider = FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    }));
    // The model asks for the same page six times, then answers.
    for i in 0..6 {
        provider.push_response(tool_call(&format!("c{i}"))).await;
    }
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![Delta::Text("Done.".into()), Delta::Done(FinishReason::Stop)],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;
    let cfg = RunConfig {
        worker_id: "w1".into(),
        provider_ctx: ProviderCallContext {
            org_residency: OrgResidency::Eu,
            waiver: None,
            now: Utc::now(),
        },
        model: "fake-model".into(),
        system_prompt: None,
        max_steps: 40,
        sandbox_id: Some(sandbox_id),
    };
    let state = execute_or_resume_run(
        &*scope,
        &provider,
        &BigSame,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(state, RunState::Completed);

    let calls = provider.recorded_calls().await;
    let last = calls.last().unwrap();
    let tool_texts: Vec<&str> = last
        .messages
        .iter()
        .filter(|m| m.content.contains("the page text"))
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(tool_texts.len(), 6);
    let shortened = tool_texts
        .iter()
        .filter(|t| t.contains("older tool output shortened"))
        .count();
    assert_eq!(shortened, 3, "all but the three newest are shortened");
    assert!(
        tool_texts[3..].iter().all(|t| t.len() > 5000),
        "newest stay whole"
    );
    assert!(
        tool_texts.iter().any(|t| t.contains("same result")),
        "a stuck run is told it is going in circles"
    );
    // The shortened history is much smaller than sending everything.
    let sent: usize = last.messages.iter().map(|m| m.content.len()).sum();
    assert!(sent < 6 * 8400, "sent {sent} bytes");
}
