use chrono::{Duration, Utc};
use tempfile::tempdir;
use uggla_approvals::decision::{ApprovalSigner, compute_request_hash, verify_decision_signature};
use uggla_approvals::error::ApprovalsError;
use uggla_approvals::expiry::expire_overdue_approvals;
use uggla_approvals::queue::{ApprovalRequestInput, ApprovalService};
use uggla_core::{OrgResidency, SubjectId};
use uggla_store::{BotRecord, BotState, RunRecord, RunState, SessionRecord, Store, audit};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn approvals_signing_substitution_guard_scope_and_expiry() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("appr.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
        audit_kek: Some([0x77u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let _ = store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();

    let now = audit::normalize_timestamp(Utc::now());
    let sub = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "appr-bot".into(),
            owner_subject: sub,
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
            org_id,
            bot_id,
            subject_id: sub,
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
            org_id,
            session_id: sess_id,
            bot_id,
            state: RunState::Running,
            claimed_by: None,
            claim_expires_at: None,
            tainted: true,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();

    let signer = ApprovalSigner::generate();
    let req_hash = compute_request_hash(
        run_id,
        1,
        "fill_secret",
        br#"{"handle":"secret://site/login"}"#,
        Some("https://example.com"),
        true,
    );

    let pending = ApprovalService::request_approval(
        scope.as_ref(),
        ApprovalRequestInput {
            run_id,
            step_no: 1,
            request_hash: req_hash,
            tool_name: Some("fill_secret".into()),
            summary: "fill login".into(),
            risk_class: "secret_use".into(),
            origin: Some("https://example.com".into()),
            tainted: true,
            ttl: Duration::minutes(5),
            actor: sub,
            now,
        },
    )
    .await
    .unwrap();

    // Substitution attempt with wrong request_hash fails closed
    let bad_hash = compute_request_hash(
        run_id,
        1,
        "fill_secret",
        br#"{"handle":"secret://other/bank"}"#,
        Some("https://evil.example"),
        true,
    );
    let sub_err = ApprovalService::decide_approval(
        scope.as_ref(),
        pending.id,
        true,
        "once",
        &signer,
        sub,
        bad_hash,
        now + Duration::seconds(1),
    )
    .await
    .unwrap_err();
    assert!(matches!(sub_err, ApprovalsError::Conflict(_)));

    // Using a secret never becomes a standing rule, and refusing that leaves it undecided.
    let always = ApprovalService::decide_approval(
        scope.as_ref(),
        pending.id,
        true,
        "always",
        &signer,
        sub,
        req_hash,
        now + Duration::seconds(1),
    )
    .await
    .unwrap_err();
    assert!(matches!(always, ApprovalsError::InvalidInput(_)));
    assert!(scope.policy_rules().list().await.unwrap().is_empty());

    let decided = ApprovalService::decide_approval(
        scope.as_ref(),
        pending.id,
        true,
        "once",
        &signer,
        sub,
        req_hash,
        now + Duration::seconds(2),
    )
    .await
    .unwrap();
    assert_eq!(decided.state, "approved");
    assert!(verify_decision_signature(&signer.verifying_key(), &decided).is_ok());

    // Duplicate decision fails closed
    assert!(
        ApprovalService::decide_approval(
            scope.as_ref(),
            pending.id,
            true,
            "once",
            &signer,
            sub,
            req_hash,
            now + Duration::seconds(3),
        )
        .await
        .is_err()
    );

    // Expiry sweeper marks overdue pending approvals expired
    let req2 = ApprovalService::request_approval(
        scope.as_ref(),
        ApprovalRequestInput {
            run_id,
            step_no: 2,
            request_hash: bad_hash,
            tool_name: Some("fill_secret".into()),
            summary: "expiring action".into(),
            risk_class: "send".into(),
            origin: None,
            tainted: false,
            ttl: Duration::seconds(10),
            actor: sub,
            now,
        },
    )
    .await
    .unwrap();
    let expired_cnt = expire_overdue_approvals(scope.as_ref(), now + Duration::seconds(15))
        .await
        .unwrap();
    assert_eq!(expired_cnt, 1);
    assert_eq!(
        scope.approvals().get(req2.id).await.unwrap().unwrap().state,
        "expired"
    );

    // Audit chain remained valid across all approval lifecycle events
    assert!(scope.audit().verify(1).await.unwrap().is_valid());
}
