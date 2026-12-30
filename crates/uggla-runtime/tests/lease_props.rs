use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use proptest::prelude::*;
use serde_json::json;
use tokio::sync::{Barrier, mpsc};
use tokio_util::sync::CancellationToken;
use uggla_agent_types::{AgentError, ToolExecutor, ToolOutput};
use uggla_core::{
    ActorId, OrgResidency, ProviderZdrMetadata, Region, SandboxId, SubjectId, ZdrStatus,
};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderCallContext, ToolCall,
    ToolDefinition,
};
use uggla_runtime::agent_loop::{RunConfig, execute_or_resume_run};
use uggla_runtime::context::AgentEvent;
use uggla_runtime::lease::ControlLeaseService;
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

#[tokio::test]
async fn hundred_concurrent_contenders_exactly_one_wins_lease() {
    let dir = tempfile::tempdir().unwrap();
    let store = setup_store(&dir, "sc003.db").await;
    let scope = store.local_scope().await.unwrap();
    let owner = SubjectId::new();
    let (_, _, sandbox_id) = seed_sandbox(&*scope, owner).await;

    let contenders = 100usize;
    let barrier = Arc::new(Barrier::new(contenders));
    let mut handles = Vec::with_capacity(contenders);
    let now = Utc::now();

    for _ in 0..contenders {
        let store_c = Arc::clone(&store);
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            let s = store_c.local_scope().await.unwrap();
            let sub = SubjectId::new();
            b.wait().await;
            ControlLeaseService::acquire(&*s, sandbox_id, sub, ActorId(sub.0), now, 60).await
        }));
    }

    let mut winners = Vec::new();
    let mut conflicts = 0usize;
    for h in handles {
        match h.await.unwrap() {
            Ok(lease) => winners.push(lease),
            Err(AgentError::LeaseConflict(_)) => conflicts += 1,
            Err(other) => panic!("unexpected lease race error: {other}"),
        }
    }

    assert_eq!(winners.len(), 1, "SC-003 requires zero double grants");
    assert_eq!(conflicts, 99);

    let winner = &winners[0];
    let held = ControlLeaseService::active_holder(&*scope, sandbox_id, now)
        .await
        .unwrap()
        .expect("active lease exists");
    assert_eq!(held.id, winner.id);
    assert_eq!(held.holder_subject, winner.holder_subject);

    // Wrong lease_id even with matching holder_subject must NOT release (catches || -> && mutant)
    assert!(
        !ControlLeaseService::release(
            &*scope,
            Uuid::new_v4(),
            sandbox_id,
            winner.holder_subject,
            ActorId(winner.holder_subject.0),
            "wrong_id",
            now,
        )
        .await
        .unwrap()
    );
    // Active non-expired lease must NOT be expired by expire_if_stale before expires_at
    assert!(
        !ControlLeaseService::expire_if_stale(
            &*scope,
            sandbox_id,
            ActorId(winner.holder_subject.0),
            now
        )
        .await
        .unwrap()
    );

    // Release and verify a fresh contender can now acquire
    assert!(
        ControlLeaseService::release(
            &*scope,
            winner.id,
            sandbox_id,
            winner.holder_subject,
            ActorId(winner.holder_subject.0),
            "handback",
            now + ChronoDuration::seconds(1),
        )
        .await
        .unwrap()
    );
    // Re-running expire_if_stale when no unreleased lease exists returns Ok(false)
    assert!(
        !ControlLeaseService::expire_if_stale(
            &*scope,
            sandbox_id,
            ActorId(winner.holder_subject.0),
            now
        )
        .await
        .unwrap()
    );
    let next_sub = SubjectId::new();
    let second = ControlLeaseService::acquire(
        &*scope,
        sandbox_id,
        next_sub,
        ActorId(next_sub.0),
        now + ChronoDuration::seconds(2),
        60,
    )
    .await
    .unwrap();
    assert_eq!(second.holder_subject, next_sub);

    // Exact expires_at boundary MUST expire immediately (catches > vs >= mutant)
    assert!(
        ControlLeaseService::expire_if_stale(
            &*scope,
            sandbox_id,
            ActorId(next_sub.0),
            second.expires_at
        )
        .await
        .unwrap()
    );

    let audit_rows = scope.audit().list_from(1).await.unwrap();
    for row in audit_rows
        .iter()
        .filter(|r| r.action_class.starts_with("lease."))
    {
        assert_ne!(row.payload_hmac, [0u8; 32]);
        assert_ne!(row.payload_hmac, [1u8; 32]);
    }
}

#[derive(Debug, Clone)]
enum Op {
    Acquire(usize),
    Heartbeat(usize),
    Release(usize),
    Advance(i64),
}

fn op_strategy() -> impl Strategy<Value = Vec<Op>> {
    prop::collection::vec(
        prop_oneof![
            (0usize..3).prop_map(Op::Acquire),
            (0usize..3).prop_map(Op::Heartbeat),
            (0usize..3).prop_map(Op::Release),
            (1i64..45).prop_map(Op::Advance),
        ],
        1..25,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn lease_state_machine_enforces_single_holder_invariants(ops in op_strategy()) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let dir = tempfile::tempdir().unwrap();
            let store = setup_store(&dir, "prop.db").await;
            let scope = store.local_scope().await.unwrap();
            let subjects = [SubjectId::new(), SubjectId::new(), SubjectId::new()];
            let (_, _, sandbox_id) = seed_sandbox(&*scope, subjects[0]).await;

            let mut now = Utc::now();
            let mut model_holder: Option<(Uuid, usize, chrono::DateTime<Utc>)> = None;

            for op in ops {
                match op {
                    Op::Acquire(idx) => {
                        let res = ControlLeaseService::acquire(
                            &*scope,
                            sandbox_id,
                            subjects[idx],
                            ActorId(subjects[idx].0),
                            now,
                            20,
                        )
                        .await;
                        match model_holder {
                            Some((_, _, exp)) if exp > now => {
                                prop_assert!(matches!(res, Err(AgentError::LeaseConflict(_))));
                            }
                            _ => {
                                let lease = res.expect("acquire when unlocked/expired succeeds");
                                model_holder = Some((lease.id, idx, lease.expires_at));
                            }
                        }
                    }
                    Op::Heartbeat(idx) => {
                        if let Some((lid, holder_idx, exp)) = model_holder {
                            let res = ControlLeaseService::heartbeat(
                                &*scope,
                                lid,
                                subjects[idx],
                                now,
                                20,
                            )
                            .await;
                            if idx == holder_idx && exp > now {
                                let updated = res.expect("active holder heartbeat succeeds");
                                model_holder = Some((updated.id, idx, updated.expires_at));
                            } else {
                                prop_assert!(res.is_err());
                            }
                        }
                    }
                    Op::Release(idx) => {
                        if let Some((lid, holder_idx, exp)) = model_holder {
                            let released = ControlLeaseService::release(
                                &*scope,
                                lid,
                                sandbox_id,
                                subjects[idx],
                                ActorId(subjects[idx].0),
                                "prop_release",
                                now,
                            )
                            .await
                            .unwrap();
                            if idx == holder_idx && exp > now {
                                prop_assert!(released);
                                model_holder = None;
                            } else {
                                prop_assert!(!released);
                            }
                        }
                    }
                    Op::Advance(dt) => {
                        now += ChronoDuration::seconds(dt);
                        let expired = ControlLeaseService::expire_if_stale(
                            &*scope,
                            sandbox_id,
                            ActorId(subjects[0].0),
                            now,
                        )
                        .await
                        .unwrap();
                        if let Some((_, _, exp)) = model_holder
                            && exp <= now
                        {
                            prop_assert!(expired);
                            model_holder = None;
                        }
                    }
                }

                // Invariant: active_holder matches our model's single active holder
                let db_active = ControlLeaseService::active_holder(&*scope, sandbox_id, now)
                    .await
                    .unwrap();
                match (db_active, model_holder) {
                    (Some(row), Some((lid, holder_idx, exp))) if exp > now => {
                        prop_assert_eq!(row.id, lid);
                        prop_assert_eq!(row.holder_subject, subjects[holder_idx]);
                    }
                    (None, _) => {}
                    other => prop_assert!(false, "holder mismatch: {other:?}"),
                }
            }
            Ok(())
        })?;
    }
}

struct LeaseTriggeringTool {
    store: Arc<SqliteStore>,
    sandbox_id: SandboxId,
    human: SubjectId,
    calls: AtomicUsize,
}

#[async_trait]
impl ToolExecutor for LeaseTriggeringTool {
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
        self.calls.fetch_add(1, Ordering::SeqCst);
        let scope = self.store.local_scope().await?;
        let _lease = ControlLeaseService::acquire(
            &*scope,
            self.sandbox_id,
            self.human,
            ActorId(self.human.0),
            Utc::now(),
            60,
        )
        .await?;
        Ok(ToolOutput {
            summary: "page opened".into(),
            raw_json: json!({"ok": true}),
            idempotent: true,
            tainted: true,
        })
    }
}

#[tokio::test]
async fn taking_lease_pauses_agent_and_releasing_resumes_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let store = setup_store(&dir, "pause_resume.db").await;
    let scope = store.local_scope().await.unwrap();
    let human = SubjectId::new();
    let (bot_id, session_id, sandbox_id) = seed_sandbox(&*scope, human).await;

    let msg_enc = scope.seal_interim(b"Open dashboard").unwrap();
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
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::ToolCallStart {
                    index: 0,
                    id: "c1".into(),
                    name: "browse".into(),
                },
                Delta::ToolCallArgsDelta {
                    index: 0,
                    json_fragment: "{}".into(),
                },
                Delta::Done(FinishReason::ToolUse),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("Resumed after human handback.".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;

    let tools = LeaseTriggeringTool {
        store: Arc::clone(&store),
        sandbox_id,
        human,
        calls: AtomicUsize::new(0),
    };
    let cfg = RunConfig {
        worker_id: "w1".into(),
        provider_ctx: ProviderCallContext {
            org_residency: OrgResidency::Eu,
            waiver: None,
            now: Utc::now(),
        },
        model: "fake-model".into(),
        system_prompt: None,
        max_steps: 4,
        sandbox_id: Some(sandbox_id),
    };

    let (tx, mut rx) = mpsc::unbounded_channel();
    let state1 = execute_or_resume_run(
        &*scope,
        &provider,
        &tools,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        Some(tx),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(state1, RunState::PausedLease);
    assert_eq!(tools.calls.load(Ordering::SeqCst), 1);

    let mut saw_pause = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(
            ev,
            AgentEvent::RunState {
                state: RunState::PausedLease,
                ..
            }
        ) {
            saw_pause = true;
        }
    }
    assert!(saw_pause, "expected PausedLease AgentEvent");

    let active = ControlLeaseService::active_holder(&*scope, sandbox_id, Utc::now())
        .await
        .unwrap()
        .expect("lease must be held");
    assert!(
        ControlLeaseService::release(
            &*scope,
            active.id,
            sandbox_id,
            human,
            ActorId(human.0),
            "handback",
            Utc::now(),
        )
        .await
        .unwrap()
    );

    let state2 = execute_or_resume_run(
        &*scope,
        &provider,
        &tools,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(state2, RunState::Completed);
    assert_eq!(
        tools.calls.load(Ordering::SeqCst),
        1,
        "resumed run must replay completed tool step rather than re-executing"
    );

    let audit_rows = scope.audit().list_from(1).await.unwrap();
    assert!(
        audit_rows
            .iter()
            .any(|r| r.action_class == "lease.acquired")
    );
    assert!(
        audit_rows
            .iter()
            .any(|r| r.action_class == "lease.released")
    );
}
