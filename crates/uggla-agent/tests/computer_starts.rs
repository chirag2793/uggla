//! Starting bot computers: a slow start holds up only its own bot, still counts towards the
//! limit, and is stopped with the rest when the server stops.
#![cfg(unix)]

mod support;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use support::OwnDisk;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use uggla_agent::sandbox::SandboxManager;
use uggla_store::Store;
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn a_slow_start_holds_up_only_its_own_bot() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("s.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
        audit_kek: Some([0x32u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let at = |name: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let (slow, quick, third) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let go = Arc::new(Semaphore::new(0));
    let driver = OwnDisk {
        root: at("d"),
        sockets: at("s"),
        held: HashMap::from([(slow, Arc::clone(&go))]),
        ..OwnDisk::default()
    };
    let manager =
        SandboxManager::new_with_driver(driver, dir.path().join("w"), dir.path().join("c"), 2, 900);
    for bot in [slow, quick, third] {
        manager.prepare(&*scope, bot).await.unwrap();
    }

    let soon = Duration::from_secs(10);
    let starting = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.ensure(slow).await }
    });
    // Until its place is taken, one more would fit.
    tokio::time::sleep(Duration::from_millis(300)).await;
    timeout(soon, manager.ensure(quick)).await.unwrap().unwrap();
    assert!(manager.is_awake(quick).await && !manager.is_awake(slow).await);
    let full = timeout(soon, manager.ensure(third)).await.unwrap();
    assert!(full.is_err(), "a starting computer counts");

    let stopping = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.stop_all().await }
    });
    timeout(soon, async {
        while manager.is_awake(quick).await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a running computer stops without waiting for one that starts");
    go.add_permits(1);
    timeout(soon, starting).await.unwrap().unwrap().unwrap();
    timeout(soon, stopping).await.unwrap().unwrap();
    assert!(!manager.is_awake(slow).await, "stopped once it was up");
    assert!(manager.ensure(quick).await.is_err(), "nothing starts now");
}
