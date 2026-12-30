//! SQLite has one write lock. Opening a scope and reading must not wait for it, or a slow write
//! makes every read fail with "database is locked".

use std::time::Duration;
use tempfile::tempdir;
use uggla_core::LOCAL_ORG_ID;
use uggla_store::Store;
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use zeroize::Zeroizing;

#[tokio::test]
async fn a_slow_write_does_not_hold_up_opening_a_scope_and_reading() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("slow_writer.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x35u8; 32])),
        audit_kek: Some([0x45u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    // The first time writes the organization.
    assert_eq!(store.local_scope().await.unwrap().org_id(), LOCAL_ORG_ID);

    let slow_write = store.pool().begin_with("BEGIN IMMEDIATE").await.unwrap();
    // Shorter than the five seconds SQLite waits for the lock, so waiting for it fails here.
    let read = tokio::time::timeout(Duration::from_secs(4), async {
        let scope = store.local_scope().await.unwrap();
        scope.bots().list(false).await.unwrap()
    })
    .await;
    assert!(read.expect("reading waited for the write lock").is_empty());
    slow_write.rollback().await.unwrap();
    assert_eq!(store.list_org_ids().await.unwrap(), [LOCAL_ORG_ID]);
}
