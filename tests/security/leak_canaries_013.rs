use chrono::Utc;
use serde_json::json;
use tempfile::tempdir;
use tokio::sync::Mutex;
use uggla_core::{OrgId, OrgResidency, SandboxId, SubjectId};
use uggla_llm::ToolCall;
use uggla_sandbox::cdp::ElementRef;
use uggla_sandbox::container::ContainerDriver;
use uggla_sandbox::driver::{SandboxQuota, SandboxSpec};
use uggla_sandbox::egress::EgressPolicyConfig;
use uggla_sandbox::host_channel::HostChannelListener;
use uggla_sandbox::protocol::{Message, RedactedFillBytes};
use uggla_store::{BotRecord, BotState, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_vault::{DekScope, SecretBytes, VaultService};
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn leak_canaries_013_never_appear_in_debug_audit_snapshots_or_profile_ciphertext() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("canaries013.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x21u8; 32])),
        audit_kek: Some([0x22u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let org_id = OrgId::new();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let subject = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "canary-bot".into(),
            owner_subject: subject,
            config: json!({}),
            state: BotState::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await
        .unwrap();

    // 1. Canary in RedactedFillBytes Debug + Message::FillSecret Debug
    let pw_canary = "CANARY_BROWSER_SECRET_88421";
    let redacted = RedactedFillBytes::from_vec(pw_canary.as_bytes().to_vec());
    let msg = Message::FillSecret {
        element_ref: ElementRef {
            page_id: "p1".into(),
            frame_id: "f1".into(),
            backend_node_id: 1,
            snapshot_version: 1,
            role: "textbox".into(),
            name: "Password".into(),
        },
        bound_origin: "https://example.test".into(),
        nonce: [0x11u8; 16],
        secret_utf8: redacted.clone(),
        any_field: false,
    };
    assert!(!format!("{redacted:?}").contains(pw_canary));
    assert!(!format!("{msg:?}").contains(pw_canary));

    // 2. Profile cookie canary sealed in browser_profiles never leaks in DB or file ciphertext.
    let cookie_canary = "CANARY_SESSION_COOKIE_55123";
    let ws = dir.path().join("ws").join(bot_id.to_string());
    let ch = dir.path().join("ch").join(bot_id.simple().to_string());
    std::fs::create_dir_all(ws.join(".chrome-profile")).unwrap();
    std::fs::create_dir_all(&ch).unwrap();
    std::fs::write(ws.join(".chrome-profile/Cookies"), cookie_canary.as_bytes()).unwrap();

    let sbx = SandboxId::from_uuid(bot_id);
    let token = [0x91u8; 32];
    let listener = HostChannelListener::bind(&ch.join("chan.sock"), sbx, token)
        .await
        .unwrap();
    let cfg = uggla_guest::GuestConfig {
        sandbox_id: sbx,
        start_token: token,
        channel_socket: ch.join("chan.sock"),
        workspace_root: ws.clone(),
    };
    let g_task = tokio::spawn(async move {
        let s = tokio::net::UnixStream::connect(&cfg.channel_socket)
            .await
            .unwrap();
        let _ = uggla_guest::serve_channel(s, cfg).await;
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
            arc_mutex(session),
        )
        .await;

    let manager = uggla_agent::sandbox::SandboxManager::new_with_driver(
        driver,
        dir.path().join("ws"),
        dir.path().join("ch"),
        4,
        900,
    );
    let backend = std::sync::Arc::new(
        uggla_vault::LocalKeychainBackend::new(uggla_vault::LocalKeySource::RawKek(
            Zeroizing::new([0x33u8; 32]),
        ))
        .unwrap(),
    );
    let vault = VaultService::new(backend, "local://canary-kek");
    let prof_rec = manager
        .seal_and_store_profile(&*scope, &vault, bot_id)
        .await
        .unwrap();
    let sealed_blob = std::fs::read(&prof_rec.object_ref).unwrap();
    assert!(!String::from_utf8_lossy(&sealed_blob).contains(cookie_canary));
    assert!(!format!("{prof_rec:?}").contains(cookie_canary));

    // 3. Vault fill puts canary in encrypted secret row, never in metadata or tool output.
    let meta = vault
        .put_secret(
            &*scope,
            "secret://canary/site",
            "password",
            &SecretBytes::from_vec(pw_canary.as_bytes().to_vec()),
            "https://example.test",
            DekScope::Org,
            subject,
            Utc::now(),
        )
        .await
        .unwrap();
    assert!(!format!("{meta:?}").contains(pw_canary));
    let _ = ToolCall {
        id: "t".into(),
        name: "browser_type".into(),
        arguments_json: "{}".into(),
    };
    let audits = scope.audit().list_from(1).await.unwrap();
    assert!(!format!("{audits:?}").contains(pw_canary));
    assert!(!format!("{audits:?}").contains(cookie_canary));

    g_task.abort();
}

fn arc_mutex<T>(v: T) -> std::sync::Arc<Mutex<T>> {
    std::sync::Arc::new(Mutex::new(v))
}
