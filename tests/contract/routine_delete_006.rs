//! Deleting a routine behaves the same in both stores: its own records go, a run under way keeps
//! it, and nothing else is touched.

use chrono::{Duration, Utc};
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_store::{
    BotRecord, BotState, EventDeliveryRecord, EventDeliveryState, EventSubscriptionRecord,
    OrgScope, RoutineAutonomy, RoutineCatchup, RoutineDeletion, RoutineFireRecord,
    RoutineFireState, RoutineRecord, RunRecord, RunState, SessionRecord, Store, audit,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_tests::PgTestHarness;
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn sqlite_deletes_a_routine_and_what_hangs_off_it() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("delete006.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x33u8; 32])),
        audit_kek: Some([0x43u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    exercise(scope.as_ref()).await;
}

#[tokio::test]
async fn postgres_deletes_a_routine_and_what_hangs_off_it() {
    let harness = PgTestHarness::start().await;
    harness.store.migrate().await.unwrap();
    let org = OrgId::new();
    harness
        .store
        .ensure_org(org, OrgResidency::Eu)
        .await
        .unwrap();
    let other = OrgId::new();
    harness
        .store
        .ensure_org(other, OrgResidency::Eu)
        .await
        .unwrap();
    let scope = harness.store.scope(org).await.unwrap();
    let routine = exercise(scope.as_ref()).await;

    // Another organisation cannot delete it.
    let stranger = harness.store.scope(other).await.unwrap();
    assert_eq!(
        stranger
            .routines()
            .delete(routine, Utc::now())
            .await
            .unwrap(),
        RoutineDeletion::NotFound
    );
    assert!(scope.routines().get(routine).await.unwrap().is_some());
}

/// Returns the routine that was left alone.
async fn exercise(scope: &dyn OrgScope) -> Uuid {
    let org_id = scope.org_id();
    let now = audit::normalize_timestamp(Utc::now());
    let subject = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "delete-bot".into(),
            owner_subject: subject,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let session_id = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: session_id,
            org_id,
            bot_id,
            subject_id: subject,
            title: Some("delete".into()),
            created_at: now,
        })
        .await
        .unwrap();

    let routine = |id: Uuid| RoutineRecord {
        id,
        org_id,
        bot_id,
        name: "nightly".into(),
        trigger: serde_json::json!({"kind": "manual"}),
        tz: "UTC".into(),
        prompt: "Run".into(),
        skill_ids: vec![],
        autonomy: RoutineAutonomy::Supervised,
        catchup: RoutineCatchup::RunOnce,
        catchup_max: 1,
        max_concurrent: 1,
        retry: serde_json::json!({"max": 3, "backoff_s": [1]}),
        budget_id: None,
        enabled: true,
        version: 1,
        created_at: now,
    };
    let doomed = Uuid::new_v4();
    let kept = Uuid::new_v4();
    scope.routines().upsert(routine(doomed)).await.unwrap();
    scope.routines().upsert(routine(kept)).await.unwrap();

    let subscription_id = Uuid::new_v4();
    scope
        .events()
        .upsert_subscription(EventSubscriptionRecord {
            id: subscription_id,
            org_id,
            routine_id: doomed,
            connector: "github".into(),
            event_kind: "issue.opened".into(),
            filter: serde_json::json!({}),
            cursor: None,
            max_per_hour: 20,
            enabled: true,
        })
        .await
        .unwrap();
    scope
        .events()
        .record_delivery(EventDeliveryRecord {
            subscription_id,
            org_id,
            event_id: "1".into(),
            run_id: None,
            state: EventDeliveryState::Started,
            received_at: now,
        })
        .await
        .unwrap();
    scope
        .routines()
        .record_webhook_delivery(doomed, "d-1", now)
        .await
        .unwrap();

    let run_id = Uuid::new_v4();
    scope
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id,
            session_id,
            bot_id,
            state: RunState::SuspendedApproval,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();
    scope
        .routines()
        .record_fire(RoutineFireRecord {
            routine_id: doomed,
            org_id,
            due_at: now,
            run_id: Some(run_id),
            state: RoutineFireState::Started,
            attempt: 0,
            claimed_by: None,
            claim_expires_at: None,
            next_attempt_at: None,
        })
        .await
        .unwrap();

    // A run waiting for approval keeps its routine.
    assert_eq!(
        scope.routines().delete(doomed, Utc::now()).await.unwrap(),
        RoutineDeletion::Busy
    );
    assert!(scope.routines().get(doomed).await.unwrap().is_some());

    scope
        .runs()
        .update_state(run_id, RunState::Completed, false, Some(now))
        .await
        .unwrap();
    // A fire still waiting to be picked up is cancelled with the routine.
    scope
        .routines()
        .record_fire(RoutineFireRecord {
            routine_id: doomed,
            org_id,
            due_at: now + Duration::seconds(60),
            run_id: None,
            state: RoutineFireState::Pending,
            attempt: 0,
            claimed_by: None,
            claim_expires_at: None,
            next_attempt_at: None,
        })
        .await
        .unwrap();
    assert_eq!(
        scope.routines().delete(doomed, Utc::now()).await.unwrap(),
        RoutineDeletion::Deleted
    );

    assert!(scope.routines().get(doomed).await.unwrap().is_none());
    assert!(
        scope
            .routines()
            .list_fires(doomed)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        scope
            .events()
            .get_subscription(subscription_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(scope.runs().get(run_id).await.unwrap().is_some());
    assert!(scope.routines().get(kept).await.unwrap().is_some());
    assert_eq!(
        scope.routines().delete(doomed, Utc::now()).await.unwrap(),
        RoutineDeletion::NotFound
    );
    kept
}
