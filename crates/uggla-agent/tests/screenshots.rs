//! Desktop screenshots reach the model only when the bot opts in and the model can see, and the
//! pictures are never stored with the run.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uggla_agent::{
    AgentError, GovernanceContext, RunConfig, ToolExecutor, ToolOutput,
    execute_or_resume_run_governed,
};
use uggla_core::{OrgResidency, ProviderZdrMetadata, Region, SandboxId, SubjectId, ZdrStatus};
use uggla_llm::{
    CompletionRequest, Delta, FakeProvider, FakeResponse, FinishReason, IMAGE_NOT_SENT_NOTE,
    PriceTable, ProviderCallContext, Role, ToolCall, ToolDefinition,
};
use uggla_store::{
    BotRecord, BotState, MessageRole, OrgScope, RunRecord, RunState, SandboxRecord, SessionRecord,
    Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

const PIXELS: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB";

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

struct Screenshot;

#[async_trait]
impl ToolExecutor for Screenshot {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "desktop_screenshot".into(),
            description: "Take a screenshot".into(),
            input_schema: json!({"type":"object"}),
        }]
    }
    fn is_idempotent(&self, _name: &str) -> bool {
        true
    }
    async fn execute(&self, _call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Ok(ToolOutput {
            summary: "saved /workspace/screenshots/shot-1.png".into(),
            raw_json: json!({"image": {"media_type": "image/png", "data_base64": PIXELS}}),
            idempotent: true,
            tainted: true,
        })
    }
}

fn screenshot_call(id: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::ToolCallStart {
                index: 0,
                id: id.into(),
                name: "desktop_screenshot".into(),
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

fn answer() -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::Text("The editor is open.".into()),
            Delta::Done(FinishReason::Stop),
        ],
        per_delta_delay: Duration::from_millis(1),
    }
}

/// Runs three screenshots and an answer; returns what the model was sent and every stored step.
async fn run(
    provider: FakeProvider,
    opt_in: bool,
    name: &str,
) -> (Vec<CompletionRequest>, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let store = setup_store(&dir, name).await;
    let scope = store.local_scope().await.unwrap();
    let human = SubjectId::new();
    let (bot_id, session_id, sandbox_id) = seed_sandbox(&*scope, human).await;
    let msg_enc = scope.seal_interim(b"What is on the screen?").unwrap();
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
    for id in ["c1", "c2", "c3"] {
        provider.push_response(screenshot_call(id)).await;
    }
    provider.push_response(answer()).await;
    let cfg = RunConfig {
        worker_id: "w1".into(),
        provider_ctx: ProviderCallContext {
            org_residency: OrgResidency::Eu,
            waiver: None,
            now: Utc::now(),
        },
        model: "fake-model".into(),
        system_prompt: None,
        max_steps: 10,
        sandbox_id: Some(sandbox_id),
    };
    let gov = GovernanceContext {
        screenshots_to_model: opt_in,
        ..GovernanceContext::legacy_unrestricted()
    };
    let state = execute_or_resume_run_governed(
        &*scope,
        &provider,
        &Screenshot,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
        &gov,
    )
    .await
    .unwrap();
    assert_eq!(state, RunState::Completed);
    let mut stored = Vec::new();
    for step in scope.steps().list_steps(run_id).await.unwrap() {
        for enc in [Some(step.intent_enc), step.result_enc]
            .into_iter()
            .flatten()
        {
            stored.extend_from_slice(&scope.unseal_interim(&enc).unwrap());
        }
    }
    (provider.recorded_calls().await, stored)
}

fn metadata() -> Option<ProviderZdrMetadata> {
    Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    })
}

#[tokio::test]
async fn a_model_that_can_see_gets_the_last_two_screenshots_and_none_are_stored() {
    let (calls, stored) = run(FakeProvider::new(metadata()).with_vision(), true, "see.db").await;
    assert_eq!(calls.len(), 4);
    assert!(
        !calls[0].enable_vision,
        "nothing to show before the first screenshot"
    );
    let last = &calls[3];
    assert!(last.enable_vision);
    let tool_msgs: Vec<_> = last
        .messages
        .iter()
        .filter(|m| m.role == Role::Tool)
        .collect();
    assert_eq!(tool_msgs.len(), 3);
    assert!(
        tool_msgs[0].images.is_empty(),
        "the oldest picture is dropped"
    );
    assert!(tool_msgs[0].content.contains("older screenshot"));
    assert_eq!(tool_msgs[1].images.len(), 1);
    assert_eq!(tool_msgs[2].images[0].data_base64, PIXELS);
    let stored = String::from_utf8_lossy(&stored);
    assert!(
        !stored.contains(PIXELS),
        "pictures are never stored with the run"
    );
}

#[tokio::test]
async fn no_pictures_unless_the_bot_opts_in() {
    let (calls, _) = run(FakeProvider::new(metadata()).with_vision(), false, "off.db").await;
    assert!(calls.iter().all(|c| !c.enable_vision && !c.has_images()));
}

#[tokio::test]
async fn a_model_that_cannot_see_is_told_a_screenshot_was_taken() {
    let (calls, _) = run(FakeProvider::new(metadata()), true, "blind.db").await;
    let last = &calls[3];
    assert!(!last.enable_vision && !last.has_images());
    let tool = last
        .messages
        .iter()
        .rfind(|m| m.role == Role::Tool)
        .unwrap();
    assert!(tool.content.contains(IMAGE_NOT_SENT_NOTE));
}
