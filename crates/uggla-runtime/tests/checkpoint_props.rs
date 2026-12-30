use proptest::prelude::*;
use tempfile::tempdir;
use uggla_agent_types::ToolOutput;
use uggla_core::{OrgResidency, SubjectId};
use uggla_runtime::agent_loop::redact_tool_args;
use uggla_runtime::checkpoint::{
    RecoveryAction, StepIntent, StepKind, StepResult, classify_step_on_resume,
};
use uggla_store::{
    BotRecord, BotState, MessageRole, RunRecord, RunState, RunStepRecord, SessionRecord, Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[test]
fn redact_tool_args_masks_secrets_and_tokens() {
    let raw = r#"{"url":"https://example.org","api_key":"sk-secret-123","token":"tok_abc"}"#;
    let masked = redact_tool_args(raw);
    assert!(!masked.contains("sk-secret-123"));
    assert!(!masked.contains("tok_abc"));
    assert!(masked.contains("example.org"));
}

proptest! {
    #[test]
    fn checkpoint_recovery_never_repeats_completed_or_unsafe_steps(
        steps in proptest::collection::vec((any::<bool>(), any::<bool>()), 1..12)
    ) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempdir().unwrap();
            let store = SqliteStore::open(SqliteStoreConfig {
                db_path: dir.path().join("prop.db"),
                key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
                audit_kek: Some([0x32u8; 32]),
                max_connections: 2,
            }).await.unwrap();
            store.migrate().await.unwrap();
            let org = uggla_core::LOCAL_ORG_ID;
            store.ensure_org(org, OrgResidency::Other).await.unwrap();
            let scope = store.scope(org).await.unwrap();
            let now = chrono::Utc::now();
            let sub = SubjectId::new();
            let bot_id = Uuid::new_v4();
            scope.bots().upsert(BotRecord {
                id: bot_id, org_id: org, name: "b".into(), owner_subject: sub,
                config: serde_json::json!({}), state: BotState::Active, created_at: now, updated_at: now,
            }).await.unwrap();
            let sess_id = Uuid::new_v4();
            scope.sessions().create(SessionRecord {
                id: sess_id, org_id: org, bot_id, subject_id: sub, title: None, created_at: now,
            }).await.unwrap();
            let run_id = Uuid::new_v4();
            scope.runs().create(RunRecord {
                id: run_id, org_id: org, session_id: sess_id, bot_id,
                state: RunState::Running, claimed_by: Some("w".into()),
                claim_expires_at: None, tainted: false, created_at: now, finished_at: None,
            }).await.unwrap();
            let _ = scope.messages().append(sess_id, sub, MessageRole::User, scope.seal_interim(b"hi").unwrap(), "org_interim_kek_v1", false).await.unwrap();

            for (idx, (idempotent, has_result)) in steps.iter().enumerate() {
                let step_no = (idx + 1) as u32;
                let intent = StepIntent {
                    kind: StepKind::ToolCall,
                    model: "fake-model".into(),
                    tool_call: None,
                };
                let intent_enc = scope.seal_interim(&serde_json::to_vec(&intent).unwrap()).unwrap();
                let result_enc = if *has_result {
                    let res = StepResult {
                        assistant_text: "ok".into(),
                        tool_calls: vec![],
                        tool_output: Some(ToolOutput {
                            summary: "done".into(),
                            raw_json: serde_json::json!({"ok": true}),
                            idempotent: *idempotent,
                            tainted: true,
                        }),
                        tainted: true, answered_by: None, };
                    Some(scope.seal_interim(&serde_json::to_vec(&res).unwrap()).unwrap())
                } else {
                    None
                };

                let rec = RunStepRecord {
                    run_id,
                    org_id: org,
                    step_no,
                    kind: "tool_call".into(),
                    idempotency_key: format!("{run_id}:{step_no}"),
                    idempotent: *idempotent,
                    intent_enc,
                    result_enc,
                    started_at: now,
                    finished_at: has_result.then_some(now),
                };
                let action = classify_step_on_resume(&rec, scope.as_ref()).unwrap();
                match (has_result, idempotent, action) {
                    (true, _, RecoveryAction::SkipCompleted(_)) => {}
                    (false, true, RecoveryAction::RetryIdempotent(_, _)) => {}
                    (false, false, RecoveryAction::PauseNeedsAttention(_, _)) => {}
                    other => panic!("wrong recovery action: {other:?}"),
                }
            }
        });
    }
}
