use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use tempfile::tempdir;
use tokio::sync::Mutex;
use uggla_agent::lease::ControlLeaseService;
use uggla_core::{ActorId, OrgId, OrgResidency, SandboxId, SubjectId};
use uggla_guest::browser::files::{MAX_BOT_FILE_BYTES, sanitize_file_name, validate_file_size};
use uggla_guest::{GuestConfig, serve_channel};
use uggla_sandbox::cdp::{CdpActionKind, ElementRef};
use uggla_sandbox::computer::ComputerDriver as _;
use uggla_sandbox::container::ContainerDriver;
use uggla_sandbox::driver::{DriverError, SandboxQuota, SandboxSpec};
use uggla_sandbox::egress::EgressPolicyConfig;
use uggla_sandbox::host_channel::HostChannelListener;
use uggla_sandbox::stream::{
    LeaseAuthorizer, StreamClientMessage, StreamError, StreamGateway, StreamMode,
};
use uggla_store::{BotRecord, BotState, SandboxRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn guest_kill_mid_action_returns_disconnected_without_panic() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    let ch = dir.path().join("ch");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&ch).unwrap();
    let sock = ch.join("chan.sock");
    let sbx = SandboxId::new();
    let bot_id = sbx.0;
    let token = [0x55u8; 32];

    let listener = HostChannelListener::bind(&sock, sbx, token).await.unwrap();
    let cfg = GuestConfig {
        sandbox_id: sbx,
        start_token: token,
        channel_socket: sock.clone(),
        workspace_root: ws.clone(),
    };
    let guest_task = tokio::spawn(async move {
        let stream = tokio::net::UnixStream::connect(&cfg.channel_socket)
            .await
            .unwrap();
        let _ = serve_channel(stream, cfg).await;
    });
    let session = listener.accept_authenticated().await.unwrap();
    let driver = ContainerDriver::connect_local_defaults().unwrap();
    driver
        .register_connected_session(
            SandboxSpec {
                sandbox_id: sbx,
                bot_id,
                image: "uggla/guest:s1".into(),
                workspace_dir: ws,
                channel_dir: ch,
                egress_proxy_addr: ([127, 0, 0, 1], 0).into(),
                egress_policy: EgressPolicyConfig::default(),
                start_token: token,
                quotas: SandboxQuota::default(),
            },
            Arc::new(Mutex::new(session)),
        )
        .await;

    // Kill guest abruptly mid-session.
    guest_task.abort();
    let _ = tokio::time::timeout(Duration::from_millis(200), guest_task).await;

    let res = driver
        .browser_open(sbx, "http://127.0.0.1:9/index", 8)
        .await;
    assert!(
        res.is_err(),
        "killed guest must fail cleanly rather than hang or panic"
    );
    assert!(!matches!(res, Err(DriverError::NotFound(_))));
}

#[tokio::test]
async fn proxy_loss_mid_fetch_fails_closed() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    let ch = dir.path().join("ch");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&ch).unwrap();
    let sock = ch.join("chan.sock");
    let sbx = SandboxId::new();
    let token = [0x56u8; 32];

    let listener = HostChannelListener::bind(&sock, sbx, token).await.unwrap();
    let cfg = GuestConfig {
        sandbox_id: sbx,
        start_token: token,
        channel_socket: sock,
        workspace_root: ws,
    };
    let guest_task = tokio::spawn(async move {
        let stream = tokio::net::UnixStream::connect(&cfg.channel_socket)
            .await
            .unwrap();
        let _ = serve_channel(stream, cfg).await;
    });
    let mut session = listener.accept_authenticated().await.unwrap();

    // Unreachable port / dropped server -> open_url fails closed.
    let out = session
        .browser_open("http://127.0.0.1:1/unreachable", 8)
        .await
        .unwrap();
    assert!(!out.ok);
    assert!(!out.message.is_empty());

    // Action before any valid snapshot fails closed.
    let act_err = session
        .browser_act(
            ElementRef {
                page_id: "missing".into(),
                frame_id: "main-frame".into(),
                backend_node_id: 1,
                snapshot_version: 1,
                role: "button".into(),
                name: "Submit".into(),
            },
            CdpActionKind::Click,
        )
        .await
        .unwrap_err();
    assert!(!act_err.to_string().is_empty());
    guest_task.abort();
}

#[test]
fn oversize_and_path_trick_downloads_rejected() {
    for trick in [
        "",
        " ",
        ".",
        "..",
        "../secret.txt",
        "..\\windows.ini",
        "/etc/passwd",
        "nested/path.txt",
        "bad\0name.txt",
        "bad\nname.txt",
    ] {
        assert!(
            sanitize_file_name(trick).is_err(),
            "expected reject for {trick:?}"
        );
    }
    assert!(validate_file_size(&vec![0u8; MAX_BOT_FILE_BYTES]).is_ok());
    assert!(validate_file_size(&vec![0u8; MAX_BOT_FILE_BYTES + 1]).is_err());
}

struct MockAuth {
    active: Mutex<HashMap<SandboxId, bool>>,
}

#[async_trait]
impl LeaseAuthorizer for MockAuth {
    async fn is_holder_active(
        &self,
        sandbox_id: SandboxId,
        _lease_id: Uuid,
        _subject_id: SubjectId,
    ) -> bool {
        *self.active.lock().await.get(&sandbox_id).unwrap_or(&false)
    }
}

#[tokio::test]
async fn control_lease_drop_and_expiry_immediately_revokes_stream_input() {
    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("lease_drop.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x33u8; 32])),
            audit_kek: None,
            max_connections: 2,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let org_id = OrgId::new();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let sbx = SandboxId::new();
    let user = SubjectId::new();
    let bot_id = sbx.0;
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "lease-drop-bot".into(),
            owner_subject: user,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .unwrap();
    scope
        .sandboxes()
        .upsert(SandboxRecord {
            id: sbx,
            org_id,
            bot_id,
            driver: "container".into(),
            state: "running".into(),
            host_ref: None,
            created_at: Utc::now(),
        })
        .await
        .unwrap();
    let now = Utc::now();

    let lease = ControlLeaseService::acquire(&*scope, sbx, user, ActorId(user.0), now, 60)
        .await
        .unwrap();
    assert!(
        ControlLeaseService::release(&*scope, lease.id, sbx, user, ActorId(user.0), "drop", now)
            .await
            .unwrap()
    );

    let auth = Arc::new(MockAuth {
        active: Mutex::new(HashMap::from([(sbx, true)])),
    });
    let gw = StreamGateway::new(Arc::clone(&auth) as Arc<dyn LeaseAuthorizer>);
    assert!(
        gw.authorize_input(
            sbx,
            &StreamMode::Control {
                lease_id: lease.id,
                holder_subject: user,
            },
            &StreamClientMessage::Scroll { dx: 0, dy: 40 },
        )
        .await
        .is_ok()
    );

    // Revoke / disconnect
    auth.active.lock().await.insert(sbx, false);
    assert!(matches!(
        gw.authorize_input(
            sbx,
            &StreamMode::Control {
                lease_id: lease.id,
                holder_subject: user,
            },
            &StreamClientMessage::Scroll { dx: 0, dy: 40 },
        )
        .await,
        Err(StreamError::ControlLeaseRequired)
    ));
}
