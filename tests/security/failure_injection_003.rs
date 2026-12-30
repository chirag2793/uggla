use std::sync::Arc;

use chrono::{Duration, Utc};
use tempfile::tempdir;
use tokio::net::TcpListener;
use uggla_approvals::decision::{ApprovalSigner, compute_request_hash, verify_decision_signature};
use uggla_approvals::expiry::expire_overdue_approvals;
use uggla_approvals::policy::{PolicyDecision, PolicyEffect, RiskClass};
use uggla_approvals::queue::{ApprovalRequestInput, ApprovalService};
use uggla_core::{ActorId, SubjectId};
use uggla_store::{BotRecord, BotState, RunRecord, RunState, SessionRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_tools::rehydrate::rehydrate_text;
use uggla_tools::tokenize::Tokenizer;
use uggla_vault::erasure::ErasureService;
use uggla_vault::tombstone::{S3TombstoneConfig, S3TombstoneStore};
use uggla_vault::{
    AwsKmsBackend, AwsKmsConfig, DekScope, LocalKeySource, LocalKeychainBackend, SecretBytes,
    VaultError, VaultService,
};
use uuid::Uuid;
use zeroize::Zeroizing;

async fn unused_closed_endpoint() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    drop(l);
    format!("http://{addr}")
}

#[tokio::test]
async fn failure_injection_kms_outage_s3_outage_clock_skew_and_sig_tampering_fail_closed() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("fi_003.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x33u8; 32])),
        audit_kek: Some([0x77u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let sub = SubjectId::new();
    let now = Utc::now();

    // 1. KMS outage fails closed on secret seal with zero plaintext fallback
    let dead_kms = unused_closed_endpoint().await;
    let kms = Arc::new(
        AwsKmsBackend::new(AwsKmsConfig {
            region: "eu-central-1".into(),
            endpoint_url: Some(dead_kms),
            access_key_id: Some("ak".into()),
            secret_access_key: Some("sk".into()),
            session_token: None,
        })
        .unwrap(),
    );
    let kms_vault = VaultService::new(kms, "arn:aws:kms:eu-central-1:123456789012:key/dead");
    let kms_err = kms_vault
        .put_secret(
            &*scope,
            "kms-outage-secret",
            "api_key",
            &SecretBytes::from_vec(b"NEVER_FALLBACK_PLAINTEXT".to_vec()),
            "https://api.example.com",
            DekScope::Org,
            sub,
            now,
        )
        .await
        .unwrap_err();
    assert!(matches!(kms_err, VaultError::BackendUnavailable(_)));
    assert!(scope.secrets().list().await.unwrap().is_empty());

    // 2. S3 tombstone write failure during GDPR erasure aborts BEFORE shredding active DEKs
    let local_backend = Arc::new(
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x55u8; 32]))).unwrap(),
    );
    let local_vault = VaultService::new(local_backend.clone(), "local://fi-kek");
    let (dek, _) = local_vault
        .ensure_dek(&*scope, DekScope::Subject(sub), now)
        .await
        .unwrap();
    let dead_s3 = unused_closed_endpoint().await;
    let s3_store = S3TombstoneStore::from_config(S3TombstoneConfig {
        bucket: "dead-tombstone-bucket".into(),
        region: "eu-central-1".into(),
        endpoint_url: Some(dead_s3),
        force_path_style: true,
        object_lock_compliance: true,
        org_id,
    })
    .unwrap();
    let er_err = ErasureService::erase_subject(
        &*scope,
        &s3_store,
        local_backend.as_ref(),
        sub,
        ActorId::from_uuid(sub.as_uuid()),
        now,
    )
    .await
    .unwrap_err();
    assert!(matches!(er_err, VaultError::BackendUnavailable(_)));
    let dek_still_active = scope
        .dek_envelopes()
        .get(dek.key_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(dek_still_active.state, "active");

    // 3. Clock skew + expired approval / tampered request hash / bad signature fail closed
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "fi-bot".into(),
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
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();

    let req_hash = compute_request_hash(run_id, 1, "http_post", b"{}", None, false);
    let appr = ApprovalService::request_approval(
        &*scope,
        ApprovalRequestInput {
            run_id,
            step_no: 1,
            request_hash: req_hash,
            tool_name: Some("http_post".into()),
            summary: "test".into(),
            risk_class: "send".into(),
            origin: None,
            tainted: false,
            ttl: Duration::seconds(60),
            actor: sub,
            now,
        },
    )
    .await
    .unwrap();

    // Tampered request hash substitution must be rejected
    let wrong_signer = ApprovalSigner::generate();
    let tampered_hash = [0xAAu8; 32];
    let sub_err = ApprovalService::decide_approval(
        &*scope,
        appr.id,
        true,
        "once",
        &wrong_signer,
        sub,
        tampered_hash,
        now,
    )
    .await
    .unwrap_err();
    assert!(sub_err.to_string().contains("hash"));

    // Valid signer decides, then verifying with wrong public key fails closed
    let signer = ApprovalSigner::generate();
    let decided = ApprovalService::decide_approval(
        &*scope, appr.id, true, "once", &signer, sub, req_hash, now,
    )
    .await
    .unwrap();
    assert!(verify_decision_signature(&wrong_signer.verifying_key(), &decided).is_err());

    // Clock skewed past expiry expires approval
    let expired = expire_overdue_approvals(&*scope, now + Duration::seconds(120))
        .await
        .unwrap();
    assert_eq!(expired, 0); // already decided; test pending expiry
    let pending_req_hash = compute_request_hash(run_id, 2, "http_post", b"{}", None, false);
    let pending = ApprovalService::request_approval(
        &*scope,
        ApprovalRequestInput {
            run_id,
            step_no: 2,
            request_hash: pending_req_hash,
            tool_name: Some("http_post".into()),
            summary: "expiring".into(),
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
    let swept = expire_overdue_approvals(&*scope, now + Duration::seconds(30))
        .await
        .unwrap();
    assert_eq!(swept, 1);
    assert_eq!(
        scope
            .approvals()
            .get(pending.id)
            .await
            .unwrap()
            .unwrap()
            .state,
        "expired"
    );

    // Expired token map purged past TTL fails closed / yields no re-hydration
    let tok_text = Tokenizer::tokenize_and_persist(
        &*scope,
        &local_vault,
        run_id,
        sub,
        "contact alice.fi@example.com",
        now + Duration::seconds(10),
        now,
    )
    .await
    .unwrap();
    let purged = scope
        .token_maps()
        .purge_expired(now + Duration::seconds(30))
        .await
        .unwrap();
    assert_eq!(purged, 1);
    let allow_dec = PolicyDecision {
        effect: PolicyEffect::Allow,
        risk_class: RiskClass::Send,
        matched_rule_ids: vec![],
        reason: "ok".into(),
    };
    let out = rehydrate_text(&*scope, &local_vault, run_id, &tok_text, &allow_dec)
        .await
        .unwrap();
    assert!(!out.contains("alice.fi@example.com"));
}
