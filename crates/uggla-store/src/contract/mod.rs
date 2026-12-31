//! Shared repository contract test suite executed against both Postgres and SQLite stores.

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use uggla_core::{ActorId, OrgId, OrgResidency, SubjectId, Waiver, ZdrStatus};
use uuid::Uuid;

use crate::{
    ApprovalRecord, AuditRow, BackgroundTaskRecord, BotEgressRuleRecord, BotFileDirection,
    BotFileRecord, BotRecord, BotSkillAllowRecord, BotState, BrowserProfileRecord, BudgetRecord,
    ChainStatus, ConnectorBreakerState, ConnectorGrantRecord, ConnectorInstallRecord,
    ConnectorInstallState, ConnectorListingRecord, ConnectorRateStateRecord, ConnectorReviewStatus,
    ConnectorToolRiskRecord, ConnectorTrust, ConnectorVisibility, ControlLeaseRecord,
    DekEnvelopeRecord, EgressRuleEffect, ErasureRequestRecord, EventDeliveryRecord,
    EventDeliveryState, EventSubscriptionRecord, ExtensionPairingRecord, GpuDeviceRecord,
    GpuDeviceState, GpuIsolationKind, GpuPoolRecord, GuestFormat, GuestImageExtraMetadata,
    GuestImageRecord, GuestOs, HelpRequestReason, HelpRequestRecord, HelpRequestState, ImportMode,
    ImportSessionRecord, ImportSource, LocalPcGrantMode, LocalPcGrantRecord, MediaArtifactRecord,
    MemoryRecord, MemoryStatus, MessageRole, NewAudit, NewSecretRecord, PageRecord,
    PolicyLockStateRecord, PolicyRuleRecord, ProposalKind, ProposalRecord, ProposalState,
    ProviderZdrPolicyRecord, ReceiptRecord, RetentionPolicyRecord, RoutineAutonomy, RoutineCatchup,
    RoutineFireRecord, RoutineFireState, RoutineRecord, RunRecord, RunState, RunStepRecord,
    SandboxDeviceRecord, SandboxHostRecord, SandboxRecord, SecretGrantRecord, SessionRecord,
    SkillVersionRecord, Store, StoreError, SttModelRecord, SubjectKeyRecord,
    SurfaceEnablementRecord, TeachRecordingRecord, TokenMapRecord, TrustRootRecord, UpdateChannel,
    UpdateStateRecord, UsageRecord, UsageTotals, audit,
};
use chrono::Duration as ChronoDuration;
use secrecy::SecretString;
use uggla_core::SandboxId;

/// Test-only raw handle implemented by store test harnesses to verify tamper detection,
/// append-only enforcement, and schema-version refusal.
#[async_trait]
pub trait RawStoreControl: Send + Sync {
    /// Attempts an unguarded SQL UPDATE on `audit.action_class`; must fail due to trigger.
    async fn raw_update_audit(
        &self,
        org: OrgId,
        seq: u64,
        new_action: &str,
    ) -> Result<(), StoreError>;
    /// Attempts an unguarded SQL DELETE on `audit`; must fail due to trigger.
    async fn raw_delete_audit(&self, org: OrgId, seq: u64) -> Result<(), StoreError>;
    /// Drops the immutability trigger in a test copy/transaction only to simulate physical
    /// tampering (modify/delete/reorder) and verify `audit().verify()` catches it.
    async fn tamper_modify_audit_row(
        &self,
        org: OrgId,
        seq: u64,
        new_action: &str,
    ) -> Result<(), StoreError>;
    async fn tamper_delete_audit_row(&self, org: OrgId, seq: u64) -> Result<(), StoreError>;
    async fn tamper_swap_audit_seq(
        &self,
        org: OrgId,
        seq_a: u64,
        seq_b: u64,
    ) -> Result<(), StoreError>;
    /// Attempts inserting an invalid waiver (only signed_by set, signed_at NULL) to test CHECK.
    async fn raw_insert_half_waiver(&self, org: OrgId, provider_id: &str)
    -> Result<(), StoreError>;
    /// Inserts a future schema migration row (e.g. version 999) to test `SchemaTooNew`.
    async fn raw_insert_future_migration(&self, version: u32) -> Result<(), StoreError>;
}

/// Runs the complete contract suite (items 1–7 of `contracts/store-repository.md`)
/// against any `Store + RawStoreControl` pair.
pub async fn run_all<S, R>(store: &S, raw: &R, org_a: OrgId, org_b: OrgId)
where
    S: Store + Sync,
    R: RawStoreControl + Sync,
{
    store.migrate().await.expect("initial migrate");
    // Item 7: migrate twice is a no-op.
    store.migrate().await.expect("idempotent second migrate");
    store.health().await.expect("store health");

    store
        .ensure_org(org_a, OrgResidency::Eu)
        .await
        .expect("ensure org A");
    store
        .ensure_org(org_b, OrgResidency::Other)
        .await
        .expect("ensure org B");

    let scope_a = store.scope(org_a).await.expect("scope A");
    let scope_b = store.scope(org_b).await.expect("scope B");

    // Item 1: CRUD round-trips for SubjectKeyRepo, ProviderPolicyRepo, RetentionRepo.
    let sub_a = SubjectId::new();
    let now = audit::normalize_timestamp(Utc::now());
    let sk_rec = SubjectKeyRecord {
        subject_id: sub_a,
        org_id: org_a,
        kms_key_ref: "arn:aws:kms:eu-central-1:111111111111:key/test-key".into(),
        audit_salt_enc: vec![1, 2, 3, 4],
        rotated_at: now,
    };
    scope_a
        .subject_keys()
        .upsert(sk_rec.clone())
        .await
        .expect("upsert subject key");
    assert_eq!(
        scope_a.subject_keys().get(sub_a).await.unwrap(),
        Some(sk_rec.clone())
    );
    assert_eq!(scope_a.subject_keys().list().await.unwrap().len(), 1);

    let waiver = Waiver {
        signed_by: Uuid::new_v4(),
        signed_at: audit::normalize_timestamp(Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap()),
    };
    let pol_rec = ProviderZdrPolicyRecord {
        org_id: org_a,
        provider_id: "anthropic".into(),
        region: "eu-central-1".into(),
        zdr_status: ZdrStatus::PlatformManagedZdr,
        waiver: Some(waiver),
    };
    scope_a
        .provider_policies()
        .upsert(pol_rec.clone())
        .await
        .expect("upsert provider policy");
    assert_eq!(
        scope_a.provider_policies().get("anthropic").await.unwrap(),
        Some(pol_rec)
    );

    let ret_rec = RetentionPolicyRecord {
        org_id: org_a,
        resource_kind: "screenshot".into(),
        ttl_days: 7,
    };
    scope_a
        .retention()
        .upsert(ret_rec.clone())
        .await
        .expect("upsert retention");
    assert_eq!(
        scope_a.retention().get("screenshot").await.unwrap(),
        Some(ret_rec)
    );

    // Invalid retention ttl_days <= 0 maps to StoreError::Constraint on both stores.
    let bad_ret = RetentionPolicyRecord {
        org_id: org_a,
        resource_kind: "bad".into(),
        ttl_days: 0,
    };
    let err = scope_a
        .retention()
        .upsert(bad_ret)
        .await
        .expect_err("ttl_days <= 0 must fail");
    assert!(
        matches!(err, StoreError::Constraint(_)),
        "expected Constraint, got {err:?}"
    );

    // Item 2: Waiver both-or-neither enforced by CHECK constraint.
    let half_err = raw
        .raw_insert_half_waiver(org_a, "half-waiver-provider")
        .await
        .expect_err("half-populated waiver must fail CHECK");
    assert!(
        matches!(half_err, StoreError::Constraint(_)),
        "expected Constraint for half waiver, got {half_err:?}"
    );

    // Item 6: Cross-tenant isolation: scope(B) never sees A's rows.
    assert_eq!(scope_b.subject_keys().get(sub_a).await.unwrap(), None);
    assert!(scope_b.subject_keys().list().await.unwrap().is_empty());
    assert!(scope_b.provider_policies().list().await.unwrap().is_empty());
    assert!(scope_b.retention().list().await.unwrap().is_empty());

    // Item 3: Audit append yields contiguous seq, correct prev_hash, and concurrent appends yield no forks.
    let mut handles = Vec::new();
    let salt = [0x5Au8; 32];
    for i in 0..8u32 {
        let sc = store.scope(org_a).await.expect("scope for task");
        handles.push(tokio::spawn(async move {
            let phmac = audit::compute_payload_hmac(&salt, &("concurrent", i)).unwrap();
            sc.audit()
                .append(NewAudit {
                    id: None,
                    actor_uuid: ActorId::new(),
                    action_class: format!("task.{i}"),
                    payload_hmac: phmac,
                    created_at: None,
                })
                .await
        }));
    }
    let mut appended: Vec<AuditRow> = Vec::new();
    for h in handles {
        appended.push(h.await.unwrap().expect("concurrent append succeeds"));
    }
    appended.sort_by_key(|r| r.seq);
    for (idx, row) in appended.iter().enumerate() {
        assert_eq!(row.seq, (idx as u64) + 1);
    }
    let report = scope_a.audit().verify(1).await.expect("verify chain");
    assert!(report.is_valid(), "expected valid chain: {report:?}");
    assert_eq!(report.checked_rows, 8);
    assert!(scope_b.audit().list_from(1).await.unwrap().is_empty());

    // Destroying subject salt (US3.3) leaves audit chain verification passing.
    assert!(scope_a.subject_keys().delete(sub_a).await.unwrap());
    let report_after_shred = scope_a.audit().verify(1).await.unwrap();
    assert!(report_after_shred.is_valid());

    // Item 5: UPDATE / DELETE on audit rejected.
    let upd_err = raw
        .raw_update_audit(org_a, 1, "tampered")
        .await
        .expect_err("UPDATE on audit must be rejected");
    assert!(
        matches!(upd_err, StoreError::AuditImmutable(_)),
        "expected AuditImmutable, got {upd_err:?}"
    );
    let del_err = raw
        .raw_delete_audit(org_a, 1)
        .await
        .expect_err("DELETE on audit must be rejected");
    assert!(
        matches!(del_err, StoreError::AuditImmutable(_)),
        "expected AuditImmutable, got {del_err:?}"
    );

    // Item 4: verify detects modify / delete / reorder (using test-only raw tamper handle).
    raw.tamper_modify_audit_row(org_a, 3, "tampered")
        .await
        .unwrap();
    let mod_rep = scope_a.audit().verify(1).await.unwrap();
    assert!(matches!(mod_rep.status, ChainStatus::Broken { seq: 3, .. }));

    // Verify reorder detection on org_b
    for i in 0..3u32 {
        let phmac = audit::compute_payload_hmac(&salt, &("b", i)).unwrap();
        scope_b
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::new(),
                action_class: format!("b.{i}"),
                payload_hmac: phmac,
                created_at: None,
            })
            .await
            .unwrap();
    }
    raw.tamper_swap_audit_seq(org_b, 1, 2).await.unwrap();
    let reord_rep = scope_b.audit().verify(1).await.unwrap();
    assert!(matches!(
        reord_rep.status,
        ChainStatus::Broken { seq: 1, .. }
    ));

    // Verify delete detection on org_b (delete seq 1 after restoring? Actually delete seq 2 on a fresh org)
    let org_c = OrgId::new();
    store
        .ensure_org(org_c, OrgResidency::Eu)
        .await
        .expect("ensure org C");
    let scope_c = store.scope(org_c).await.unwrap();
    for i in 0..4u32 {
        let phmac = audit::compute_payload_hmac(&salt, &("c", i)).unwrap();
        scope_c
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::new(),
                action_class: format!("c.{i}"),
                payload_hmac: phmac,
                created_at: None,
            })
            .await
            .unwrap();
    }
    raw.tamper_delete_audit_row(org_c, 2).await.unwrap();
    let del_rep = scope_c.audit().verify(1).await.unwrap();
    assert!(matches!(del_rep.status, ChainStatus::Broken { seq: 2, .. }));

    // Item 8: 002-agent-core repository contract (bots, sandboxes, sessions, messages, runs, steps, connections, usage, leases)
    run_all_002(store, org_a, org_b).await;

    // Item 9: 005-connector-framework repository contract
    run_all_005(store, org_a, org_b).await;

    // Item 7b: DB with higher schema version -> SchemaTooNew.
    raw.raw_insert_future_migration(999).await.unwrap();
    let schema_err = store
        .migrate()
        .await
        .expect_err("higher schema version must yield SchemaTooNew");
    assert_eq!(
        schema_err,
        StoreError::SchemaTooNew {
            found: 999,
            max: crate::migrations::MAX_SCHEMA_VERSION
        }
    );
}

pub async fn run_all_002<S>(store: &S, org_a: OrgId, org_b: OrgId)
where
    S: Store + Sync,
{
    let scope_a = store.scope(org_a).await.expect("scope A 002");
    let scope_b = store.scope(org_b).await.expect("scope B 002");
    let now = audit::normalize_timestamp(Utc::now());
    let owner = SubjectId::new();

    // 1. Bots + Sandboxes + Sessions
    let bot = BotRecord {
        id: Uuid::new_v4(),
        org_id: org_a,
        name: "research-bot".into(),
        owner_subject: owner,
        config: serde_json::json!({"provider": "anthropic"}),
        state: BotState::Active,
        created_at: now,
        updated_at: now,
    };
    scope_a.bots().upsert(bot.clone()).await.unwrap();
    assert_eq!(scope_a.bots().get(bot.id).await.unwrap(), Some(bot.clone()));
    assert_eq!(scope_a.bots().list(false).await.unwrap().len(), 1);
    assert!(scope_b.bots().get(bot.id).await.unwrap().is_none());

    assert!(
        scope_a
            .bots()
            .set_state(bot.id, BotState::Archived)
            .await
            .unwrap()
    );
    assert!(scope_a.bots().list(false).await.unwrap().is_empty());
    assert_eq!(scope_a.bots().list(true).await.unwrap().len(), 1);
    assert!(
        scope_a
            .bots()
            .set_state(bot.id, BotState::Active)
            .await
            .unwrap()
    );

    let sbx = SandboxRecord {
        id: SandboxId::new(),
        org_id: org_a,
        bot_id: bot.id,
        driver: "container".into(),
        state: "running".into(),
        host_ref: Some("local".into()),
        created_at: now,
    };
    scope_a.sandboxes().upsert(sbx.clone()).await.unwrap();
    assert_eq!(
        scope_a.sandboxes().get(sbx.id).await.unwrap(),
        Some(sbx.clone())
    );
    assert_eq!(
        scope_a.sandboxes().list_by_bot(bot.id).await.unwrap().len(),
        1
    );
    assert!(scope_b.sandboxes().get(sbx.id).await.unwrap().is_none());

    let sess = SessionRecord {
        id: Uuid::new_v4(),
        org_id: org_a,
        bot_id: bot.id,
        subject_id: owner,
        title: Some("Example summary".into()),
        created_at: now,
    };
    scope_a.sessions().create(sess.clone()).await.unwrap();
    assert_eq!(
        scope_a.sessions().get(sess.id).await.unwrap(),
        Some(sess.clone())
    );
    assert_eq!(
        scope_a
            .sessions()
            .list_by_bot(bot.id, 10, 0)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(scope_b.sessions().get(sess.id).await.unwrap().is_none());

    // 2. Encrypted Messages + Taint + Pagination
    for idx in 1..=3u64 {
        let pt = format!("message #{idx}");
        let enc = scope_a.seal_interim(pt.as_bytes()).unwrap();
        let rec = scope_a
            .messages()
            .append(
                sess.id,
                owner,
                if idx == 2 {
                    MessageRole::Tool
                } else {
                    MessageRole::User
                },
                enc,
                "org_interim_kek_v1",
                idx == 2,
            )
            .await
            .unwrap();
        assert_eq!(rec.seq, idx);
        assert_eq!(rec.tainted, idx == 2);
    }
    let page1 = scope_a
        .messages()
        .list_paginated(sess.id, 0, 2)
        .await
        .unwrap();
    assert_eq!(page1.len(), 2);
    assert_eq!(page1[0].seq, 1);
    assert_eq!(page1[1].seq, 2);
    let plain2 = scope_a.unseal_interim(&page1[1].content_enc).unwrap();
    assert_eq!(&*plain2, b"message #2");
    let page2 = scope_a
        .messages()
        .list_paginated(sess.id, 2, 2)
        .await
        .unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0].seq, 3);
    assert!(
        scope_b
            .messages()
            .list_paginated(sess.id, 0, 10)
            .await
            .unwrap()
            .is_empty()
    );

    // 3. Runs (claim exclusivity + expiry reclaim + state transitions) + RunSteps (intent/result)
    let run = RunRecord {
        id: Uuid::new_v4(),
        org_id: org_a,
        session_id: sess.id,
        bot_id: bot.id,
        state: RunState::Queued,
        claimed_by: None,
        claim_expires_at: None,
        tainted: false,
        created_at: now,
        finished_at: None,
    };
    scope_a.runs().create(run.clone()).await.unwrap();
    let claimed = scope_a
        .runs()
        .claim_next("worker-1", now, 30)
        .await
        .unwrap()
        .expect("claim 1");
    assert_eq!(claimed.id, run.id);
    assert_eq!(claimed.state, RunState::Running);
    // Second active worker gets None while claim is fresh
    assert!(
        scope_a
            .runs()
            .claim_next("worker-2", now, 30)
            .await
            .unwrap()
            .is_none()
    );
    // Expired claim can be reclaimed
    let reclaimed = scope_a
        .runs()
        .claim_next("worker-2", now + ChronoDuration::seconds(31), 30)
        .await
        .unwrap()
        .expect("reclaim expired");
    assert_eq!(reclaimed.claimed_by.as_deref(), Some("worker-2"));
    // A first claim is not a recovery. Each takeover without a finished step in between counts.
    assert_eq!(scope_a.runs().recoveries(run.id).await.unwrap(), 1);
    let again = scope_a
        .runs()
        .claim_next("worker-2", now + ChronoDuration::seconds(62), 30)
        .await
        .unwrap()
        .expect("reclaim again");
    assert_eq!(again.id, run.id);
    assert_eq!(scope_a.runs().recoveries(run.id).await.unwrap(), 2);
    assert_eq!(scope_b.runs().recoveries(run.id).await.unwrap(), 0);

    let intent_enc = scope_a.seal_interim(b"{\"tool\":\"web_open\"}").unwrap();
    let step = RunStepRecord {
        run_id: run.id,
        org_id: org_a,
        step_no: 1,
        kind: "tool_call".into(),
        idempotency_key: "step-1-key".into(),
        idempotent: true,
        intent_enc,
        result_enc: None,
        started_at: now,
        finished_at: None,
    };
    scope_a.steps().record_intent(step.clone()).await.unwrap();
    // Duplicate idempotency_key -> Conflict
    let mut dup = step.clone();
    dup.step_no = 2;
    assert!(matches!(
        scope_a.steps().record_intent(dup).await,
        Err(StoreError::Conflict(_))
    ));
    // A step without a result can be started again, by its own organisation only.
    let restarted = now + ChronoDuration::seconds(1);
    scope_b
        .steps()
        .restart_step(run.id, 1, restarted)
        .await
        .unwrap();
    let started = scope_a.steps().list_steps(run.id).await.unwrap()[0].started_at;
    assert!(started < restarted);
    scope_a
        .steps()
        .restart_step(run.id, 1, restarted)
        .await
        .unwrap();
    let started = scope_a.steps().list_steps(run.id).await.unwrap()[0].started_at;
    assert_eq!(started, crate::audit::normalize_timestamp(restarted));
    // It can also be forgotten and recorded anew, again by its own organisation only.
    assert!(!scope_b.steps().discard_open_step(run.id, 1).await.unwrap());
    assert!(scope_a.steps().discard_open_step(run.id, 1).await.unwrap());
    assert!(!scope_a.steps().discard_open_step(run.id, 1).await.unwrap());
    assert!(scope_a.steps().list_steps(run.id).await.unwrap().is_empty());
    let mut again = step.clone();
    again.started_at = restarted;
    scope_a.steps().record_intent(again).await.unwrap();
    let res_enc = scope_a.seal_interim(b"{\"ok\":true}").unwrap();
    scope_a
        .steps()
        .record_result(run.id, 1, res_enc, now + ChronoDuration::seconds(1))
        .await
        .unwrap();
    let steps = scope_a.steps().list_steps(run.id).await.unwrap();
    assert_eq!(steps.len(), 1);
    assert!(steps[0].result_enc.is_some());
    assert!(
        !scope_a.steps().discard_open_step(run.id, 1).await.unwrap(),
        "a finished step stays"
    );
    scope_a
        .steps()
        .restart_step(run.id, 1, now + ChronoDuration::seconds(9))
        .await
        .unwrap();
    let started = scope_a.steps().list_steps(run.id).await.unwrap()[0].started_at;
    assert_eq!(
        started,
        crate::audit::normalize_timestamp(restarted),
        "a finished step keeps its start"
    );

    assert!(
        scope_a
            .runs()
            .update_state(
                run.id,
                RunState::Completed,
                true,
                Some(now + ChronoDuration::seconds(2))
            )
            .await
            .unwrap()
    );
    assert!(scope_b.runs().get(run.id).await.unwrap().is_none());

    // 4. ProviderConnections interim encrypted storage + UsageRecords
    let conn_id = Uuid::new_v4();
    let secret = SecretString::from("sk-uggla-contract-test-secret".to_string());
    let rec = scope_a
        .provider_connections()
        .upsert_encrypted(
            conn_id,
            "openai",
            Some("https://api.openai.com/v1"),
            Some(&secret),
            "org_interim_kek_v1",
            Some("default-openai"),
        )
        .await
        .unwrap();
    assert_ne!(
        rec.key_enc.as_deref().unwrap_or_default(),
        b"sk-uggla-contract-test-secret"
    );
    assert!(!format!("{rec:?}").contains("sk-uggla-contract-test-secret"));
    let (_, decrypted) = scope_a
        .provider_connections()
        .get_decrypted(conn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(decrypted.unwrap().as_str(), "sk-uggla-contract-test-secret");
    assert!(
        scope_b
            .provider_connections()
            .list()
            .await
            .unwrap()
            .is_empty()
    );

    let usage = UsageRecord {
        id: Uuid::new_v4(),
        org_id: org_a,
        run_id: Some(run.id),
        provider: "openai".into(),
        model: "gpt-4o".into(),
        input_tokens: Some(120),
        output_tokens: Some(45),
        cached_tokens: Some(80),
        figure_kind: "computed".into(),
        cost_micro_eur: Some(690),
        reported_cost_micro: Some(12_500),
        reported_currency: Some("USD".into()),
        price_table_version: Some("2026-12-06.v1".into()),
        created_at: now,
    };
    scope_a.usage().record(usage.clone()).await.unwrap();
    assert_eq!(
        scope_a.usage().list_by_run(run.id).await.unwrap(),
        vec![usage]
    );
    assert!(scope_b.usage().list_org(10).await.unwrap().is_empty());
    assert_eq!(
        scope_b.usage().totals().await.unwrap(),
        UsageTotals {
            total_records: 0,
            total_cost_micro_eur: 0
        }
    );

    // Totals cover every record even where a capped list leaves some out, and a record with no
    // cost counts as a record but adds nothing.
    for (cost, offset) in [(Some(100_i64), 1), (None, 2)] {
        scope_a
            .usage()
            .record(UsageRecord {
                id: Uuid::new_v4(),
                org_id: org_a,
                run_id: None,
                provider: "openai".into(),
                model: "gpt-4o".into(),
                input_tokens: Some(1),
                output_tokens: Some(1),
                cached_tokens: None,
                figure_kind: "computed".into(),
                cost_micro_eur: cost,
                reported_cost_micro: None,
                reported_currency: None,
                price_table_version: Some("2026-12-06.v1".into()),
                created_at: now + ChronoDuration::seconds(offset),
            })
            .await
            .unwrap();
    }
    // The newest ones, in the order they were made.
    let costs: Vec<_> = scope_a.usage().list_org(2).await.unwrap();
    let costs: Vec<_> = costs.iter().map(|r| r.cost_micro_eur).collect();
    assert_eq!(costs, [Some(100), None]);
    assert_eq!(
        scope_a.usage().totals().await.unwrap(),
        UsageTotals {
            total_records: 3,
            total_cost_micro_eur: 790
        }
    );

    // 5. ControlLease exclusivity + heartbeat + release + expiry
    let u1 = SubjectId::new();
    let u2 = SubjectId::new();
    let lease1: ControlLeaseRecord = scope_a
        .leases()
        .try_acquire(sbx.id, u1, now, 30)
        .await
        .unwrap();
    assert!(matches!(
        scope_a.leases().try_acquire(sbx.id, u2, now, 30).await,
        Err(StoreError::Conflict(_))
    ));
    let renewed = scope_a
        .leases()
        .heartbeat(lease1.id, u1, now + ChronoDuration::seconds(10), 30)
        .await
        .unwrap();
    assert!(renewed.expires_at > lease1.expires_at);
    assert!(matches!(
        scope_a.leases().heartbeat(lease1.id, u2, now, 30).await,
        Err(StoreError::Conflict(_))
    ));
    assert!(
        scope_a
            .leases()
            .release(
                lease1.id,
                u1,
                "user_handback",
                now + ChronoDuration::seconds(11)
            )
            .await
            .unwrap()
    );
    let lease2 = scope_a
        .leases()
        .try_acquire(sbx.id, u2, now + ChronoDuration::seconds(12), 30)
        .await
        .unwrap();
    // Stale expiry allows reclaim once expires_at <= now
    let lease3 = scope_a
        .leases()
        .try_acquire(
            sbx.id,
            u1,
            lease2.expires_at + ChronoDuration::seconds(1),
            30,
        )
        .await
        .unwrap();
    assert_ne!(lease3.id, lease2.id);
    assert!(
        scope_b
            .leases()
            .active_for_sandbox(sbx.id, now)
            .await
            .unwrap()
            .is_none()
    );

    // 6. 003-vault-policy-approvals repos + chain-key rotation parity
    let sub_c = SubjectId::new();
    let dek_id = Uuid::new_v4();
    scope_a
        .dek_envelopes()
        .upsert(DekEnvelopeRecord {
            key_id: dek_id,
            org_id: org_a,
            scope: "subject".into(),
            subject_id: Some(sub_c),
            wrapped_dek: vec![9, 8, 7, 6],
            kek_ref: "local://test".into(),
            state: "active".into(),
            created_at: now,
            shredded_at: None,
        })
        .await
        .unwrap();
    assert!(
        scope_a
            .dek_envelopes()
            .get_active_for_scope("subject", Some(sub_c))
            .await
            .unwrap()
            .is_some()
    );
    assert!(scope_b.dek_envelopes().get(dek_id).await.unwrap().is_none());

    let sec_id = Uuid::new_v4();
    let sec_meta = scope_a
        .secrets()
        .put_sealed(NewSecretRecord {
            id: sec_id,
            org_id: org_a,
            handle: "secret://site/login".into(),
            kind: "password".into(),
            value_enc: vec![1, 2, 3, 4, 5],
            key_id: dek_id,
            origin_pattern: "https://example.com".into(),
            created_at: now,
        })
        .await
        .unwrap();
    assert_eq!(sec_meta.handle, "secret://site/login");
    // No grant yet -> release_for_fill_ciphertext must return None
    assert!(
        scope_a
            .secrets()
            .release_for_fill_ciphertext("secret://site/login", bot.id)
            .await
            .unwrap()
            .is_none()
    );
    let grant_id = Uuid::new_v4();
    scope_a
        .secret_grants()
        .grant(SecretGrantRecord {
            any_field: true,
            id: grant_id,
            org_id: org_a,
            secret_id: sec_id,
            bot_id: bot.id,
            granted_by: sub_c,
            revoked_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    let released = scope_a
        .secrets()
        .release_for_fill_ciphertext("secret://site/login", bot.id)
        .await
        .unwrap()
        .expect("active grant allows ciphertext fetch");
    assert_eq!(released.1, vec![1, 2, 3, 4, 5]);
    let kept = scope_a
        .secret_grants()
        .get_active(sec_id, bot.id)
        .await
        .unwrap()
        .unwrap();
    assert!(kept.any_field, "the grant's own setting is kept");
    assert!(scope_a.secret_grants().revoke(grant_id, now).await.unwrap());
    assert!(
        scope_a
            .secrets()
            .release_for_fill_ciphertext("secret://site/login", bot.id)
            .await
            .unwrap()
            .is_none()
    );

    let rule_id = Uuid::new_v4();
    scope_a
        .policy_rules()
        .upsert(PolicyRuleRecord {
            id: rule_id,
            org_id: org_a,
            bot_id: Some(bot.id),
            tool_glob: "web_*".into(),
            risk_class: "read".into(),
            origin_matcher: Some("https://example.com".into()),
            taint_condition: "untainted".into(),
            effect: "allow".into(),
            taint_safe: false,
            scope: "always".into(),
            expires_at: None,
            created_by: sub_c,
            version: 1,
        })
        .await
        .unwrap();
    assert_eq!(
        scope_a
            .policy_rules()
            .list_applicable(Some(bot.id), now)
            .await
            .unwrap()
            .len(),
        1
    );

    let appr_id = Uuid::new_v4();
    let req_hash = [0x5Au8; 32];
    scope_a
        .approvals()
        .create(ApprovalRecord {
            id: appr_id,
            org_id: org_a,
            run_id: run.id,
            step_no: 1,
            request_hash: req_hash,
            tool_name: Some("browser_type".into()),
            summary: "fill login".into(),
            risk_class: "secret_use".into(),
            origin: Some("https://example.com".into()),
            tainted: false,
            state: "pending".into(),
            expires_at: now + ChronoDuration::minutes(5),
            decided_by: None,
            decided_at: None,
            decision_scope: None,
            decision_sig: None,
            created_at: now,
        })
        .await
        .unwrap();
    // Substitution guard: wrong request_hash fails
    assert!(matches!(
        scope_a
            .approvals()
            .decide(
                appr_id,
                "approved",
                sub_c,
                now,
                "once",
                &[1, 2, 3],
                &[0xFFu8; 32]
            )
            .await,
        Err(StoreError::Conflict(_))
    ));
    let decided = scope_a
        .approvals()
        .decide(
            appr_id,
            "approved",
            sub_c,
            now,
            "once",
            &[1, 2, 3],
            &req_hash,
        )
        .await
        .unwrap();
    assert_eq!(decided.state, "approved");
    // The tool a person was asked about comes back from every way of reading an approval.
    assert_eq!(decided.tool_name.as_deref(), Some("browser_type"));
    let read = scope_a.approvals().get(appr_id).await.unwrap().unwrap();
    assert_eq!(read.tool_name.as_deref(), Some("browser_type"));

    scope_a
        .token_maps()
        .upsert(TokenMapRecord {
            run_id: run.id,
            org_id: org_a,
            map_enc: vec![4, 5, 6],
            key_id: dek_id,
            expires_at: now + ChronoDuration::hours(24),
        })
        .await
        .unwrap();
    assert!(scope_a.token_maps().get(run.id).await.unwrap().is_some());

    let budget_id = Uuid::new_v4();
    scope_a
        .budgets()
        .upsert(BudgetRecord {
            id: budget_id,
            org_id: org_a,
            scope: "org".into(),
            scope_id: None,
            period: "monthly".into(),
            cap_micro_eur: 1000,
            spent_micro_eur: 0,
            reserved_micro_eur: 0,
            on_cap: "stop".into(),
        })
        .await
        .unwrap();
    let res1 = scope_a
        .budgets()
        .reserve(budget_id, run.id, Uuid::new_v4(), 600, now)
        .await
        .unwrap();
    // Second 600 exceeds cap 1000 -> Conflict
    assert!(matches!(
        scope_a
            .budgets()
            .reserve(budget_id, run.id, Uuid::new_v4(), 600, now)
            .await,
        Err(StoreError::Conflict(_))
    ));
    scope_a.budgets().settle(res1.id, 450).await.unwrap();
    let b_after = scope_a.budgets().get(budget_id).await.unwrap().unwrap();
    assert_eq!(b_after.spent_micro_eur, 450);
    assert_eq!(b_after.reserved_micro_eur, 0);
    // Allowed past the cap, the same amount is held, and what it cost counts.
    let over = scope_a
        .budgets()
        .reserve_over_cap(budget_id, run.id, Uuid::new_v4(), 600, now)
        .await
        .unwrap();
    let held = scope_a.budgets().get(budget_id).await.unwrap().unwrap();
    assert_eq!(held.reserved_micro_eur, 600);
    scope_a.budgets().settle(over.id, 700).await.unwrap();
    let past = scope_a.budgets().get(budget_id).await.unwrap().unwrap();
    assert_eq!((past.spent_micro_eur, past.reserved_micro_eur), (1150, 0));
    assert!(matches!(
        scope_a
            .budgets()
            .reserve_over_cap(Uuid::new_v4(), run.id, Uuid::new_v4(), 1, now)
            .await,
        Err(StoreError::NotFound)
    ));

    // Chain-key rotation (R3): fresh org, append under v1 -> rotate -> append under v2 -> rotate -> append under v3
    let org_d = OrgId::new();
    store
        .ensure_org(org_d, OrgResidency::Eu)
        .await
        .expect("ensure org D");
    let scope_d = store.scope(org_d).await.expect("scope D");
    // Payload salt (R1): secret per org, stable across reads and across chain-key rotation.
    let salt_d_before = scope_d.audit().payload_salt().await.unwrap();
    assert_eq!(
        *salt_d_before,
        *scope_d.audit().payload_salt().await.unwrap()
    );
    let scope_a_salt = store.scope(org_a).await.expect("scope A");
    assert_ne!(
        *salt_d_before,
        *scope_a_salt.audit().payload_salt().await.unwrap()
    );
    for i in 0..3u32 {
        let r = scope_d
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::new(),
                action_class: format!("audit.epoch1.{i}"),
                payload_hmac: [0x55u8; 32],
                created_at: Some(now),
            })
            .await
            .unwrap();
        assert_eq!(r.chain_key_version, 1);
    }
    let v2 = scope_d.audit().rotate_chain_key().await.unwrap();
    assert_eq!(v2, 2);
    for i in 0..3u32 {
        let r = scope_d
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::new(),
                action_class: format!("audit.epoch2.{i}"),
                payload_hmac: [0x66u8; 32],
                created_at: Some(now),
            })
            .await
            .unwrap();
        assert_eq!(r.chain_key_version, 2);
    }
    let v3 = scope_d.audit().rotate_chain_key().await.unwrap();
    assert_eq!(v3, 3);
    let r_ep3 = scope_d
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: ActorId::new(),
            action_class: "audit.epoch3".into(),
            payload_hmac: [0x77u8; 32],
            created_at: Some(now),
        })
        .await
        .unwrap();
    assert_eq!(r_ep3.chain_key_version, 3);
    assert_eq!(
        scope_d.audit().chain_key_versions().await.unwrap(),
        vec![1, 2, 3]
    );
    assert_eq!(
        *salt_d_before,
        *scope_d.audit().payload_salt().await.unwrap()
    );
    let multi_rep = scope_d.audit().verify(1).await.unwrap();
    assert!(
        multi_rep.is_valid(),
        "multi-epoch chain verify failed: {multi_rep:?}"
    );
    assert_eq!(multi_rep.checked_rows, 7);

    // Erasure + media_artifacts basic repo roundtrip
    let art_id = Uuid::new_v4();
    scope_a
        .media_artifacts()
        .insert(MediaArtifactRecord {
            id: art_id,
            org_id: org_a,
            subject_id: sub_c,
            session_id: Some(sess.id),
            s3_key: "media/test.png".into(),
            resource_kind: "media".into(),
            created_at: now - ChronoDuration::days(10),
            tombstoned: false,
        })
        .await
        .unwrap();
    assert_eq!(
        scope_a
            .media_artifacts()
            .list_expired("media", now - ChronoDuration::days(7), 10)
            .await
            .unwrap()
            .len(),
        1
    );
    let er_id = Uuid::new_v4();
    scope_a
        .erasures()
        .create(ErasureRequestRecord {
            id: er_id,
            org_id: org_a,
            subject_id: sub_c,
            requested_by: sub_c,
            state: "tombstoned".into(),
            tombstone_key: Some(format!("subject/{dek_id}")),
            created_at: now,
            completed_at: None,
        })
        .await
        .unwrap();
    assert_eq!(scope_a.erasures().list_incomplete().await.unwrap().len(), 1);
}

pub async fn run_all_005<S>(store: &S, org_a: OrgId, org_b: OrgId)
where
    S: Store + Sync,
{
    let scope_a = store.scope(org_a).await.expect("scope A 005");
    let scope_b = store.scope(org_b).await.expect("scope B 005");
    let now = audit::normalize_timestamp(Utc::now());
    let actor = SubjectId::new();

    // 1. Trust roots CRUD + revocation
    let root_id = Uuid::new_v4();
    let root = TrustRootRecord {
        id: root_id,
        name: "uggla-prod-root-v1".into(),
        public_key: vec![0x11u8; 32],
        valid_from: now,
        revoked_at: None,
    };
    scope_a
        .connectors_catalog()
        .upsert_trust_root(root.clone())
        .await
        .unwrap();
    assert!(
        scope_a
            .connectors_catalog()
            .list_trust_roots(false)
            .await
            .unwrap()
            .iter()
            .any(|r| r.id == root_id)
    );
    assert!(
        scope_a
            .connectors_catalog()
            .revoke_trust_root(root_id, now)
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .connectors_catalog()
            .revoke_trust_root(root_id, now)
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .connectors_catalog()
            .list_trust_roots(false)
            .await
            .unwrap()
            .iter()
            .any(|r| r.id == root_id)
    );
    assert!(
        scope_a
            .connectors_catalog()
            .list_trust_roots(true)
            .await
            .unwrap()
            .iter()
            .any(|r| r.id == root_id && r.revoked_at.is_some())
    );

    // 2. Connector listings CRUD + unique (connector_id, version)
    let connector_id = format!("github-{}", Uuid::new_v4());
    let listing_v1_id = Uuid::new_v4();
    let digest_v1 = [0xAAu8; 32];
    let listing_v1 = ConnectorListingRecord {
        id: listing_v1_id,
        connector_id: connector_id.clone(),
        version: "1.0.0".into(),
        manifest_digest: digest_v1,
        manifest: serde_json::json!({"connector": {"id": connector_id, "version": "1.0.0"}}),
        publisher: "uggla-first-party".into(),
        signature: Some(vec![1, 2, 3, 4]),
        countersignature: Some(vec![5, 6, 7, 8]),
        review_status: ConnectorReviewStatus::Verified,
        visibility: ConnectorVisibility::FirstParty,
        created_at: now,
    };
    scope_a
        .connectors_catalog()
        .upsert_listing(listing_v1.clone())
        .await
        .unwrap();
    assert_eq!(
        scope_a
            .connectors_catalog()
            .get_listing(listing_v1_id)
            .await
            .unwrap(),
        Some(listing_v1.clone())
    );
    assert_eq!(
        scope_a
            .connectors_catalog()
            .get_listing_by_version(&connector_id, "1.0.0")
            .await
            .unwrap(),
        Some(listing_v1.clone())
    );

    let listing_v2_id = Uuid::new_v4();
    let digest_v2 = [0xBBu8; 32];
    let listing_v2 = ConnectorListingRecord {
        id: listing_v2_id,
        connector_id: connector_id.clone(),
        version: "2.0.0".into(),
        manifest_digest: digest_v2,
        manifest: serde_json::json!({"connector": {"id": connector_id, "version": "2.0.0"}}),
        publisher: "uggla-first-party".into(),
        signature: Some(vec![9, 10]),
        countersignature: Some(vec![11, 12]),
        review_status: ConnectorReviewStatus::Verified,
        visibility: ConnectorVisibility::FirstParty,
        created_at: now,
    };
    scope_a
        .connectors_catalog()
        .upsert_listing(listing_v2.clone())
        .await
        .unwrap();
    let listed = scope_a
        .connectors_catalog()
        .list_listings(Some(&connector_id))
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].version, "1.0.0");
    assert_eq!(listed[1].version, "2.0.0");

    // 3. Seed bot + DEK + secret for token_secret_id & get_sealed_by_id
    let bot_id = Uuid::new_v4();
    scope_a
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: org_a,
            name: "connector-bot".into(),
            owner_subject: actor,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let dek_id = Uuid::new_v4();
    scope_a
        .dek_envelopes()
        .upsert(DekEnvelopeRecord {
            key_id: dek_id,
            org_id: org_a,
            scope: "org".into(),
            subject_id: None,
            wrapped_dek: vec![7, 7, 7, 7],
            kek_ref: "local://test".into(),
            state: "active".into(),
            created_at: now,
            shredded_at: None,
        })
        .await
        .unwrap();

    let secret_id = Uuid::new_v4();
    let secret_handle = format!("oauth://connector/{}", Uuid::new_v4());
    scope_a
        .secrets()
        .put_sealed(NewSecretRecord {
            id: secret_id,
            org_id: org_a,
            handle: secret_handle.clone(),
            kind: "oauth_token".into(),
            value_enc: vec![0xDE, 0xAD, 0xBE, 0xEF],
            key_id: dek_id,
            origin_pattern: "https://api.github.com".into(),
            created_at: now,
        })
        .await
        .unwrap();
    let sealed = scope_a
        .secrets()
        .get_sealed_by_id(secret_id)
        .await
        .unwrap()
        .expect("get_sealed_by_id returns sealed secret");
    assert_eq!(sealed.0.handle, secret_handle);
    assert_eq!(sealed.1, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    assert!(
        scope_b
            .secrets()
            .get_sealed_by_id(secret_id)
            .await
            .unwrap()
            .is_none()
    );

    // 4. Connector installs + uniqueness + FK constraint + state/pin updates
    let install_id = Uuid::new_v4();
    let install_rec = ConnectorInstallRecord {
        id: install_id,
        org_id: org_a,
        listing_id: listing_v1_id,
        pinned_digest: digest_v1,
        trust: ConnectorTrust::Verified,
        state: ConnectorInstallState::Installed,
        oauth_app_ref: Some("byo-app-1".into()),
        token_secret_id: None,
        installed_by: actor,
        created_at: now,
    };
    scope_a
        .connector_installs()
        .install(install_rec.clone())
        .await
        .unwrap();
    assert_eq!(
        scope_a
            .connector_installs()
            .get_install(install_id)
            .await
            .unwrap(),
        Some(install_rec.clone())
    );
    assert_eq!(
        scope_a
            .connector_installs()
            .get_install_by_listing(listing_v1_id)
            .await
            .unwrap(),
        Some(install_rec)
    );

    // Duplicate (org_id, listing_id) -> Conflict
    let mut dup_install = ConnectorInstallRecord {
        id: Uuid::new_v4(),
        org_id: org_a,
        listing_id: listing_v1_id,
        pinned_digest: digest_v1,
        trust: ConnectorTrust::Verified,
        state: ConnectorInstallState::Installed,
        oauth_app_ref: None,
        token_secret_id: None,
        installed_by: actor,
        created_at: now,
    };
    assert!(matches!(
        scope_a
            .connector_installs()
            .install(dup_install.clone())
            .await,
        Err(StoreError::Conflict(_))
    ));
    // Nonexistent listing_id -> Constraint
    dup_install.listing_id = Uuid::new_v4();
    assert!(matches!(
        scope_a.connector_installs().install(dup_install).await,
        Err(StoreError::Constraint(_))
    ));

    // State update -> Connected with token_secret_id, then NeedsReauth preserving token_secret_id
    assert!(
        scope_a
            .connector_installs()
            .update_install_state(
                install_id,
                ConnectorInstallState::Connected,
                Some(secret_id)
            )
            .await
            .unwrap()
    );
    let after_conn = scope_a
        .connector_installs()
        .get_install(install_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_conn.state, ConnectorInstallState::Connected);
    assert_eq!(after_conn.token_secret_id, Some(secret_id));

    assert!(
        scope_a
            .connector_installs()
            .update_install_state(install_id, ConnectorInstallState::NeedsReauth, None)
            .await
            .unwrap()
    );
    let after_reauth = scope_a
        .connector_installs()
        .get_install(install_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_reauth.state, ConnectorInstallState::NeedsReauth);
    assert_eq!(after_reauth.token_secret_id, Some(secret_id));

    // Update pinned listing to v2
    assert!(
        scope_a
            .connector_installs()
            .update_pinned_listing(
                install_id,
                listing_v2_id,
                digest_v2,
                ConnectorTrust::Verified
            )
            .await
            .unwrap()
    );
    let after_pin = scope_a
        .connector_installs()
        .get_install(install_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_pin.listing_id, listing_v2_id);
    assert_eq!(after_pin.pinned_digest, digest_v2);

    // 5. Tool risks & rate state
    scope_a
        .connector_installs()
        .upsert_tool_risks(vec![
            ConnectorToolRiskRecord {
                install_id,
                org_id: org_a,
                tool: "issues.list".into(),
                risk_class: "read".into(),
                idempotent: true,
            },
            ConnectorToolRiskRecord {
                install_id,
                org_id: org_a,
                tool: "issues.create".into(),
                risk_class: "external_write".into(),
                idempotent: false,
            },
        ])
        .await
        .unwrap();
    let risks = scope_a
        .connector_installs()
        .list_tool_risks(install_id)
        .await
        .unwrap();
    assert_eq!(risks.len(), 2);
    assert_eq!(risks[0].tool, "issues.create");
    assert_eq!(risks[1].tool, "issues.list");

    let rate = ConnectorRateStateRecord {
        install_id,
        org_id: org_a,
        tool: "issues.list".into(),
        window_start: now,
        calls: 5,
        breaker: ConnectorBreakerState::Open,
    };
    scope_a
        .connector_installs()
        .upsert_rate_state(rate.clone())
        .await
        .unwrap();
    assert_eq!(
        scope_a
            .connector_installs()
            .get_rate_state(install_id, "issues.list")
            .await
            .unwrap(),
        Some(rate)
    );

    // 6. Connector grants + is_tool_granted + revocation
    let grant_id = Uuid::new_v4();
    let grant = ConnectorGrantRecord {
        id: grant_id,
        org_id: org_a,
        install_id,
        bot_id,
        tools_allowed: vec!["issues.list".into()],
        granted_by: actor,
        revoked_at: None,
        created_at: now,
    };
    scope_a
        .connector_grants()
        .grant(grant.clone())
        .await
        .unwrap();
    assert!(
        scope_a
            .connector_grants()
            .is_tool_granted(install_id, bot_id, "issues.list")
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .connector_grants()
            .is_tool_granted(install_id, bot_id, "issues.create")
            .await
            .unwrap()
    );
    assert_eq!(
        scope_a
            .connector_grants()
            .list_grants_for_bot(bot_id)
            .await
            .unwrap(),
        vec![grant.clone()]
    );
    assert_eq!(
        scope_a
            .connector_grants()
            .list_grants_for_install(install_id)
            .await
            .unwrap(),
        vec![grant]
    );

    assert!(
        scope_a
            .connector_grants()
            .revoke(grant_id, now)
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .connector_grants()
            .revoke(grant_id, now)
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .connector_grants()
            .is_tool_granted(install_id, bot_id, "issues.list")
            .await
            .unwrap()
    );

    // 7. Cross-tenant isolation (org_b never sees org_a's installs, risks, rate state, or grants)
    assert!(
        scope_b
            .connector_installs()
            .get_install(install_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_b
            .connector_installs()
            .get_install_by_listing(listing_v2_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_b
            .connector_installs()
            .list_installs()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        scope_b
            .connector_installs()
            .list_tool_risks(install_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        scope_b
            .connector_installs()
            .get_rate_state(install_id, "issues.list")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_b
            .connector_grants()
            .list_grants_for_bot(bot_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        scope_b
            .connector_grants()
            .list_grants_for_install(install_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !scope_b
            .connector_grants()
            .is_tool_granted(install_id, bot_id, "issues.list")
            .await
            .unwrap()
    );

    // org_b can install the same global listing_v2 independently
    let install_b_id = Uuid::new_v4();
    scope_b
        .connector_installs()
        .install(ConnectorInstallRecord {
            id: install_b_id,
            org_id: org_b,
            listing_id: listing_v2_id,
            pinned_digest: digest_v2,
            trust: ConnectorTrust::Verified,
            state: ConnectorInstallState::Installed,
            oauth_app_ref: None,
            token_secret_id: None,
            installed_by: SubjectId::new(),
            created_at: now,
        })
        .await
        .unwrap();
    assert_eq!(
        scope_b
            .connector_installs()
            .list_installs()
            .await
            .unwrap()
            .len(),
        1
    );
}

/// Runs shared contract verification for 006 tables (routines, fires, webhooks, memories,
/// skills, receipts, events, proposals, teach_recordings) and cross-tenant org isolation.
pub async fn run_all_006<S: Store + Sync>(store: &S, org_a: OrgId, org_b: OrgId) {
    store.migrate().await.expect("migrate 006");
    store.ensure_org(org_a, OrgResidency::Eu).await.unwrap();
    store.ensure_org(org_b, OrgResidency::Other).await.unwrap();

    let scope_a = store.scope(org_a).await.unwrap();
    let scope_b = store.scope(org_b).await.unwrap();
    let now = audit::normalize_timestamp(Utc::now());
    let sub_a = SubjectId::new();
    let bot_id = Uuid::new_v4();

    scope_a
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: org_a,
            name: "routine-bot".into(),
            owner_subject: sub_a,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let sess_id = Uuid::new_v4();
    scope_a
        .sessions()
        .create(SessionRecord {
            id: sess_id,
            org_id: org_a,
            bot_id,
            subject_id: sub_a,
            title: Some("routine".into()),
            created_at: now,
        })
        .await
        .unwrap();

    let run_id = Uuid::new_v4();
    scope_a
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id: org_a,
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

    let dek_id = Uuid::new_v4();
    scope_a
        .dek_envelopes()
        .upsert(DekEnvelopeRecord {
            key_id: dek_id,
            org_id: org_a,
            scope: "subject".into(),
            subject_id: Some(sub_a),
            wrapped_dek: vec![1, 2, 3, 4],
            kek_ref: "local-kek".into(),
            state: "active".into(),
            created_at: now,
            shredded_at: None,
        })
        .await
        .unwrap();

    // Routines + exactly-once fires + lease claim + webhook idempotency
    let routine_id = Uuid::new_v4();
    scope_a
        .routines()
        .upsert(RoutineRecord {
            id: routine_id,
            org_id: org_a,
            bot_id,
            name: "daily-digest".into(),
            trigger: serde_json::json!({"kind": "cron", "expr": "0 9 * * *"}),
            tz: "UTC".into(),
            prompt: "Summarize updates".into(),
            skill_ids: vec![],
            autonomy: RoutineAutonomy::Supervised,
            catchup: RoutineCatchup::RunOnce,
            catchup_max: 1,
            max_concurrent: 1,
            retry: serde_json::json!({"max": 3, "backoff_s": [30, 120, 600]}),
            budget_id: None,
            enabled: true,
            version: 1,
            created_at: now,
        })
        .await
        .unwrap();

    let due = now - ChronoDuration::seconds(5);
    let fire = RoutineFireRecord {
        routine_id,
        org_id: org_a,
        due_at: due,
        run_id: None,
        state: RoutineFireState::Pending,
        attempt: 0,
        claimed_by: None,
        claim_expires_at: None,
        next_attempt_at: None,
    };
    assert!(scope_a.routines().record_fire(fire.clone()).await.unwrap());
    assert!(!scope_a.routines().record_fire(fire).await.unwrap());

    let claimed = scope_a
        .routines()
        .claim_next_fire("worker-1", now, 60)
        .await
        .unwrap()
        .expect("fire claimed");
    assert_eq!(claimed.routine_id, routine_id);
    assert_eq!(claimed.claimed_by.as_deref(), Some("worker-1"));
    assert!(
        scope_a
            .routines()
            .claim_next_fire("worker-2", now, 60)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_a
            .routines()
            .mark_fire_started(routine_id, due, "worker-1", run_id)
            .await
            .unwrap()
    );
    assert_eq!(
        scope_a
            .routines()
            .count_active_runs_for_routine(routine_id)
            .await
            .unwrap(),
        1
    );
    assert!(
        scope_a
            .routines()
            .record_webhook_delivery(routine_id, "wh-key-1", now)
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .routines()
            .record_webhook_delivery(routine_id, "wh-key-1", now)
            .await
            .unwrap()
    );

    // Memories + promote + edit + subject isolation
    let mem_id = Uuid::new_v4();
    scope_a
        .memories()
        .insert(MemoryRecord {
            id: mem_id,
            org_id: org_a,
            bot_id,
            subject_id: Some(sub_a),
            content_enc: b"enc-fact".to_vec(),
            key_id: dek_id,
            embedding: Some(vec![0, 0, 128, 63]),
            status: MemoryStatus::Pending,
            source_run: Some(run_id),
            tainted_source: true,
            version: 1,
            created_at: now,
            tombstoned: false,
        })
        .await
        .unwrap();
    assert!(scope_a.memories().promote_pending(mem_id).await.unwrap());
    assert!(
        scope_a
            .memories()
            .update_content(mem_id, b"enc-fact-v2".to_vec(), None, 2)
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .memories()
            .update_content(mem_id, b"stale".to_vec(), None, 2)
            .await
            .unwrap()
    );

    // Skills + immutable version + allowlist
    let skill_id = Uuid::new_v4();
    let skill = scope_a
        .skills()
        .create_or_get_skill(skill_id, "triage-mail")
        .await
        .unwrap();
    let ver_id = Uuid::new_v4();
    scope_a
        .skills()
        .publish_version(SkillVersionRecord {
            id: ver_id,
            skill_id: skill.id,
            org_id: org_a,
            version: 1,
            digest: [0xABu8; 32],
            content_ref: "sha256:abab".into(),
            permissions_declared: serde_json::json!({"note": "advisory only"}),
            created_by: sub_a,
            created_at: now,
        })
        .await
        .unwrap();
    scope_a
        .skills()
        .allow_bot_skill(BotSkillAllowRecord {
            bot_id,
            org_id: org_a,
            skill_id: skill.id,
            pinned_version_id: ver_id,
        })
        .await
        .unwrap();
    assert_eq!(
        scope_a
            .skills()
            .list_bot_allowed_skills(bot_id)
            .await
            .unwrap()
            .len(),
        1
    );

    // Receipts
    let receipt_id = Uuid::new_v4();
    scope_a
        .receipts()
        .insert(ReceiptRecord {
            id: receipt_id,
            org_id: org_a,
            run_id,
            entries_hash: [0x11u8; 32],
            final_hash: [0x22u8; 32],
            signature: vec![0x33u8; 64],
            key_id: "key-1".into(),
            algo: "ed25519".into(),
            body: serde_json::json!({"run_id": run_id}),
            created_at: now,
        })
        .await
        .unwrap();
    assert!(
        scope_a
            .receipts()
            .get_by_run(run_id)
            .await
            .unwrap()
            .is_some()
    );

    // Event subscriptions + deliveries
    let sub_id = Uuid::new_v4();
    scope_a
        .events()
        .upsert_subscription(EventSubscriptionRecord {
            id: sub_id,
            org_id: org_a,
            routine_id,
            connector: "slack".into(),
            event_kind: "mention".into(),
            filter: serde_json::json!({"channel": "#ops"}),
            cursor: Some("cur-1".into()),
            max_per_hour: 10,
            enabled: true,
        })
        .await
        .unwrap();
    assert!(
        scope_a
            .events()
            .record_delivery(EventDeliveryRecord {
                subscription_id: sub_id,
                org_id: org_a,
                event_id: "evt-1".into(),
                run_id: Some(run_id),
                state: EventDeliveryState::Started,
                received_at: now,
            })
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .events()
            .record_delivery(EventDeliveryRecord {
                subscription_id: sub_id,
                org_id: org_a,
                event_id: "evt-1".into(),
                run_id: Some(run_id),
                state: EventDeliveryState::Started,
                received_at: now,
            })
            .await
            .unwrap()
    );

    // Proposals + teach recordings
    let prop_id = Uuid::new_v4();
    scope_a
        .proposals()
        .create_proposal(ProposalRecord {
            id: prop_id,
            org_id: org_a,
            kind: ProposalKind::TeachSkill,
            target_id: bot_id,
            diff_enc: b"diff".to_vec(),
            evidence: serde_json::json!({"steps": 2}),
            tainted: false,
            state: ProposalState::Open,
            decided_by: None,
            decided_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    scope_a
        .proposals()
        .create_teach_recording(TeachRecordingRecord {
            id: Uuid::new_v4(),
            org_id: org_a,
            bot_id,
            recorded_by: sub_a,
            events_enc: b"events".to_vec(),
            key_id: dek_id,
            proposal_id: Some(prop_id),
            expires_at: now + ChronoDuration::days(7),
            created_at: now,
        })
        .await
        .unwrap();
    assert!(
        scope_a
            .proposals()
            .decide_proposal(prop_id, ProposalState::Approved, sub_a, now)
            .await
            .unwrap()
    );

    // Every remaining 006 method, so both backends are held to the same behaviour.
    let routines = scope_a.routines();
    assert_eq!(
        routines
            .get_fire_by_run(run_id)
            .await
            .unwrap()
            .unwrap()
            .due_at,
        due
    );
    assert!(
        routines
            .get_fire_by_run(Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        routines
            .list_fires_by_run_state(RunState::Queued)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        routines
            .list_fires_by_run_state(RunState::Failed)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        routines.latest_fire_due(routine_id).await.unwrap(),
        Some(due)
    );
    assert!(
        routines
            .latest_fire_due(Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    let later = now + ChronoDuration::seconds(60);
    assert!(
        routines
            .schedule_fire_retry(routine_id, due, "worker-1", 1, later)
            .await
            .unwrap()
    );
    let retrying = &routines.list_fires(routine_id).await.unwrap()[0];
    assert_eq!(
        (retrying.attempt, retrying.next_attempt_at),
        (1, Some(later))
    );
    assert!(routines.mark_fire_failed(routine_id, due, 2).await.unwrap());
    assert!(routines.mark_fire_skipped(routine_id, due).await.unwrap());
    assert_eq!(
        routines.list_fires(routine_id).await.unwrap()[0].state,
        RoutineFireState::Skipped
    );
    assert!(routines.set_enabled(routine_id, false).await.unwrap());
    assert!(routines.list(true).await.unwrap().is_empty());
    assert_eq!(routines.list(false).await.unwrap().len(), 1);

    let memories = scope_a.memories();
    assert_eq!(
        memories
            .list_by_bot(bot_id, Some(MemoryStatus::Active))
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(memories.list_by_bot(bot_id, None).await.unwrap().len(), 1);
    assert!(memories.supersede(mem_id).await.unwrap());
    assert!(memories.mark_deleted(mem_id).await.unwrap());
    memories.tombstone_by_subject(sub_a).await.unwrap();

    let skills = scope_a.skills();
    assert_eq!(skills.list_skills().await.unwrap()[0].name, "triage-mail");
    assert_eq!(
        skills
            .get_skill_by_name("triage-mail")
            .await
            .unwrap()
            .unwrap()
            .id,
        skill.id
    );
    assert!(skills.get_skill_by_name("missing").await.unwrap().is_none());
    assert_eq!(
        skills.get_version(ver_id).await.unwrap().unwrap().digest,
        [0xABu8; 32]
    );
    assert_eq!(skills.list_versions(skill.id).await.unwrap().len(), 1);
    assert!(skills.revoke_bot_skill(bot_id, skill.id).await.unwrap());
    assert!(
        skills
            .list_bot_allowed_skills(bot_id)
            .await
            .unwrap()
            .is_empty()
    );

    assert_eq!(scope_a.receipts().list().await.unwrap().len(), 1);

    let events = scope_a.events();
    assert_eq!(
        events
            .get_subscription(sub_id)
            .await
            .unwrap()
            .unwrap()
            .connector,
        "slack"
    );
    assert_eq!(events.list_subscriptions(true).await.unwrap().len(), 1);
    assert_eq!(events.list_subscriptions(false).await.unwrap().len(), 1);
    assert!(events.update_cursor(sub_id, Some("cur-2")).await.unwrap());
    assert_eq!(
        events
            .get_subscription(sub_id)
            .await
            .unwrap()
            .unwrap()
            .cursor
            .as_deref(),
        Some("cur-2")
    );
    assert!(events.has_delivery(sub_id, "evt-1").await.unwrap());
    assert!(!events.has_delivery(sub_id, "evt-2").await.unwrap());
    assert_eq!(
        events
            .count_started_since(sub_id, now - ChronoDuration::hours(1))
            .await
            .unwrap(),
        1
    );
    assert_eq!(events.list_deliveries(sub_id, None).await.unwrap().len(), 1);
    assert!(
        events
            .list_deliveries(sub_id, Some(later))
            .await
            .unwrap()
            .is_empty()
    );

    let proposals = scope_a.proposals();
    assert_eq!(
        proposals
            .get_proposal(prop_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        ProposalState::Approved
    );
    for (kind, state, found) in [
        (
            Some(ProposalKind::TeachSkill),
            Some(ProposalState::Approved),
            1,
        ),
        (Some(ProposalKind::TeachSkill), None, 1),
        (None, Some(ProposalState::Open), 0),
        (None, None, 1),
    ] {
        assert_eq!(
            proposals.list_proposals(kind, state).await.unwrap().len(),
            found
        );
    }
    let recording_id = Uuid::new_v4();
    proposals
        .create_teach_recording(TeachRecordingRecord {
            id: recording_id,
            org_id: org_a,
            bot_id,
            recorded_by: sub_a,
            events_enc: b"old".to_vec(),
            key_id: dek_id,
            proposal_id: None,
            expires_at: now - ChronoDuration::days(1),
            created_at: now - ChronoDuration::days(8),
        })
        .await
        .unwrap();
    assert!(
        proposals
            .get_teach_recording(recording_id)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        proposals.purge_expired_teach_recordings(now).await.unwrap(),
        1
    );
    assert!(
        proposals
            .get_teach_recording(recording_id)
            .await
            .unwrap()
            .is_none()
    );

    // Cross-tenant isolation: org_b cannot see any org_a 006 rows
    assert!(scope_b.routines().get(routine_id).await.unwrap().is_none());
    assert!(scope_b.routines().list(false).await.unwrap().is_empty());
    assert!(
        scope_b
            .routines()
            .get_fire_by_run(run_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(scope_b.skills().list_skills().await.unwrap().is_empty());
    assert!(scope_b.memories().get(mem_id).await.unwrap().is_none());
    assert!(
        scope_b
            .skills()
            .get_version(ver_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_b
            .receipts()
            .get_by_run(run_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_b
            .events()
            .get_subscription(sub_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_b
            .proposals()
            .get_proposal(prop_id)
            .await
            .unwrap()
            .is_none()
    );
}

/// Shared contract suite covering Migration 007 desktop, guest image, STT model, import session,
/// policy lock, app settings, and updater state repositories + cross-tenant isolation.
pub async fn run_all_007(store: &dyn Store) {
    let org_a = OrgId::new();
    let org_b = OrgId::new();
    store.ensure_org(org_a, OrgResidency::Eu).await.unwrap();
    store.ensure_org(org_b, OrgResidency::Other).await.unwrap();

    let scope_a = store.scope(org_a).await.unwrap();
    let scope_b = store.scope(org_b).await.unwrap();
    let now = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();

    // Guest image catalog metadata
    let img_id = Uuid::new_v4();
    scope_a
        .desktop()
        .upsert_guest_image(GuestImageRecord {
            id: img_id,
            os: GuestOs::Macos,
            version: "0.7.0".to_string(),
            format: GuestFormat::KernelDisk,
            digest: [0xABu8; 32],
            signature: vec![0x01, 0x02, 0x03],
            capabilities: serde_json::json!({"gpu": false, "memory_mib": 2048}),
            local_path: Some("/var/lib/uggla/guest/macos-0.7.0.img".to_string()),
            verified_at: Some(now),
        })
        .await
        .unwrap();
    let got_img = scope_a
        .desktop()
        .get_guest_image(GuestOs::Macos, "0.7.0", GuestFormat::KernelDisk)
        .await
        .unwrap()
        .expect("guest image stored");
    assert_eq!(got_img.id, img_id);
    assert_eq!(got_img.digest, [0xABu8; 32]);
    assert_eq!(
        scope_a.desktop().list_guest_images().await.unwrap().len(),
        1
    );

    // Org-scoped app_settings
    scope_a
        .desktop()
        .set_app_setting("hotkey", serde_json::json!({"combo": "Alt+Space"}))
        .await
        .unwrap();
    let setting_a = scope_a
        .desktop()
        .get_app_setting("hotkey")
        .await
        .unwrap()
        .expect("setting_a");
    assert_eq!(setting_a.value["combo"], "Alt+Space");
    assert_eq!(
        scope_a.desktop().list_app_settings().await.unwrap().len(),
        1
    );
    assert!(
        scope_b
            .desktop()
            .get_app_setting("hotkey")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_b
            .desktop()
            .list_app_settings()
            .await
            .unwrap()
            .is_empty()
    );

    // Org-scoped policy_lock_state
    scope_a
        .desktop()
        .upsert_policy_lock(PolicyLockStateRecord {
            org_id: org_a,
            lock: serde_json::json!({"disable_cloud_stt": true, "disable_local_pc": false}),
            signature: vec![0x99; 64],
            fetched_at: now,
            valid_until: now + ChronoDuration::days(7),
        })
        .await
        .unwrap();
    assert!(scope_a.desktop().get_policy_lock().await.unwrap().is_some());
    assert!(scope_b.desktop().get_policy_lock().await.unwrap().is_none());

    // STT models metadata
    scope_a
        .desktop()
        .upsert_stt_model(SttModelRecord {
            id: "base.en".to_string(),
            size_bytes: 147_964_211,
            sha256: [0xCDu8; 32],
            local_path: Some("/var/lib/uggla/stt/ggml-base.en.bin".to_string()),
            verified_at: Some(now),
        })
        .await
        .unwrap();
    let got_model = scope_a
        .desktop()
        .get_stt_model("base.en")
        .await
        .unwrap()
        .expect("stt model stored");
    assert_eq!(got_model.size_bytes, 147_964_211);
    assert_eq!(scope_a.desktop().list_stt_models().await.unwrap().len(), 1);

    // Org-scoped import_sessions (counts only, zero secrets)
    let sess_id = Uuid::new_v4();
    scope_a
        .desktop()
        .record_import_session(ImportSessionRecord {
            id: sess_id,
            org_id: org_a,
            source: ImportSource::OnePassword,
            mode: ImportMode::Reference,
            item_count: 14,
            created_at: now,
        })
        .await
        .unwrap();
    assert_eq!(
        scope_a
            .desktop()
            .list_import_sessions()
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        scope_b
            .desktop()
            .list_import_sessions()
            .await
            .unwrap()
            .is_empty()
    );

    // Singleton update_state (rollback pointer + monotonic metadata)
    scope_a
        .desktop()
        .upsert_update_state(UpdateStateRecord {
            channel: UpdateChannel::Stable,
            last_manifest_version: "0.7.1".to_string(),
            last_manifest_pub_date: now,
            previous_bundle_path: Some("/opt/uggla/prev-0.7.0".to_string()),
        })
        .await
        .unwrap();
    let upd = scope_a
        .desktop()
        .get_update_state()
        .await
        .unwrap()
        .expect("update state stored");
    assert_eq!(upd.channel, UpdateChannel::Stable);
    assert_eq!(upd.last_manifest_version, "0.7.1");
}

/// Pages (016): one page per bot and slug, versions that grow, ordering, tenant isolation.
pub async fn run_all_016_pages(store: &dyn Store) {
    let org_a = OrgId::new();
    let org_b = OrgId::new();
    store.ensure_org(org_a, OrgResidency::Eu).await.unwrap();
    store.ensure_org(org_b, OrgResidency::Eu).await.unwrap();
    let a = store.scope(org_a).await.unwrap();
    let b = store.scope(org_b).await.unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();
    let bot = Uuid::new_v4();
    let other_bot = Uuid::new_v4();
    let page = |bot_id: Uuid, slug: &str, body: u8, at| PageRecord {
        id: Uuid::new_v4(),
        org_id: org_a,
        bot_id,
        slug: slug.into(),
        title_enc: vec![1],
        content_enc: vec![body],
        tainted: false,
        version: 1,
        created_at: at,
        updated_at: at,
    };

    let first = a.pages().upsert(page(bot, "weekly", 1, t0)).await.unwrap();
    assert_eq!((first.version, first.content_enc.clone()), (1, vec![1]));

    // Writing the same slug again keeps the page and its id, and bumps the version.
    let mut again = page(bot, "weekly", 2, t0 + chrono::Duration::minutes(5));
    again.tainted = true;
    let second = a.pages().upsert(again).await.unwrap();
    assert_eq!(second.id, first.id, "the page keeps its identity");
    assert_eq!((second.version, second.content_enc.clone()), (2, vec![2]));
    assert!(second.tainted);
    assert_eq!(second.created_at, first.created_at);
    assert_eq!(second.updated_at, t0 + chrono::Duration::minutes(5));

    // Another slug, and the same slug under another bot, are separate pages.
    let daily = a
        .pages()
        .upsert(page(bot, "daily", 3, t0 + chrono::Duration::minutes(10)))
        .await
        .unwrap();
    let theirs = a
        .pages()
        .upsert(page(
            other_bot,
            "weekly",
            4,
            t0 + chrono::Duration::minutes(1),
        ))
        .await
        .unwrap();
    assert_ne!(theirs.id, first.id);

    let all = a.pages().list(None).await.unwrap();
    let ids: Vec<Uuid> = all.iter().map(|p| p.id).collect();
    assert_eq!(ids, vec![daily.id, first.id, theirs.id], "newest first");
    let mine = a.pages().list(Some(bot)).await.unwrap();
    assert_eq!(mine.len(), 2);
    assert_eq!(
        a.pages().get(first.id).await.unwrap().map(|p| p.version),
        Some(2)
    );
    assert_eq!(
        a.pages()
            .get_by_slug(bot, "daily")
            .await
            .unwrap()
            .map(|p| p.id),
        Some(daily.id)
    );
    assert!(a.pages().get_by_slug(bot, "nope").await.unwrap().is_none());

    // Another organisation sees none of it and cannot remove it.
    assert!(b.pages().get(first.id).await.unwrap().is_none());
    assert!(b.pages().list(None).await.unwrap().is_empty());
    assert!(!b.pages().delete(first.id).await.unwrap());

    assert!(a.pages().delete(first.id).await.unwrap());
    assert!(!a.pages().delete(first.id).await.unwrap());
    assert!(a.pages().get(first.id).await.unwrap().is_none());
}

/// Background tasks (004 US11): ordering, single reporter, tenant isolation, erasure.
pub async fn run_all_004_tasks(store: &dyn Store) {
    let org_a = OrgId::new();
    let org_b = OrgId::new();
    store.ensure_org(org_a, OrgResidency::Eu).await.unwrap();
    store.ensure_org(org_b, OrgResidency::Eu).await.unwrap();
    let a = store.scope(org_a).await.unwrap();
    let b = store.scope(org_b).await.unwrap();
    let now = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();
    let parent = Uuid::new_v4();
    let task = |at| BackgroundTaskRecord {
        run_id: Uuid::new_v4(),
        org_id: org_a,
        parent_session_id: parent,
        parent_run_id: Uuid::new_v4(),
        task_session_id: Uuid::new_v4(),
        title_enc: vec![1, 2, 3],
        created_at: at,
        reported_at: None,
    };
    let first = task(now);
    let second = task(now + chrono::Duration::seconds(1));
    a.background_tasks().insert(second.clone()).await.unwrap();
    a.background_tasks().insert(first.clone()).await.unwrap();
    assert!(a.background_tasks().insert(first.clone()).await.is_err());

    assert_eq!(
        a.background_tasks().list_by_parent(parent).await.unwrap(),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(
        a.background_tasks().get(first.run_id).await.unwrap(),
        Some(first.clone())
    );
    let mut sessions = a.background_tasks().task_session_ids().await.unwrap();
    sessions.sort();
    let mut expected = vec![first.task_session_id, second.task_session_id];
    expected.sort();
    assert_eq!(sessions, expected);

    assert!(
        b.background_tasks()
            .get(first.run_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        b.background_tasks()
            .list_by_parent(parent)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        b.background_tasks()
            .task_session_ids()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !b.background_tasks()
            .mark_reported(first.run_id, now)
            .await
            .unwrap()
    );

    assert!(
        a.background_tasks()
            .mark_reported(first.run_id, now)
            .await
            .unwrap()
    );
    assert!(
        !a.background_tasks()
            .mark_reported(first.run_id, now)
            .await
            .unwrap()
    );
}

/// Shared contract suite covering Migration 013 browser profiles, help requests, bot files,
/// per-bot egress rules, and cross-tenant isolation.
pub async fn run_all_013(store: &dyn Store) {
    let org_a = OrgId::new();
    let org_b = OrgId::new();
    store.ensure_org(org_a, OrgResidency::Eu).await.unwrap();
    store.ensure_org(org_b, OrgResidency::Other).await.unwrap();

    let scope_a = store.scope(org_a).await.unwrap();
    let scope_b = store.scope(org_b).await.unwrap();
    let now = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();

    let sub = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope_a
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: org_a,
            name: "computer-bot".into(),
            owner_subject: sub,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let dek_id = Uuid::new_v4();
    scope_a
        .dek_envelopes()
        .upsert(DekEnvelopeRecord {
            key_id: dek_id,
            org_id: org_a,
            scope: "org".into(),
            subject_id: None,
            wrapped_dek: vec![1, 2, 3],
            kek_ref: "local://test".into(),
            state: "active".into(),
            created_at: now,
            shredded_at: None,
        })
        .await
        .unwrap();

    let session_id = Uuid::new_v4();
    scope_a
        .sessions()
        .create(SessionRecord {
            id: session_id,
            org_id: org_a,
            bot_id,
            subject_id: sub,
            title: Some("browser".into()),
            created_at: now,
        })
        .await
        .unwrap();

    let run_id = Uuid::new_v4();
    scope_a
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id: org_a,
            session_id,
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

    // 1. Browser profile CRUD & deletion + tenant isolation
    scope_a
        .computer()
        .upsert_browser_profile(BrowserProfileRecord {
            bot_id,
            org_id: org_a,
            object_ref: "s3://profiles/bot-1.enc".into(),
            key_id: dek_id,
            size_bytes: 4096,
            updated_at: now,
        })
        .await
        .unwrap();
    let prof = scope_a
        .computer()
        .get_browser_profile(bot_id)
        .await
        .unwrap()
        .expect("profile stored");
    assert_eq!(prof.size_bytes, 4096);
    assert!(
        scope_b
            .computer()
            .get_browser_profile(bot_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_a
            .computer()
            .delete_browser_profile(bot_id)
            .await
            .unwrap()
    );
    assert!(
        scope_a
            .computer()
            .get_browser_profile(bot_id)
            .await
            .unwrap()
            .is_none()
    );

    // 2. Help requests CAS transition + tenant isolation
    let hr_id = Uuid::new_v4();
    scope_a
        .computer()
        .create_help_request(HelpRequestRecord {
            id: hr_id,
            org_id: org_a,
            run_id,
            reason: HelpRequestReason::SignIn,
            state: HelpRequestState::Waiting,
            created_at: now,
            expires_at: now + ChronoDuration::minutes(30),
        })
        .await
        .unwrap();
    assert_eq!(
        scope_a
            .computer()
            .list_help_requests_for_run(run_id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        scope_b
            .computer()
            .get_help_request(hr_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope_a
            .computer()
            .transition_help_request(hr_id, HelpRequestState::Waiting, HelpRequestState::Done)
            .await
            .unwrap()
    );
    assert!(
        !scope_a
            .computer()
            .transition_help_request(hr_id, HelpRequestState::Waiting, HelpRequestState::Expired)
            .await
            .unwrap()
    );

    // 3. Bot files + tenant isolation + bulk bot delete
    let f_id = Uuid::new_v4();
    scope_a
        .computer()
        .record_bot_file(BotFileRecord {
            id: f_id,
            org_id: org_a,
            bot_id,
            run_id: Some(run_id),
            name: "report.csv".into(),
            size_bytes: 512,
            digest: [0x11u8; 32],
            direction: BotFileDirection::FromBot,
            created_at: now,
        })
        .await
        .unwrap();
    assert!(
        scope_a
            .computer()
            .get_bot_file(f_id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        scope_b
            .computer()
            .get_bot_file(f_id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        scope_a
            .computer()
            .delete_bot_files_for_bot(bot_id)
            .await
            .unwrap(),
        1
    );

    // 4. Per-bot egress rules + tenant isolation. The last of several writes of a site counts.
    for limits_bot in [false, true, false] {
        let rule = BotEgressRuleRecord {
            bot_id,
            org_id: org_a,
            suffix: "example.com".into(),
            effect: EgressRuleEffect::Allow,
            limits_bot,
        };
        let computer = scope_a.computer();
        computer.upsert_egress_rule(rule.clone()).await.unwrap();
        assert_eq!(computer.list_egress_rules(bot_id).await.unwrap(), [rule]);
    }
    assert!(
        scope_b
            .computer()
            .list_egress_rules(bot_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        scope_a
            .computer()
            .delete_egress_rule(bot_id, "example.com")
            .await
            .unwrap()
    );
}

/// Spec 017: a conversation's summary and notes, and pausing a run.
pub async fn run_all_017_long_running(store: &dyn Store) {
    use crate::{SessionNoteKind, SessionNoteRecord};

    let org_a = OrgId::new();
    let org_b = OrgId::new();
    store.ensure_org(org_a, OrgResidency::Eu).await.unwrap();
    store.ensure_org(org_b, OrgResidency::Eu).await.unwrap();
    let a = store.scope(org_a).await.unwrap();
    let b = store.scope(org_b).await.unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();
    let session = Uuid::new_v4();
    let note = |kind, body: u8, covers_seq| SessionNoteRecord {
        org_id: org_a,
        session_id: session,
        kind,
        body_enc: vec![body],
        covers_seq,
        tainted: false,
        updated_at: t0,
    };

    assert!(
        a.session_notes()
            .get(session, SessionNoteKind::Summary)
            .await
            .unwrap()
            .is_none()
    );
    a.session_notes()
        .upsert(note(SessionNoteKind::Summary, 1, 40))
        .await
        .unwrap();
    a.session_notes()
        .upsert(note(SessionNoteKind::Notes, 9, 0))
        .await
        .unwrap();
    // Writing again replaces, and the two kinds are separate.
    let mut newer = note(SessionNoteKind::Summary, 2, 80);
    newer.tainted = true;
    a.session_notes().upsert(newer).await.unwrap();
    let got = a
        .session_notes()
        .get(session, SessionNoteKind::Summary)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (got.body_enc, got.covers_seq, got.tainted),
        (vec![2], 80, true)
    );
    let notes = a
        .session_notes()
        .get(session, SessionNoteKind::Notes)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notes.body_enc, vec![9]);
    // Another organisation sees nothing.
    assert!(
        b.session_notes()
            .get(session, SessionNoteKind::Summary)
            .await
            .unwrap()
            .is_none()
    );

    let run = Uuid::new_v4();
    assert!(!a.run_pauses().is_paused(run).await.unwrap());
    assert!(a.run_pauses().pause(run, t0).await.unwrap());
    assert!(
        !a.run_pauses().pause(run, t0).await.unwrap(),
        "already paused"
    );
    assert!(a.run_pauses().is_paused(run).await.unwrap());
    assert!(!b.run_pauses().is_paused(run).await.unwrap());
    assert!(
        !b.run_pauses().resume(run).await.unwrap(),
        "not the other org's"
    );
    assert!(a.run_pauses().resume(run).await.unwrap());
    assert!(!a.run_pauses().is_paused(run).await.unwrap());
    assert!(!a.run_pauses().resume(run).await.unwrap());
}

/// Shared Postgres + SQLite contract suite for 011 extra surfaces.
pub async fn run_all_011(store: &dyn Store) {
    let org_a = OrgId::new();
    let org_b = OrgId::new();
    store.ensure_org(org_a, OrgResidency::Eu).await.unwrap();
    store.ensure_org(org_b, OrgResidency::Eu).await.unwrap();
    let a = store.scope(org_a).await.unwrap();
    let b = store.scope(org_b).await.unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 10, 12, 0, 0).unwrap();

    // 1. Bots + sandboxes + sandbox host + GPU pool/device + sandbox assignment
    let owner = SubjectId::new();
    let bot_id = Uuid::new_v4();
    a.bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: org_a,
            name: "gpu-bot".into(),
            owner_subject: owner,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: t0,
            updated_at: t0,
        })
        .await
        .unwrap();
    let sbx_id = SandboxId::new();
    a.sandboxes()
        .upsert(SandboxRecord {
            id: sbx_id,
            org_id: org_a,
            bot_id,
            driver: "kata_vfio".into(),
            state: "running".into(),
            host_ref: Some("gpu-host-1".into()),
            created_at: t0,
        })
        .await
        .unwrap();

    let host_id = Uuid::new_v4();
    a.extra_surfaces()
        .upsert_sandbox_host(SandboxHostRecord {
            id: host_id,
            az: "eu-central-1a".into(),
            isolation: "kata".into(),
            pool: "gpu-vfio".into(),
            capacity_vms: 4,
            state: "ready".into(),
            image_version: "0.11.0".into(),
            last_heartbeat: t0,
        })
        .await
        .unwrap();
    assert!(
        a.extra_surfaces()
            .get_sandbox_host(host_id)
            .await
            .unwrap()
            .is_some()
    );

    // Multi-tenant GPU pool MUST be refused by CHECK constraint
    let bad_pool = GpuPoolRecord {
        id: Uuid::new_v4(),
        org_id: org_a,
        name: format!("bad-multi-{}", Uuid::new_v4()),
        isolation_kind: GpuIsolationKind::ContainerNvidia,
        gpu_class: "guest_nvidia".into(),
        multi_tenant: true,
    };
    assert!(matches!(
        a.extra_surfaces().upsert_gpu_pool(bad_pool).await,
        Err(StoreError::Constraint(_))
    ));

    let pool_id = Uuid::new_v4();
    a.extra_surfaces()
        .upsert_gpu_pool(GpuPoolRecord {
            id: pool_id,
            org_id: org_a,
            name: format!("vfio-pool-{}", Uuid::new_v4()),
            isolation_kind: GpuIsolationKind::KataVfio,
            gpu_class: "guest_vfio".into(),
            multi_tenant: false,
        })
        .await
        .unwrap();
    assert_eq!(a.extra_surfaces().list_gpu_pools().await.unwrap().len(), 1);
    assert!(
        b.extra_surfaces()
            .list_gpu_pools()
            .await
            .unwrap()
            .is_empty()
    );

    let dev_id = Uuid::new_v4();
    a.extra_surfaces()
        .upsert_gpu_device(GpuDeviceRecord {
            id: dev_id,
            org_id: org_a,
            pool_id,
            host_id,
            vendor: "nvidia".into(),
            model: "L4".into(),
            mem_mb: 24576,
            state: GpuDeviceState::Free,
        })
        .await
        .unwrap();
    a.extra_surfaces()
        .assign_sandbox_device(SandboxDeviceRecord {
            sandbox_id: sbx_id,
            org_id: org_a,
            device_id: dev_id,
            assigned_at: t0,
            released_at: None,
        })
        .await
        .unwrap();
    assert!(
        a.extra_surfaces()
            .set_gpu_device_state(dev_id, GpuDeviceState::Assigned)
            .await
            .unwrap()
    );
    assert!(
        a.extra_surfaces()
            .release_sandbox_device(sbx_id, dev_id, t0)
            .await
            .unwrap()
    );
    assert_eq!(
        a.extra_surfaces()
            .list_sandbox_devices(sbx_id)
            .await
            .unwrap()
            .len(),
        1
    );

    // 2. Guest image extra metadata (license_note, requires_hardware)
    let img_id = Uuid::new_v4();
    a.desktop()
        .upsert_guest_image(GuestImageRecord {
            id: img_id,
            os: GuestOs::Macos,
            version: "0.11.0".into(),
            format: GuestFormat::KernelDisk,
            digest: [0x22u8; 32],
            signature: vec![1, 2, 3],
            capabilities: serde_json::json!({"accessibility": true}),
            local_path: None,
            verified_at: Some(t0),
        })
        .await
        .unwrap();
    assert!(
        a.extra_surfaces()
            .set_guest_image_metadata(GuestImageExtraMetadata {
                id: img_id,
                license_note: Some("Apple EULA: max 2 VMs on Apple Silicon".into()),
                requires_hardware: Some("apple_silicon".into()),
            })
            .await
            .unwrap()
    );
    let meta = a
        .extra_surfaces()
        .get_guest_image_metadata(img_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(meta.requires_hardware.as_deref(), Some("apple_silicon"));

    // 3. Local-PC grants + revoke + tenant isolation
    let grant_id = Uuid::new_v4();
    a.extra_surfaces()
        .insert_local_pc_grant(LocalPcGrantRecord {
            id: grant_id,
            org_id: org_a,
            bot_id,
            root_path: "/home/user/docs".into(),
            canonical_root: "/home/user/docs".into(),
            mode: LocalPcGrantMode::Read,
            granted_by: owner,
            revoked_at: None,
            created_at: t0,
        })
        .await
        .unwrap();
    assert_eq!(
        a.extra_surfaces()
            .list_local_pc_grants(bot_id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        b.extra_surfaces()
            .list_local_pc_grants(bot_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        a.extra_surfaces()
            .revoke_local_pc_grant(grant_id, t0)
            .await
            .unwrap()
    );

    // 4. Extension pairings + revoke + tenant isolation
    let pair_id = Uuid::new_v4();
    a.extra_surfaces()
        .insert_extension_pairing(ExtensionPairingRecord {
            id: pair_id,
            org_id: org_a,
            bot_id,
            extension_id: "ugglaextaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            browser: "chrome".into(),
            pairing_public_key: vec![0x44u8; 32],
            paired_by: owner,
            paired_at: t0,
            last_seen: None,
            revoked_at: None,
        })
        .await
        .unwrap();
    assert!(
        a.extra_surfaces()
            .get_extension_pairing(pair_id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        b.extra_surfaces()
            .get_extension_pairing(pair_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        a.extra_surfaces()
            .revoke_extension_pairing(pair_id, t0)
            .await
            .unwrap()
    );

    // 5. surface_enablement default off + trigger refuses enabled=true when locked_by_policy=true
    let blocked_insert = a
        .extra_surfaces()
        .upsert_surface_enablement(SurfaceEnablementRecord {
            org_id: org_a,
            bot_id,
            surface: "local_pc".into(),
            enabled: true,
            enabled_by: Some(owner),
            enabled_at: Some(t0),
            locked_by_policy: true,
        })
        .await;
    assert!(
        matches!(blocked_insert, Err(StoreError::Constraint(_))),
        "trigger must block enabled=true when locked_by_policy=true, got {blocked_insert:?}"
    );

    a.extra_surfaces()
        .upsert_surface_enablement(SurfaceEnablementRecord {
            org_id: org_a,
            bot_id,
            surface: "local_pc".into(),
            enabled: false,
            enabled_by: None,
            enabled_at: None,
            locked_by_policy: true,
        })
        .await
        .unwrap();
    let blocked_update = a
        .extra_surfaces()
        .upsert_surface_enablement(SurfaceEnablementRecord {
            org_id: org_a,
            bot_id,
            surface: "local_pc".into(),
            enabled: true,
            enabled_by: Some(owner),
            enabled_at: Some(t0),
            locked_by_policy: true,
        })
        .await;
    assert!(
        matches!(blocked_update, Err(StoreError::Constraint(_))),
        "trigger must block update to enabled=true when locked_by_policy=true"
    );

    a.extra_surfaces()
        .upsert_surface_enablement(SurfaceEnablementRecord {
            org_id: org_a,
            bot_id,
            surface: "chrome_ext".into(),
            enabled: true,
            enabled_by: Some(owner),
            enabled_at: Some(t0),
            locked_by_policy: false,
        })
        .await
        .unwrap();
    assert!(
        a.extra_surfaces()
            .get_surface_enablement(bot_id, "chrome_ext")
            .await
            .unwrap()
            .unwrap()
            .enabled
    );
    assert!(
        b.extra_surfaces()
            .list_surface_enablements(None)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Spec 018 loops: sealed loop documents (put, get, list newest first, delete, tenant
/// isolation) and approvals listed by decision time for policy suggestions.
pub async fn run_all_018_loops(store: &dyn Store) {
    use crate::{ApprovalRecord, LoopDocRecord, RunRecord, RunState, SessionRecord};

    let org_a = OrgId::new();
    let org_b = OrgId::new();
    store.ensure_org(org_a, OrgResidency::Eu).await.unwrap();
    store.ensure_org(org_b, OrgResidency::Eu).await.unwrap();
    let a = store.scope(org_a).await.unwrap();
    let b = store.scope(org_b).await.unwrap();
    let t0 = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();
    let doc = |id: Uuid, body: u8, at| LoopDocRecord {
        org_id: org_a,
        kind: "run_goal".into(),
        id,
        body_enc: vec![body],
        updated_at: at,
    };
    let (d1, d2) = (Uuid::new_v4(), Uuid::new_v4());
    assert!(a.loop_docs().get("run_goal", d1).await.unwrap().is_none());
    a.loop_docs().put(doc(d1, 1, t0)).await.unwrap();
    a.loop_docs()
        .put(doc(d2, 2, t0 + chrono::Duration::minutes(5)))
        .await
        .unwrap();
    a.loop_docs()
        .put(doc(d1, 3, t0 + chrono::Duration::minutes(1)))
        .await
        .unwrap();
    let got = a.loop_docs().get("run_goal", d1).await.unwrap().unwrap();
    assert_eq!(got.body_enc, vec![3], "put replaces");
    assert_eq!(got.updated_at, t0 + chrono::Duration::minutes(1));
    let listed = a.loop_docs().list("run_goal", 10).await.unwrap();
    assert_eq!(
        listed.iter().map(|d| d.id).collect::<Vec<_>>(),
        vec![d2, d1],
        "newest first"
    );
    assert_eq!(a.loop_docs().list("run_goal", 1).await.unwrap().len(), 1);
    assert!(
        a.loop_docs()
            .list("experiment", 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(b.loop_docs().get("run_goal", d1).await.unwrap().is_none());
    assert!(b.loop_docs().list("run_goal", 10).await.unwrap().is_empty());
    assert!(!b.loop_docs().delete("run_goal", d1).await.unwrap());
    assert!(a.loop_docs().delete("run_goal", d1).await.unwrap());
    assert!(!a.loop_docs().delete("run_goal", d1).await.unwrap());

    // Approvals decided since a time, newest first, pending ones left out.
    let bot = Uuid::new_v4();
    a.bots()
        .upsert(BotRecord {
            id: bot,
            org_id: org_a,
            name: "loops-bot".into(),
            owner_subject: SubjectId::new(),
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: t0,
            updated_at: t0,
        })
        .await
        .unwrap();
    let session = Uuid::new_v4();
    a.sessions()
        .create(SessionRecord {
            id: session,
            org_id: org_a,
            bot_id: bot,
            subject_id: SubjectId::new(),
            title: None,
            created_at: t0,
        })
        .await
        .unwrap();
    let run = Uuid::new_v4();
    a.runs()
        .create(RunRecord {
            id: run,
            org_id: org_a,
            session_id: session,
            bot_id: bot,
            state: RunState::Running,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: t0,
            finished_at: None,
        })
        .await
        .unwrap();
    let approval = |step: i32, decided: Option<chrono::DateTime<Utc>>| ApprovalRecord {
        id: Uuid::new_v4(),
        org_id: org_a,
        run_id: run,
        step_no: step,
        request_hash: [step as u8; 32],
        tool_name: None,
        summary: format!("step {step}"),
        risk_class: "send".into(),
        origin: None,
        tainted: false,
        state: if decided.is_some() {
            "approved"
        } else {
            "pending"
        }
        .into(),
        expires_at: t0 + chrono::Duration::days(1),
        decided_by: decided.map(|_| SubjectId::new()),
        decided_at: decided,
        decision_scope: decided.map(|_| "once".to_string()),
        decision_sig: decided.map(|_| vec![1, 2, 3]),
        created_at: t0,
    };
    let old = approval(1, Some(t0 - chrono::Duration::days(40)));
    let recent = approval(2, Some(t0 + chrono::Duration::hours(1)));
    let newest = approval(3, Some(t0 + chrono::Duration::hours(2)));
    let pending = approval(4, None);
    for rec in [&old, &recent, &newest, &pending] {
        a.approvals().create(rec.clone()).await.unwrap();
    }
    let since = a
        .approvals()
        .list_decided_since(t0 - chrono::Duration::days(30), 10)
        .await
        .unwrap();
    assert_eq!(
        since.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![newest.id, recent.id]
    );
    assert_eq!(
        a.approvals()
            .list_decided_since(t0 - chrono::Duration::days(30), 1)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        b.approvals()
            .list_decided_since(t0 - chrono::Duration::days(90), 10)
            .await
            .unwrap()
            .is_empty()
    );
}
