//! The execution lease on a run: one holder at a time, taken over only once it lapses.

use chrono::{Duration, Utc};
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SandboxId, SubjectId};
use uggla_store::{
    BotRecord, BotState, NewReply, RunRecord, RunState, SandboxRecord, SessionRecord, Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_tests::PgTestHarness;
use uuid::Uuid;
use zeroize::Zeroizing;

async fn lease_scenario<S: Store>(store: &S, org_id: OrgId) -> RunRecord {
    let scope = store.scope(org_id).await.unwrap();
    let now = Utc::now();
    let (bot_id, session_id, run_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let subject = SubjectId::new();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "lease".into(),
            owner_subject: subject,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    scope
        .sessions()
        .create(SessionRecord {
            id: session_id,
            org_id,
            bot_id,
            subject_id: subject,
            title: None,
            created_at: now,
        })
        .await
        .unwrap();
    scope
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id,
            session_id,
            bot_id,
            state: RunState::Queued,
            claimed_by: Some("a".into()),
            claim_expires_at: Some(now + Duration::seconds(30)),
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();
    let runs = scope.runs();

    assert!(runs.claim_next("b", now, 30).await.unwrap().is_none());
    assert!(!runs.claim(run_id, "b", now, 30).await.unwrap());
    assert!(runs.claim(run_id, "a", now, 30).await.unwrap());

    let lapsed = now + Duration::seconds(31);
    let taken = runs.claim_next("b", lapsed, 30).await.unwrap().unwrap();
    assert_eq!(taken.id, run_id);
    assert!(!runs.claim(run_id, "a", lapsed, 30).await.unwrap());

    // Paused for human control: claimable again once no lease is active.
    runs.update_state(run_id, RunState::PausedLease, false, None)
        .await
        .unwrap();
    scope
        .sandboxes()
        .upsert(SandboxRecord {
            id: SandboxId(bot_id),
            org_id,
            bot_id,
            driver: "container".into(),
            state: "active".into(),
            host_ref: None,
            created_at: now,
        })
        .await
        .unwrap();
    scope
        .leases()
        .try_acquire(SandboxId(bot_id), subject, lapsed, 60)
        .await
        .unwrap();
    assert!(runs.claim_next("b", lapsed, 30).await.unwrap().is_none());
    let expired = lapsed + Duration::seconds(61);
    assert!(runs.claim_next("b", expired, 30).await.unwrap().is_some());

    runs.update_state(run_id, RunState::Completed, false, Some(lapsed))
        .await
        .unwrap();
    assert!(!runs.claim(run_id, "b", lapsed, 30).await.unwrap());
    runs.get(run_id).await.unwrap().unwrap()
}

/// A stop and the end of a run race; whichever is stored first counts, and the reply is kept only
/// with the end.
async fn ending_scenario<S: Store>(store: &S, org_id: OrgId, old: RunRecord) {
    let scope = store.scope(org_id).await.unwrap();
    let (runs, now) = (scope.runs(), Utc::now());
    let session_id = old.session_id;
    let new_run = async || {
        let id = Uuid::new_v4();
        runs.create(RunRecord {
            id,
            state: RunState::Running,
            finished_at: None,
            claimed_by: None,
            claim_expires_at: None,
            ..old.clone()
        })
        .await
        .unwrap();
        id
    };
    let reply = || {
        Some(NewReply {
            session_id,
            subject_id: SubjectId::new(),
            content_enc: scope.seal_interim(b"an essay").unwrap(),
            content_key_ref: "k".into(),
        })
    };
    let kept = async || {
        let all = scope.messages().list_paginated(session_id, 0, 50).await;
        all.unwrap().len()
    };
    let state = async |id| runs.get(id).await.unwrap().unwrap();

    let stopped = new_run().await;
    assert!(runs.cancel(stopped, now).await.unwrap());
    assert!(!runs.complete(stopped, reply(), true, now).await.unwrap());
    assert!(!runs.cancel(stopped, now).await.unwrap(), "only once");
    assert_eq!(state(stopped).await.state, RunState::Cancelled);
    assert_eq!(kept().await, 0);

    let ended = new_run().await;
    assert!(runs.complete(ended, reply(), true, now).await.unwrap());
    assert!(!runs.cancel(ended, now).await.unwrap());
    let run = state(ended).await;
    assert_eq!((run.state, run.tainted), (RunState::Completed, true));
    assert!(run.finished_at.is_some());
    assert_eq!(kept().await, 1);

    let silent = new_run().await;
    assert!(runs.complete(silent, None, false, now).await.unwrap());
    assert_eq!(kept().await, 1);
}

#[tokio::test]
async fn sqlite_and_postgres_run_leases_agree() {
    let dir = tempdir().unwrap();
    let sqlite = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("lease.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x21u8; 32])),
        audit_kek: Some([0x22u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    sqlite.migrate().await.unwrap();
    let org = sqlite.local_scope().await.unwrap().org_id();
    let run = lease_scenario(&sqlite, org).await;
    ending_scenario(&sqlite, org, run).await;

    let pg = PgTestHarness::start().await;
    pg.store.migrate().await.unwrap();
    let org = OrgId::new();
    pg.store.ensure_org(org, OrgResidency::Eu).await.unwrap();
    let run = lease_scenario(&pg.store, org).await;
    ending_scenario(&pg.store, org, run).await;
}
