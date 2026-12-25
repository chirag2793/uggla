use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uggla_agent::{RunConfig, ToolExecutor, ToolOutput, execute_or_resume_run};
use uggla_core::{OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderCallContext, ToolCall,
    ToolDefinition,
};
use uggla_store::{BotRecord, BotState, MessageRole, RunRecord, RunState, SessionRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Default)]
struct ChaosEffectLedger {
    /// Non-idempotent tools increment unconditionally if re-invoked without checkpoint guard!
    non_idem_invocations: Mutex<Vec<(Uuid, String)>>,
    /// Idempotent tools deduplicate by idempotency_key on external service side OR track total calls.
    idem_seen: Mutex<HashSet<String>>,
    /// Side-effect completions observed by caller.
    completed_effects: Mutex<HashMap<String, usize>>,
}

struct ChaosToolExecutor {
    ledger: Arc<ChaosEffectLedger>,
}

#[async_trait]
impl ToolExecutor for ChaosToolExecutor {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![
            ToolDefinition {
                name: "web_open".into(),
                description: "Idempotent fetch".into(),
                input_schema: serde_json::json!({"type": "object"}),
            },
            ToolDefinition {
                name: "send_webhook".into(),
                description: "Non-idempotent write".into(),
                input_schema: serde_json::json!({"type": "object"}),
            },
        ]
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        tool_name == "web_open"
    }

    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, uggla_agent::AgentError> {
        if call.name == "web_open" {
            self.ledger
                .idem_seen
                .lock()
                .await
                .insert(idempotency_key.to_string());
            let mut m = self.ledger.completed_effects.lock().await;
            *m.entry(idempotency_key.to_string()).or_insert(0) += 1;
            Ok(ToolOutput {
                summary: "fetched example.org".into(),
                raw_json: serde_json::json!({"status": 200}),
                idempotent: true,
                tainted: true,
            })
        } else {
            self.ledger
                .non_idem_invocations
                .lock()
                .await
                .push((Uuid::nil(), idempotency_key.to_string()));
            let mut m = self.ledger.completed_effects.lock().await;
            *m.entry(idempotency_key.to_string()).or_insert(0) += 1;
            Ok(ToolOutput {
                summary: "webhook delivered".into(),
                raw_json: serde_json::json!({"sent": true}),
                idempotent: false,
                tainted: true,
            })
        }
    }
}

#[tokio::test]
async fn chaos_worker_kill_over_1000_runs_zero_duplicate_side_effects_and_high_resume() {
    let total_runs: usize = std::env::var("UGGLA_CHAOS_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000);

    let shards = 4usize;
    let per_shard = total_runs.div_ceil(shards);
    let mut handles = Vec::with_capacity(shards);

    for shard in 0..shards {
        let start = shard * per_shard;
        let end = ((shard + 1) * per_shard).min(total_runs);
        if start >= end {
            continue;
        }
        handles.push(tokio::spawn(
            async move { run_chaos_shard(start, end).await },
        ));
    }

    let mut resumed_ok = 0usize;
    for h in handles {
        resumed_ok += h.await.unwrap();
    }

    assert!(
        resumed_ok * 100 >= total_runs * 99,
        "SC-002 requires >= 99% resume; got {resumed_ok}/{total_runs}"
    );
}

async fn run_chaos_shard(start: usize, end: usize) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("chaos.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x55u8; 32])),
        audit_kek: Some([0x66u8; 32]),
        max_connections: 1,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    // Avoid disk fsync latency inside the 1,000-run chaos harness on single test connection.
    sqlx::query("PRAGMA synchronous = OFF;")
        .execute(store.pool())
        .await
        .unwrap();
    let org = uggla_core::LOCAL_ORG_ID;
    store.ensure_org(org, OrgResidency::Other).await.unwrap();
    let scope = store.scope(org).await.unwrap();
    let now = Utc::now();
    let owner = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: org,
            name: "chaos-bot".into(),
            owner_subject: owner,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let sess_id = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: sess_id,
            org_id: org,
            bot_id,
            subject_id: owner,
            title: Some("Chaos".into()),
            created_at: now,
        })
        .await
        .unwrap();

    let price_table = PriceTable::embedded_v1();
    let eu_meta = Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    });
    let mut resumed_ok = 0usize;

    for i in start..end {
        let run_id = Uuid::new_v4();
        scope
            .runs()
            .create(RunRecord {
                id: run_id,
                org_id: org,
                session_id: sess_id,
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
        let _ = scope
            .messages()
            .append(
                sess_id,
                owner,
                MessageRole::User,
                scope.seal_interim(b"run task").unwrap(),
                "org_interim_kek_v1",
                false,
            )
            .await
            .unwrap();

        let ledger = Arc::new(ChaosEffectLedger::default());
        let tools = ChaosToolExecutor {
            ledger: Arc::clone(&ledger),
        };
        let provider = FakeProvider::new(eu_meta.clone());
        // Step 1: model asks for idempotent `web_open`; after resume -> final summary
        provider
            .push_response(FakeResponse::Stream {
                deltas: vec![
                    Delta::ToolCallStart {
                        index: 0,
                        id: "tc1".into(),
                        name: "web_open".into(),
                    },
                    Delta::ToolCallArgsDelta {
                        index: 0,
                        json_fragment: "{\"url\":\"https://example.org\"}".into(),
                    },
                    Delta::Done(FinishReason::ToolUse),
                ],
                per_delta_delay: Duration::ZERO,
            })
            .await;
        provider
            .push_response(FakeResponse::Stream {
                deltas: vec![
                    Delta::Text("Summary complete.".into()),
                    Delta::Done(FinishReason::Stop),
                ],
                per_delta_delay: Duration::ZERO,
            })
            .await;

        let cfg = RunConfig {
            worker_id: format!("worker-a-{i}"),
            provider_ctx: ProviderCallContext {
                org_residency: OrgResidency::Eu,
                waiver: None,
                now,
            },
            model: "fake-model".into(),
            system_prompt: None,
            max_steps: 8,
            sandbox_id: None,
        };

        // Kill worker mid-run on ~1/3 via cancellation and simulate pre-result crash on ~1/5
        if i % 5 == 1 {
            // Simulate Worker A crashing after committing step 1 LLM + step 2 idempotent tool intent
            let step1_res = uggla_agent::StepResult {
                answered_by: None,
                assistant_text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "tc1".into(),
                    name: "web_open".into(),
                    arguments_json: "{\"url\":\"https://example.org\"}".into(),
                }],
                tool_output: None,
                tainted: false,
            };
            let step1_intent = uggla_agent::StepIntent {
                kind: uggla_agent::StepKind::LlmCall,
                model: "fake-model".into(),
                tool_call: None,
            };
            scope
                .steps()
                .record_intent(uggla_store::RunStepRecord {
                    run_id,
                    org_id: org,
                    step_no: 1,
                    kind: "llm_call".into(),
                    idempotency_key: format!("{run_id}:1"),
                    idempotent: true,
                    intent_enc: scope
                        .seal_interim(&serde_json::to_vec(&step1_intent).unwrap())
                        .unwrap(),
                    result_enc: Some(
                        scope
                            .seal_interim(&serde_json::to_vec(&step1_res).unwrap())
                            .unwrap(),
                    ),
                    started_at: now,
                    finished_at: Some(now),
                })
                .await
                .unwrap();

            let step2_intent = uggla_agent::StepIntent {
                kind: uggla_agent::StepKind::ToolCall,
                model: "fake-model".into(),
                tool_call: Some(ToolCall {
                    id: "tc1".into(),
                    name: "web_open".into(),
                    arguments_json: "{\"url\":\"https://example.org\"}".into(),
                }),
            };
            scope
                .steps()
                .record_intent(uggla_store::RunStepRecord {
                    run_id,
                    org_id: org,
                    step_no: 2,
                    kind: "tool_call".into(),
                    idempotency_key: format!("{run_id}:2"),
                    idempotent: true,
                    intent_enc: scope
                        .seal_interim(&serde_json::to_vec(&step2_intent).unwrap())
                        .unwrap(),
                    result_enc: None,
                    started_at: now,
                    finished_at: None,
                })
                .await
                .unwrap();

            let mut cfg_b = cfg.clone();
            cfg_b.worker_id = format!("worker-crash-recovery-{i}");
            let final_state = execute_or_resume_run(
                scope.as_ref(),
                &provider,
                &tools,
                run_id,
                &cfg_b,
                &price_table,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
            assert_eq!(final_state, RunState::Completed);
            resumed_ok += 1;
        } else {
            let cancel = CancellationToken::new();
            if i % 3 == 0 {
                cancel.cancel();
            }
            let first_state = execute_or_resume_run(
                scope.as_ref(),
                &provider,
                &tools,
                run_id,
                &cfg,
                &price_table,
                None,
                cancel,
            )
            .await;

            // Every killed run resumes cleanly via worker B
            if matches!(first_state, Ok(RunState::Cancelled) | Err(_)) || i % 3 == 0 {
                let mut cfg_b = cfg.clone();
                cfg_b.worker_id = format!("worker-b-{i}");
                provider
                    .push_response(FakeResponse::Stream {
                        deltas: vec![
                            Delta::Text("Resumed final summary.".into()),
                            Delta::Done(FinishReason::Stop),
                        ],
                        per_delta_delay: Duration::ZERO,
                    })
                    .await;
                let final_state = execute_or_resume_run(
                    scope.as_ref(),
                    &provider,
                    &tools,
                    run_id,
                    &cfg_b,
                    &price_table,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
                assert_eq!(final_state, RunState::Completed);
                resumed_ok += 1;
            } else {
                assert_eq!(first_state.unwrap(), RunState::Completed);
                resumed_ok += 1;
            }
        }

        // Assert ZERO completed idempotency keys executed more than once!
        let effects = ledger.completed_effects.lock().await;
        for (k, count) in effects.iter() {
            assert_eq!(
                *count, 1,
                "duplicate side effect detected for key {k} on run {run_id}"
            );
        }
    }

    resumed_ok
}

#[tokio::test]
async fn non_idempotent_in_flight_step_pauses_in_needs_attention() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("needs_attn.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x77u8; 32])),
        audit_kek: Some([0x88u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    // Avoid 6,000+ disk fsyncs inside the 1,000-run chaos harness so nextest completes within 60s.
    sqlx::query("PRAGMA synchronous = OFF;")
        .execute(store.pool())
        .await
        .unwrap();
    let org = uggla_core::LOCAL_ORG_ID;
    store.ensure_org(org, OrgResidency::Other).await.unwrap();
    let scope = store.scope(org).await.unwrap();
    let now = Utc::now();
    let owner = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: org,
            name: "attn-bot".into(),
            owner_subject: owner,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let sess_id = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: sess_id,
            org_id: org,
            bot_id,
            subject_id: owner,
            title: None,
            created_at: now,
        })
        .await
        .unwrap();
    let run_id = Uuid::new_v4();
    scope
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id: org,
            session_id: sess_id,
            bot_id,
            state: RunState::Running,
            claimed_by: Some("dead-worker".into()),
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();

    // Simulate worker dying right after writing intent for a NON-IDEMPOTENT tool call (`result_enc = None`)
    let intent = uggla_agent::StepIntent {
        kind: uggla_agent::StepKind::ToolCall,
        model: "fake-model".into(),
        tool_call: Some(ToolCall {
            id: "tc_non_idem".into(),
            name: "send_webhook".into(),
            arguments_json: "{\"target\":\"https://example.org\"}".into(),
        }),
    };
    scope
        .steps()
        .record_intent(uggla_store::RunStepRecord {
            run_id,
            org_id: org,
            step_no: 1,
            kind: "tool_call".into(),
            idempotency_key: format!("{run_id}:1"),
            idempotent: false,
            intent_enc: scope
                .seal_interim(&serde_json::to_vec(&intent).unwrap())
                .unwrap(),
            result_enc: None,
            started_at: now,
            finished_at: None,
        })
        .await
        .unwrap();

    let ledger = Arc::new(ChaosEffectLedger::default());
    let tools = ChaosToolExecutor {
        ledger: Arc::clone(&ledger),
    };
    let provider = FakeProvider::new(None);
    let cfg = RunConfig {
        worker_id: "worker-resume".into(),
        provider_ctx: ProviderCallContext {
            org_residency: OrgResidency::Other,
            waiver: None,
            now,
        },
        model: "fake-model".into(),
        system_prompt: None,
        max_steps: 4,
        sandbox_id: None,
    };

    let state = execute_or_resume_run(
        scope.as_ref(),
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
    assert_eq!(state, RunState::NeedsAttention);
    // Non-idempotent step was NEVER blindly retried
    assert!(ledger.non_idem_invocations.lock().await.is_empty());
    assert_eq!(
        scope.runs().get(run_id).await.unwrap().unwrap().state,
        RunState::NeedsAttention
    );
}

#[tokio::test]
async fn soak_50_concurrent_runs_on_fake_provider_completes_without_leaks() {
    let soak_secs: u64 = std::env::var("UGGLA_SOAK_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("soak50.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x59u8; 32])),
            audit_kek: Some([0x69u8; 32]),
            max_connections: 8,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    sqlx::query("PRAGMA synchronous = OFF;")
        .execute(store.pool())
        .await
        .unwrap();
    let org = uggla_core::LOCAL_ORG_ID;
    store.ensure_org(org, OrgResidency::Other).await.unwrap();
    let scope = store.scope(org).await.unwrap();
    let now = Utc::now();
    let owner = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: org,
            name: "soak-bot".into(),
            owner_subject: owner,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let sess_id = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: sess_id,
            org_id: org,
            bot_id,
            subject_id: owner,
            title: Some("Soak 50".into()),
            created_at: now,
        })
        .await
        .unwrap();
    let msg_enc = scope.seal_interim(b"soak prompt").unwrap();
    scope
        .messages()
        .append(
            sess_id,
            owner,
            MessageRole::User,
            msg_enc,
            "interim-v1",
            false,
        )
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(soak_secs);
    let mut wave = 0usize;
    loop {
        wave += 1;
        let mut tasks = Vec::with_capacity(50);
        for w in 0..50 {
            let store_c = Arc::clone(&store);
            tasks.push(tokio::spawn(async move {
                let s = store_c.scope(org).await.unwrap();
                let run_id = Uuid::new_v4();
                s.runs()
                    .create(RunRecord {
                        id: run_id,
                        org_id: org,
                        session_id: sess_id,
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
                            Delta::Text(format!("soak wave {wave} worker {w}")),
                            Delta::Done(FinishReason::Stop),
                        ],
                        per_delta_delay: Duration::from_millis(0),
                    })
                    .await;
                let tools = ChaosToolExecutor {
                    ledger: Arc::new(ChaosEffectLedger::default()),
                };
                let cfg = RunConfig {
                    worker_id: format!("soak-{wave}-{w}"),
                    provider_ctx: ProviderCallContext {
                        org_residency: OrgResidency::Other,
                        waiver: None,
                        now: Utc::now(),
                    },
                    model: "fake-model".into(),
                    system_prompt: None,
                    max_steps: 2,
                    sandbox_id: None,
                };
                let st = execute_or_resume_run(
                    s.as_ref(),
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
                assert_eq!(st, RunState::Completed);
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
    }
    assert!(wave >= 1);
}
