//! Which secrets a bot may see is the same in both stores: only the ones it holds an active grant
//! for, never another bot's, never another organisation's, and never a value.

use chrono::Utc;
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_store::{
    BotRecord, BotState, DekEnvelopeRecord, NewSecretRecord, OrgScope, SecretGrantRecord, Store,
    audit,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_tests::PgTestHarness;
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn sqlite_lists_only_secrets_with_an_active_grant() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("secret-handles.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x36u8; 32])),
        audit_kek: Some([0x46u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    exercise(scope.as_ref()).await;
}

#[tokio::test]
async fn postgres_lists_only_secrets_with_an_active_grant() {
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
    let bot = exercise(scope.as_ref()).await;

    // The same bot id asked about in another organisation sees nothing.
    let stranger = harness.store.scope(other).await.unwrap();
    assert!(
        stranger
            .secrets()
            .list_granted_to_bot(bot)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn add_bot(scope: &dyn OrgScope, name: &str) -> Uuid {
    let now = audit::normalize_timestamp(Utc::now());
    let id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id,
            org_id: scope.org_id(),
            name: name.into(),
            owner_subject: SubjectId::new(),
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    id
}

async fn add_secret(scope: &dyn OrgScope, key_id: Uuid, handle: &str, origin: &str) -> Uuid {
    let id = Uuid::new_v4();
    scope
        .secrets()
        .put_sealed(NewSecretRecord {
            id,
            org_id: scope.org_id(),
            handle: handle.into(),
            kind: "password".into(),
            value_enc: vec![0xAB, 0xCD, 0xEF],
            key_id,
            origin_pattern: origin.into(),
            created_at: audit::normalize_timestamp(Utc::now()),
        })
        .await
        .unwrap();
    id
}

async fn grant(scope: &dyn OrgScope, secret_id: Uuid, bot_id: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    scope
        .secret_grants()
        .grant(SecretGrantRecord {
            any_field: false,
            id,
            org_id: scope.org_id(),
            secret_id,
            bot_id,
            granted_by: SubjectId::new(),
            revoked_at: None,
            created_at: audit::normalize_timestamp(Utc::now()),
        })
        .await
        .unwrap();
    id
}

async fn handles(scope: &dyn OrgScope, bot: Uuid) -> Vec<String> {
    scope
        .secrets()
        .list_granted_to_bot(bot)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.handle)
        .collect()
}

/// Returns the bot that was granted something.
async fn exercise(scope: &dyn OrgScope) -> Uuid {
    let now = audit::normalize_timestamp(Utc::now());
    let key_id = Uuid::new_v4();
    scope
        .dek_envelopes()
        .upsert(DekEnvelopeRecord {
            key_id,
            org_id: scope.org_id(),
            scope: "subject".into(),
            subject_id: Some(SubjectId::new()),
            wrapped_dek: vec![1, 2, 3],
            kek_ref: "local://test".into(),
            state: "active".into(),
            created_at: now,
            shredded_at: None,
        })
        .await
        .unwrap();
    let bot = add_bot(scope, "granted").await;
    let other_bot = add_bot(scope, "other").await;

    // Nothing stored, nothing granted.
    assert!(handles(scope, bot).await.is_empty());

    let github = add_secret(scope, key_id, "github", "https://github.com").await;
    let bank = add_secret(scope, key_id, "bank", "https://bank.example").await;
    let mail = add_secret(scope, key_id, "mail", "https://mail.example").await;
    let lonely = add_secret(scope, key_id, "lonely", "https://lonely.example").await;

    // Stored but not granted to anyone: invisible.
    assert!(handles(scope, bot).await.is_empty());

    // Granted: visible, ordered by handle, with metadata only.
    grant(scope, github, bot).await;
    let revoked = grant(scope, bank, bot).await;
    grant(scope, mail, other_bot).await;
    // A second grant for the same secret must not repeat it.
    grant(scope, github, bot).await;
    assert_eq!(handles(scope, bot).await, ["bank", "github"]);
    let github_meta = scope
        .secrets()
        .list_granted_to_bot(bot)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.handle == "github")
        .unwrap();
    assert_eq!(github_meta.kind, "password");
    assert_eq!(github_meta.origin_pattern, "https://github.com");

    // Another bot's grant is not this bot's.
    assert_eq!(handles(scope, other_bot).await, ["mail"]);

    // Revoked: gone for this bot only.
    assert!(scope.secret_grants().revoke(revoked, now).await.unwrap());
    assert_eq!(handles(scope, bot).await, ["github"]);
    assert_eq!(handles(scope, other_bot).await, ["mail"]);

    // Deleted: a secret nobody was granted can be deleted and was never listed; one that still has
    // a grant cannot be deleted, so it cannot vanish and stay listed.
    assert!(scope.secrets().delete(lonely).await.unwrap());
    assert!(scope.secrets().delete(github).await.is_err());
    assert_eq!(handles(scope, bot).await, ["github"]);
    bot
}
