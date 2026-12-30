use chrono::{TimeZone, Utc};
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_scheduler::catchup::compute_catchup_dues;
use uggla_scheduler::claim::{ClaimEngine, ConcurrencyPolicy, DispatchOutcome, RetryOutcome};
use uggla_scheduler::cron::CronSchedule;
use uggla_scheduler::events::{AppEvent, EventDeliveryMode, EventSource, StaticEventSource};
use uggla_scheduler::retry::next_retry_delay_secs;
use uggla_scheduler::routine::{
    AutonomyCheck, RetryPolicy, TriggerSpec, evaluate_routine_step_autonomy,
};
use uggla_scheduler::triggers::cron::{enqueue_cron_dues, enqueue_fire_at};
use uggla_scheduler::triggers::event::enqueue_event_fire;
use uggla_scheduler::triggers::webhook::{ingest_webhook, sign_webhook_payload};
use uggla_store::{
    BotRecord, BotState, RoutineAutonomy, RoutineCatchup, RoutineFireRecord, RoutineFireState,
    RoutineRecord, SessionRecord, Store, audit,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[test]
fn cron_dst_spring_forward_and_fall_back_semantics() {
    // US Eastern spring forward: 2026-03-08 02:00 EST jumps directly to 03:00 EDT.
    // A daily 02:30 America/New_York cron must fire once at the next valid instant (03:00 EDT = 07:00Z).
    let sched = CronSchedule::parse("30 2 * * *", "America/New_York").unwrap();
    let before_gap = Utc.with_ymd_and_hms(2026, 3, 8, 6, 55, 0).unwrap(); // 01:55 EST
    let due_gap = sched.next_due(before_gap).unwrap().expect("due");
    assert_eq!(due_gap, Utc.with_ymd_and_hms(2026, 3, 8, 7, 0, 0).unwrap());

    // Subsequent fire on 2026-03-09 must return to 02:30 EDT (= 06:30Z).
    let next_day = sched.next_due(due_gap).unwrap().expect("next day due");
    assert_eq!(
        next_day,
        Utc.with_ymd_and_hms(2026, 3, 9, 6, 30, 0).unwrap()
    );

    // US Eastern fall back: 2026-11-01 01:30 America/New_York happens twice (05:30Z EDT, then 06:30Z EST).
    // Must fire ONCE on the first occurrence (05:30Z) and next on 2026-11-02 (06:30Z).
    let sched_fb = CronSchedule::parse("30 1 * * *", "America/New_York").unwrap();
    let before_fold = Utc.with_ymd_and_hms(2026, 11, 1, 5, 0, 0).unwrap(); // 01:00 EDT
    let first_occ = sched_fb.next_due(before_fold).unwrap().expect("first fold");
    assert_eq!(
        first_occ,
        Utc.with_ymd_and_hms(2026, 11, 1, 5, 30, 0).unwrap()
    );
    let after_first = sched_fb
        .next_due(first_occ)
        .unwrap()
        .expect("must skip second 01:30");
    assert_eq!(
        after_first,
        Utc.with_ymd_and_hms(2026, 11, 2, 6, 30, 0).unwrap()
    );
}

#[test]
fn catchup_policies_and_retry_backoff() {
    let sched = CronSchedule::parse("0 * * * *", "UTC").unwrap();
    let last_due = Utc.with_ymd_and_hms(2026, 5, 1, 10, 0, 0).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 5, 1, 14, 15, 0).unwrap();

    assert!(
        compute_catchup_dues(&sched, last_due, now, RoutineCatchup::Skip, 10)
            .unwrap()
            .is_empty()
    );

    let once = compute_catchup_dues(&sched, last_due, now, RoutineCatchup::RunOnce, 10).unwrap();
    assert_eq!(
        once,
        vec![Utc.with_ymd_and_hms(2026, 5, 1, 14, 0, 0).unwrap()]
    );

    let capped = compute_catchup_dues(&sched, last_due, now, RoutineCatchup::RunAll, 2).unwrap();
    assert_eq!(
        capped,
        vec![
            Utc.with_ymd_and_hms(2026, 5, 1, 13, 0, 0).unwrap(),
            Utc.with_ymd_and_hms(2026, 5, 1, 14, 0, 0).unwrap(),
        ]
    );
    // Resuming after the newest fire replays nothing older.
    assert!(
        compute_catchup_dues(&sched, capped[1], now, RoutineCatchup::RunAll, 2)
            .unwrap()
            .is_empty()
    );

    let retry = RetryPolicy {
        max: 3,
        backoff_s: vec![30, 120, 600],
    };
    assert_eq!(next_retry_delay_secs(&retry, 0), Some(30));
    assert_eq!(next_retry_delay_secs(&retry, 1), Some(120));
    assert_eq!(next_retry_delay_secs(&retry, 2), Some(600));
    assert_eq!(next_retry_delay_secs(&retry, 3), None);
}

#[test]
fn autonomy_r4_never_bypasses_003_policy_or_trust_ceiling() {
    // Default RoutineAutonomy is Supervised; risky steps require approval.
    assert_eq!(RoutineAutonomy::default(), RoutineAutonomy::Supervised);
    assert_eq!(
        evaluate_routine_step_autonomy(RoutineAutonomy::Supervised, true, false, false, false),
        AutonomyCheck::AskOwner
    );
    // Autonomous opt-in may auto-run safe low-risk steps ONLY when untainted and policy allows.
    assert_eq!(
        evaluate_routine_step_autonomy(RoutineAutonomy::Autonomous, false, false, false, false),
        AutonomyCheck::Proceed
    );
    // Tainted run or destructive/policy-deny STILL cannot bypass 003 approvals/denies.
    assert_eq!(
        evaluate_routine_step_autonomy(RoutineAutonomy::Autonomous, true, true, false, false),
        AutonomyCheck::AskOwner
    );
    assert_eq!(
        evaluate_routine_step_autonomy(RoutineAutonomy::Autonomous, true, false, true, false),
        AutonomyCheck::Deny
    );
    assert_eq!(
        evaluate_routine_step_autonomy(RoutineAutonomy::Autonomous, true, false, false, true),
        AutonomyCheck::AskOwner
    );
}

#[tokio::test]
async fn webhook_hmac_auth_idempotency_concurrency_and_retry_contract() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("sched.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x61u8; 32])),
        audit_kek: Some([0x71u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let org_id = OrgId::new();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let sub = SubjectId::new();
    let bot_id = Uuid::new_v4();
    let now = audit::normalize_timestamp(Utc::now());

    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "sched-bot".into(),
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
            title: Some("routine-session".into()),
            created_at: now,
        })
        .await
        .unwrap();

    let routine_id = Uuid::new_v4();
    scope
        .routines()
        .upsert(RoutineRecord {
            id: routine_id,
            org_id,
            bot_id,
            name: "hook-routine".into(),
            trigger: serde_json::json!({"kind": "webhook"}),
            tz: "UTC".into(),
            prompt: "Handle event".into(),
            skill_ids: vec![],
            autonomy: RoutineAutonomy::Supervised,
            catchup: RoutineCatchup::Skip,
            catchup_max: 1,
            max_concurrent: 1,
            retry: serde_json::json!({"max": 2, "backoff_s": [10, 20]}),
            budget_id: None,
            enabled: true,
            version: 1,
            created_at: now,
        })
        .await
        .unwrap();

    let secret = b"webhook-secret-32-bytes-key-material";
    let body = br#"{"event":"build_failed"}"#;
    let sig = sign_webhook_payload(secret, now.timestamp(), "k1", body);

    // Invalid signature rejected fail-closed
    assert!(
        ingest_webhook(
            scope.as_ref(),
            routine_id,
            "k1",
            secret,
            now.timestamp(),
            body,
            "sha256=deadbeef",
            now,
            300,
        )
        .await
        .is_err()
    );

    // Valid first webhook delivery inserts one fire
    let due1 = ingest_webhook(
        scope.as_ref(),
        routine_id,
        "k1",
        secret,
        now.timestamp(),
        body,
        &sig,
        now,
        300,
    )
    .await
    .unwrap();
    assert!(due1.is_some());

    // Duplicate idempotency key returns None and creates no second fire
    let due_dup = ingest_webhook(
        scope.as_ref(),
        routine_id,
        "k1",
        secret,
        now.timestamp(),
        body,
        &sig,
        now,
        300,
    )
    .await
    .unwrap();
    assert!(due_dup.is_none());

    // Enqueue a second simultaneous fire while max_concurrent = 1
    let due2 = due1.unwrap() + chrono::Duration::seconds(1);
    assert!(
        scope
            .routines()
            .record_fire(RoutineFireRecord {
                routine_id,
                org_id,
                due_at: due2,
                run_id: None,
                state: RoutineFireState::Pending,
                attempt: 0,
                claimed_by: None,
                claim_expires_at: None,
                next_attempt_at: None,
            })
            .await
            .unwrap()
    );

    // First claim dispatches a run
    let d1 = ClaimEngine::claim_and_dispatch(
        scope.as_ref(),
        "w1",
        sess_id,
        due2,
        60,
        ConcurrencyPolicy::SkipWhenFull,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(d1, DispatchOutcome::Started { .. }));

    // Second fire hits max_concurrent=1 and skips cleanly per SkipWhenFull policy
    let d2 = ClaimEngine::claim_and_dispatch(
        scope.as_ref(),
        "w1",
        sess_id,
        due2,
        60,
        ConcurrencyPolicy::SkipWhenFull,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(d2, DispatchOutcome::SkippedConcurrency { .. }));

    assert!(CronSchedule::parse("bad cron", "UTC").is_err());
    assert!(CronSchedule::parse("* * * * *", "Invalid/Zone").is_err());
    let valid_sched = CronSchedule::parse("0 * * * *", "UTC").unwrap();
    assert_eq!(valid_sched.expr(), "0 * * * *");
    assert_eq!(valid_sched.tz_name(), "UTC");

    let spec_cron = TriggerSpec::Cron {
        expr: "0 * * * *".into(),
    };
    assert!(serde_json::to_value(&spec_cron).is_ok());

    let cron_r_id = Uuid::new_v4();
    let cron_routine = RoutineRecord {
        id: cron_r_id,
        org_id,
        bot_id,
        name: "cron-trigger-test".into(),
        trigger: serde_json::json!({"kind": "cron", "expr": "0 * * * *"}),
        tz: "UTC".into(),
        prompt: "p".into(),
        skill_ids: vec![],
        autonomy: RoutineAutonomy::Supervised,
        catchup: RoutineCatchup::RunAll,
        catchup_max: 2,
        max_concurrent: 1,
        retry: serde_json::json!({"max": 1, "backoff_s": [5]}),
        budget_id: None,
        enabled: true,
        version: 1,
        created_at: now,
    };
    scope.routines().upsert(cron_routine.clone()).await.unwrap();
    let dues = enqueue_cron_dues(
        scope.as_ref(),
        &cron_routine,
        "0 * * * *",
        now - chrono::Duration::hours(2),
        now,
    )
    .await
    .unwrap();
    assert!(!dues.is_empty());
    let single_due = now + chrono::Duration::seconds(5);
    assert!(
        enqueue_fire_at(scope.as_ref(), cron_r_id, single_due)
            .await
            .unwrap()
    );
    assert!(
        !enqueue_fire_at(scope.as_ref(), cron_r_id, single_due)
            .await
            .unwrap()
    );
    assert!(
        enqueue_event_fire(
            scope.as_ref(),
            cron_r_id,
            single_due + chrono::Duration::seconds(1)
        )
        .await
        .unwrap()
    );

    let claimed = scope
        .routines()
        .claim_next_fire("w-fail", now + chrono::Duration::seconds(10), 60)
        .await
        .unwrap()
        .unwrap();
    let out1 =
        ClaimEngine::record_fire_failure(scope.as_ref(), &cron_routine, &claimed, "w-fail", now)
            .await
            .unwrap();
    assert!(matches!(
        out1,
        RetryOutcome::ScheduledRetry { attempt: 1, .. }
    ));
    let mut exhausted = claimed.clone();
    exhausted.attempt = 1;
    let out2 =
        ClaimEngine::record_fire_failure(scope.as_ref(), &cron_routine, &exhausted, "w-fail", now)
            .await
            .unwrap();
    assert!(matches!(out2, RetryOutcome::TerminalFailed { attempt: 2 }));

    let source = StaticEventSource::new(
        "mail",
        EventDeliveryMode::Poll,
        vec![AppEvent {
            event_id: "m1".into(),
            connector: "mail".into(),
            kind: "new_mail".into(),
            actor_id: "a".into(),
            self_caused: false,
            summary: "hi".into(),
            occurred_at: now,
        }],
    );
    assert_eq!(source.connector_id(), "mail");
    assert_eq!(source.poll(Some("1")).await.unwrap().events.len(), 0);
}

#[test]
fn neither_autonomy_mode_overrides_a_deny_a_taint_or_the_trust_ceiling() {
    use uggla_scheduler::routine::AutonomyCheck::{AskOwner, Deny, Proceed};
    for mode in [RoutineAutonomy::Supervised, RoutineAutonomy::Autonomous] {
        // (risky, tainted, denied, above ceiling)
        for (risky, tainted, denied, ceiling, expected) in [
            (false, false, false, false, Proceed),
            (true, false, false, false, AskOwner),
            (false, true, false, false, AskOwner),
            (false, false, false, true, AskOwner),
            (false, false, true, false, Deny),
            (true, true, true, true, Deny),
        ] {
            assert_eq!(
                evaluate_routine_step_autonomy(mode, risky, tainted, denied, ceiling),
                expected
            );
        }
    }
    let manual: TriggerSpec =
        serde_json::from_value(serde_json::json!({"kind": "manual"})).unwrap();
    assert_eq!(manual, TriggerSpec::Manual);
    let empty = RetryPolicy {
        max: 1,
        backoff_s: vec![],
    };
    assert_eq!(next_retry_delay_secs(&empty, 0), Some(30));
    assert_eq!(
        RetryPolicy::from_json(&serde_json::json!(7)),
        RetryPolicy::default()
    );
    assert!(CronSchedule::parse("nonsense", "UTC").is_err());
    assert!(CronSchedule::parse("0 9 * * *", "Mars/Base").is_err());
}
