//! Deleting a conversation behaves the same in both stores: it and its messages are tombstoned,
//! it leaves `get` and `list_by_bot`, and its runs stay.

use chrono::Utc;
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_store::{
    BotRecord, BotState, MessageRole, OrgScope, RunRecord, RunState, SessionRecord, Store, audit,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_tests::PgTestHarness;
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn sqlite_deletes_a_conversation_and_keeps_its_runs() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("session-delete.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x35u8; 32])),
        audit_kek: Some([0x45u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    exercise(scope.as_ref()).await;
}

#[tokio::test]
async fn postgres_deletes_a_conversation_and_keeps_its_runs() {
    let harness = PgTestHarness::start().await;
    harness.store.migrate().await.unwrap();
    let org = OrgId::new();
    let other = OrgId::new();
    for id in [org, other] {
        harness
            .store
            .ensure_org(id, OrgResidency::Eu)
            .await
            .unwrap();
    }
    let scope = harness.store.scope(org).await.unwrap();
    let chat = exercise(scope.as_ref()).await;

    // Another organisation cannot delete it.
    let stranger = harness.store.scope(other).await.unwrap();
    assert!(!stranger.sessions().delete(chat).await.unwrap());
}

/// Returns a conversation that was left alone.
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
            name: "chat-bot".into(),
            owner_subject: subject,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let chat = |title: &str| SessionRecord {
        id: Uuid::new_v4(),
        org_id,
        bot_id,
        subject_id: subject,
        title: Some(title.into()),
        created_at: now,
    };
    let doomed = chat("doomed");
    let kept = chat("kept");
    scope.sessions().create(doomed.clone()).await.unwrap();
    scope.sessions().create(kept.clone()).await.unwrap();
    scope
        .messages()
        .append(
            doomed.id,
            subject,
            MessageRole::User,
            vec![1, 2, 3],
            "k1",
            false,
        )
        .await
        .unwrap();
    let run_id = Uuid::new_v4();
    scope
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id,
            session_id: doomed.id,
            bot_id,
            state: RunState::Completed,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: Some(now),
        })
        .await
        .unwrap();

    assert!(scope.sessions().delete(doomed.id).await.unwrap());

    assert!(scope.sessions().get(doomed.id).await.unwrap().is_none());
    let listed = scope.sessions().list_by_bot(bot_id, 50, 0).await.unwrap();
    assert_eq!(
        listed.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![kept.id]
    );
    // The run, and so its receipt, stays.
    assert!(scope.runs().get(run_id).await.unwrap().is_some());
    // Once gone it is gone: a second delete finds nothing, and so does a stranger id.
    assert!(!scope.sessions().delete(doomed.id).await.unwrap());
    assert!(!scope.sessions().delete(Uuid::new_v4()).await.unwrap());
    assert!(scope.sessions().get(kept.id).await.unwrap().is_some());
    kept.id
}
