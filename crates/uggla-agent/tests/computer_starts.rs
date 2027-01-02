//! Starting bot computers: a slow start holds up only its own bot, still counts towards the
//! limit, and is stopped with the rest when the server stops. The folders a start makes on the
//! host get their modes, and nothing outside them changes.
#![cfg(unix)]

mod support;

use std::collections::HashMap;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use support::OwnDisk;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use uggla_agent::sandbox::SandboxManager;
use uggla_core::SandboxId;
use uggla_store::Store;
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

async fn store_in(dir: &Path) -> SqliteStore {
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.join("s.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
        audit_kek: Some([0x32u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    store
}

/// One bot whose files are folders on the host, as they are with containers.
struct OnHost {
    dir: tempfile::TempDir,
    manager: Arc<SandboxManager>,
    bot: Uuid,
}

impl OnHost {
    /// `workspaces` is the folder with every bot's files, inside the test's own folder.
    async fn new(workspaces: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let sockets = dir.path().join("s");
        std::fs::create_dir(&sockets).unwrap();
        std::fs::create_dir(dir.path().join("disk")).unwrap();
        symlink("disk", dir.path().join("linked")).unwrap();
        let root = dir.path().join(workspaces);
        let driver = OwnDisk {
            root: root.clone(),
            sockets,
            on_host: true,
            ..OwnDisk::default()
        };
        let manager = SandboxManager::new_with_driver(driver, root, dir.path().join("c"), 2, 900);
        let bot = Uuid::new_v4();
        let store = store_in(dir.path()).await;
        let scope = store.local_scope().await.unwrap();
        manager.prepare(&*scope, bot).await.unwrap();
        Self { dir, manager, bot }
    }

    async fn start(&self) {
        self.manager.ensure(self.bot).await.unwrap();
    }

    /// Starts the computer, stops it and leaves no `.tmp`, for a test to put something there.
    async fn stopped_without_tmp(&self) -> PathBuf {
        self.start().await;
        self.stop().await;
        let tmp = self.workspace().join(".tmp");
        std::fs::remove_dir(&tmp).unwrap();
        tmp
    }

    async fn stop(&self) {
        let id = SandboxId::from_uuid(self.bot);
        self.manager.driver().remove_stale(id).await;
        assert!(!self.manager.is_awake(self.bot).await);
    }

    fn workspace(&self) -> PathBuf {
        self.manager.workspace_dir_for(self.bot)
    }

    /// A folder only the server's user can open, with a file in it, that is no bot's.
    fn outside(&self) -> PathBuf {
        let outside = self.dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("kept"), "as it was").unwrap();
        set_mode(&outside, 0o700);
        outside
    }
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The mode of a real folder at `path`.
fn folder_mode(path: &Path) -> u32 {
    let found = std::fs::symlink_metadata(path).unwrap();
    assert!(found.is_dir(), "{} is not a folder", path.display());
    found.permissions().mode() & 0o7777
}

fn assert_untouched(outside: &Path) {
    assert_eq!(folder_mode(outside), 0o700);
    let names: Vec<_> = std::fs::read_dir(outside)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["kept"]);
    let text = std::fs::read_to_string(outside.join("kept")).unwrap();
    assert_eq!(text, "as it was");
}

#[tokio::test]
async fn a_first_start_and_a_restart_give_the_folders_their_modes() {
    // The second time, the folder with every bot's files is behind a link of the operator's.
    for workspaces in ["w", "linked/w"] {
        let host = OnHost::new(workspaces).await;
        let (ws, tmp) = (host.workspace(), host.workspace().join(".tmp"));
        let channel = host.manager.channel_dir_for(host.bot);
        let modes = || [&channel, &ws, &tmp].map(|p| folder_mode(p));
        host.start().await;
        assert_eq!(modes(), [0o700, 0o777, 0o777]);

        host.stop().await;
        std::fs::write(tmp.join("build.o"), "x").unwrap();
        std::fs::write(ws.join("notes.md"), "x").unwrap();
        // 0 keeps even the owner from opening the folder.
        for (path, mode) in [(&channel, 0o755), (&tmp, 0), (&ws, 0o700)] {
            set_mode(path, mode);
        }
        host.start().await;
        assert_eq!(modes(), [0o700, 0o777, 0o777]);
        assert!(tmp.join("build.o").exists() && ws.join("notes.md").exists());

        host.stop().await;
        set_mode(&ws, 0);
        host.start().await;
        assert_eq!(modes(), [0o700, 0o777, 0o777]);
    }
}

#[tokio::test]
async fn a_link_in_place_of_the_temporary_folder_is_replaced_and_not_followed() {
    let host = OnHost::new("w").await;
    let tmp = host.stopped_without_tmp().await;
    let outside = host.outside();
    symlink(&outside, &tmp).unwrap();
    host.start().await;
    assert_untouched(&outside);
    assert_eq!(folder_mode(&tmp), 0o777);
}

#[tokio::test]
async fn a_link_to_nothing_creates_nothing_at_its_target() {
    let host = OnHost::new("w").await;
    let tmp = host.stopped_without_tmp().await;
    let nowhere = host.dir.path().join("nowhere");
    symlink(&nowhere, &tmp).unwrap();
    host.start().await;
    assert!(std::fs::symlink_metadata(&nowhere).is_err());
    assert_eq!(folder_mode(&tmp), 0o777);
}

#[tokio::test]
async fn a_file_in_place_of_the_temporary_folder_does_not_keep_the_computer_off() {
    let host = OnHost::new("w").await;
    let tmp = host.stopped_without_tmp().await;
    std::fs::write(&tmp, "in the way").unwrap();
    host.start().await;
    assert_eq!(folder_mode(&tmp), 0o777);
}

#[tokio::test]
async fn a_start_makes_the_folders_again_after_a_clean_up_took_them() {
    for workspaces in ["w", "linked/w"] {
        let host = OnHost::new(workspaces).await;
        host.start().await;
        host.stop().await;
        let (ws, channel) = (host.workspace(), host.manager.channel_dir_for(host.bot));
        for one in [&ws, &channel] {
            std::fs::remove_dir_all(one.parent().unwrap()).unwrap();
        }
        host.start().await;
        assert_eq!(folder_mode(ws.parent().unwrap()), 0o700);
        assert_eq!(folder_mode(channel.parent().unwrap()), 0o700);
        assert_eq!([&ws, &channel].map(|p| folder_mode(p)), [0o777, 0o700]);
    }
}

#[tokio::test]
async fn a_bot_folder_that_is_a_link_is_refused() {
    let host = OnHost::new("w").await;
    let outside = host.outside();
    symlink(&outside, host.workspace()).unwrap();
    let err = host.manager.ensure(host.bot).await.unwrap_err().to_string();
    assert!(err.contains("is a link"), "{err}");
    assert_untouched(&outside);
}

#[tokio::test]
async fn a_slow_start_holds_up_only_its_own_bot() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path()).await;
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
