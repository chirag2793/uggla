//! A long run summarises its own older steps before they outgrow the model's window, stores the
//! summary as a step, and a resumed run sees the same summary without asking for it again.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uggla_agent::agent_loop::{GovernanceContext, execute_or_resume_run_governed};
use uggla_agent::{AgentError, RunConfig, ToolExecutor, ToolOutput};
use uggla_core::{OrgResidency, ProviderZdrMetadata, Region, SandboxId, SubjectId, ZdrStatus};
use uggla_llm::{
    CompletionRequest, Delta, DeltaStream, FakeProvider, FakeResponse, FinishReason, LlmError,
    LlmProvider, PriceTable, ProviderCallContext, ProviderCapabilities, ProviderKind, ToolCall,
    ToolDefinition, UsageSummary,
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

struct Look;

#[async_trait]
impl ToolExecutor for Look {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "look".into(),
            description: "Look".into(),
            input_schema: json!({"type":"object"}),
        }]
    }
    fn is_idempotent(&self, _name: &str) -> bool {
        true
    }
    async fn execute(&self, _call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Ok(ToolOutput {
            summary: "seen".into(),
            raw_json: json!({}),
            idempotent: true,
            tainted: false,
        })
    }
}

/// Answers the bot's steps from one script and the summaries from another, so the test does not
/// depend on which of two calls made at the same time arrives first.
struct TwoScripts {
    steps: FakeProvider,
    summaries: FakeProvider,
}

#[async_trait]
impl LlmProvider for TwoScripts {
    fn kind(&self) -> ProviderKind {
        self.steps.kind()
    }
    fn capabilities(&self) -> ProviderCapabilities {
        self.steps.capabilities()
    }
    fn metadata(&self) -> Option<&ProviderZdrMetadata> {
        self.steps.metadata()
    }
    async fn stream(
        &self,
        req: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<DeltaStream, LlmError> {
        if req
            .system
            .as_deref()
            .is_some_and(|s| s.contains("working record"))
        {
            self.summaries.stream(req, cancel).await
        } else {
            self.steps.stream(req, cancel).await
        }
    }
    fn usage_of(&self, r: &serde_json::Value, model: &str, table: &PriceTable) -> UsageSummary {
        self.steps.usage_of(r, model, table)
    }
    fn limits_of(&self, headers: &http::HeaderMap) -> Vec<uggla_llm::LabelledFigure> {
        self.steps.limits_of(headers)
    }
}

fn provider() -> TwoScripts {
    let fake = || {
        FakeProvider::new(Some(ProviderZdrMetadata {
            region: Region::EuCentral1,
            zdr_status: ZdrStatus::PlatformManagedZdr,
        }))
    };
    TwoScripts {
        steps: fake(),
        summaries: fake(),
    }
}

/// A step that says about 700 tokens' worth and calls the tool.
fn wordy_step(n: usize) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::Text(format!("step-{n} {}", "word ".repeat(400))),
            Delta::ToolCallStart {
                index: 0,
                id: format!("c{n}"),
                name: "look".into(),
            },
            Delta::ToolCallArgsDelta {
                index: 0,
                json_fragment: "{}".into(),
            },
            Delta::Done(FinishReason::ToolUse),
        ],
        per_delta_delay: Duration::ZERO,
    }
}

fn says(text: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![Delta::Text(text.into()), Delta::Done(FinishReason::Stop)],
        per_delta_delay: Duration::ZERO,
    }
}

fn fails() -> FakeResponse {
    FakeResponse::FailBeforeStream(LlmError::HttpStatus {
        status: 400,
        body: String::new(),
    })
}

struct Setup {
    _dir: tempfile::TempDir,
    store: Arc<SqliteStore>,
    run_id: Uuid,
    cfg: RunConfig,
}

async fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let store = setup_store(&dir, "compaction.db").await;
    let scope = store.local_scope().await.unwrap();
    let human = SubjectId::new();
    let (bot_id, session_id, sandbox_id) = seed_sandbox(&*scope, human).await;
    let msg = scope.seal_interim(b"Do the long task").unwrap();
    scope
        .messages()
        .append(
            session_id,
            human,
            MessageRole::User,
            msg,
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
    Setup {
        _dir: dir,
        store,
        run_id,
        cfg: RunConfig {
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
        },
    }
}

async fn go(s: &Setup, provider: &TwoScripts) -> Result<RunState, AgentError> {
    let scope = s.store.local_scope().await.unwrap();
    let mut gov = GovernanceContext::legacy_unrestricted();
    // About 6,150 tokens of input fit.
    gov.context_window_tokens = Some(9_100);
    execute_or_resume_run_governed(
        &*scope,
        provider,
        &Look,
        s.run_id,
        &s.cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
        &gov,
    )
    .await
}

async fn kinds(s: &Setup) -> Vec<String> {
    let scope = s.store.local_scope().await.unwrap();
    scope
        .steps()
        .list_steps(s.run_id)
        .await
        .unwrap()
        .into_iter()
        .map(|step| step.kind)
        .collect()
}

#[tokio::test]
async fn a_long_run_summarises_its_older_steps_and_keeps_the_recent_ones() {
    let s = setup().await;
    let p = provider();
    for n in 0..9 {
        p.steps.push_response(wordy_step(n)).await;
    }
    p.steps.push_response(says("All done.")).await;
    for _ in 0..4 {
        p.summaries
            .push_response(says("SUMMARY: steps so far found the blue door."))
            .await;
    }
    assert_eq!(go(&s, &p).await.unwrap(), RunState::Completed);

    let asked = p.summaries.recorded_calls().await;
    assert!(!asked.is_empty());
    assert!(asked[0].messages[0].content.contains("step-0"));
    let last = p.steps.recorded_calls().await.pop().unwrap();
    let all: String = last.messages.iter().map(|m| m.content.as_str()).collect();
    assert!(
        all.contains("the blue door"),
        "the summary is in the request"
    );
    assert!(
        all.contains("Do the long task"),
        "the request itself is kept"
    );
    assert!(!all.contains("step-0 "), "old steps are gone");
    assert!(all.contains("step-8 "), "recent steps are word for word");
    assert!(
        !all.contains("shortened to fit"),
        "nothing had to be cut off"
    );
    assert!(kinds(&s).await.contains(&"compact".to_string()));
}

#[tokio::test]
async fn a_resumed_run_uses_the_stored_summary() {
    let s = setup().await;
    let first = provider();
    for n in 0..8 {
        first.steps.push_response(wordy_step(n)).await;
    }
    for _ in 0..4 {
        first
            .summaries
            .push_response(says("SUMMARY: the blue door."))
            .await;
    }
    // The script runs out, so the run stops where it is.
    assert!(go(&s, &first).await.is_err());
    let compactions = |k: Vec<String>| k.iter().filter(|k| *k == "compact").count();
    let before = compactions(kinds(&s).await);
    assert!(before > 0);

    let second = provider();
    second.steps.push_response(says("Finished.")).await;
    assert_eq!(go(&s, &second).await.unwrap(), RunState::Completed);
    let request = second.steps.recorded_calls().await.remove(0);
    let all: String = request
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert!(all.contains("the blue door") && !all.contains("step-0 "));
    assert_eq!(compactions(kinds(&s).await), before, "not paid for again");
}

#[tokio::test]
async fn two_failed_summaries_in_a_row_stop_the_attempts_but_not_the_run() {
    let s = setup().await;
    let p = provider();
    for n in 0..12 {
        p.steps.push_response(wordy_step(n)).await;
    }
    p.steps.push_response(says("Made it.")).await;
    for _ in 0..6 {
        p.summaries.push_response(fails()).await;
    }
    assert_eq!(go(&s, &p).await.unwrap(), RunState::Completed);
    assert_eq!(p.summaries.recorded_calls().await.len(), 2);
}
