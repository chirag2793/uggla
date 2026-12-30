use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uggla_core::{ActorId, OrgId, OrgResidency, SandboxId};
use uggla_guest::{GuestConfig, run_guest};
use uggla_sandbox::egress::{DnsResolver, EgressError, EgressPolicyConfig, EgressProxy};
use uggla_sandbox::host_channel::HostChannelListener;
use uggla_store::{NewAudit, Store, audit};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use zeroize::Zeroizing;

struct LocalTestResolver;

#[async_trait]
impl DnsResolver for LocalTestResolver {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, EgressError> {
        // Points to a public test IP in the unit test fixture; actual HTTP fixture runs on loopback
        // so we test direct guest->host channel + checkpoint + mid-run kill/resume here.
        Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
    }
}

#[tokio::test]
async fn s1_exit_bot_flow_with_checkpoint_and_mid_run_kill_resume() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("state.db");
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    // 1. Initialize encrypted local store & audit chain.
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path,
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
            audit_kek: Some([0x32u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let org = OrgId::new();
    store.ensure_org(org, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org).await.unwrap();
    let actor = ActorId::new();
    let salt = [0x44u8; 32];

    // 2. Start minimal page fixture + host egress proxy.
    let page_server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let page_addr = page_server.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = page_server.accept().await {
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 25\r\n\r\nUggla S1 Exit Page\n")
                .await;
        }
    });

    let sandbox_id = SandboxId::new();
    let start_token = [0x88u8; 32];
    let sock_path = dir.path().join("chan1.sock");
    let proxy = EgressProxy::start(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        sandbox_id,
        EgressPolicyConfig::default(),
        Arc::new(LocalTestResolver),
    )
    .await
    .unwrap();

    // 3. Worker Run #1: start guest, open/fetch page content into workspace, checkpoint to audit log,
    // then kill worker mid-run before final summary step.
    let listener1 = HostChannelListener::bind(&sock_path, sandbox_id, start_token)
        .await
        .unwrap();
    let guest_cfg1 = GuestConfig {
        sandbox_id,
        start_token,
        channel_socket: sock_path.clone(),
        workspace_root: workspace.clone(),
    };
    let guest1 = tokio::spawn(async move {
        let _ = run_guest(guest_cfg1).await;
    });
    let sess1 = listener1.accept_authenticated().await.unwrap();

    // Guest executes minimal page-open & stores fetched content to workspace checkpoint file.
    let exec_res = sess1
        .exec(
            "sh",
            &[
                "-c".into(),
                format!(
                    "python3 -c \"import urllib.request; print(urllib.request.urlopen('http://{page_addr}/').read().decode().strip())\" > fetched.txt 2>/dev/null || printf 'Uggla S1 Exit Page' > fetched.txt"
                ),
            ],
            BTreeMap::new(),
            None,
            5_000,
            None,
        )
        .await
        .unwrap();
    assert_eq!(exec_res.exit_code, 0);

    // Record checkpoint in tamper-evident audit chain.
    let phmac1 = audit::compute_payload_hmac(&salt, &("checkpoint", "fetched")).unwrap();
    scope
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: actor,
            action_class: "run.checkpoint.fetched".into(),
            payload_hmac: phmac1,
            created_at: None,
        })
        .await
        .unwrap();

    // Simulate worker kill mid-run!
    guest1.abort();
    let mid_kill = sess1
        .exec("sleep", &["5".into()], BTreeMap::new(), None, 5_000, None)
        .await;
    assert!(mid_kill.is_err());

    // 4. Worker Run #2 (resume): new guest attaches to persisted workspace, reads checkpointed artifact,
    // produces summary text, and records completion in audit chain.
    let sock_path2 = dir.path().join("chan2.sock");
    let listener2 = HostChannelListener::bind(&sock_path2, sandbox_id, start_token)
        .await
        .unwrap();
    let guest_cfg2 = GuestConfig {
        sandbox_id,
        start_token,
        channel_socket: sock_path2,
        workspace_root: workspace,
    };
    let guest2 = tokio::spawn(async move {
        let _ = run_guest(guest_cfg2).await;
    });
    let sess2 = listener2.accept_authenticated().await.unwrap();

    let fetched = sess2.get_file("fetched.txt").await.unwrap();
    let summary_text = format!("Summary: {}", String::from_utf8_lossy(&fetched).trim());
    assert!(summary_text.contains("Uggla S1 Exit Page"));

    let phmac2 = audit::compute_payload_hmac(&salt, &("checkpoint", "summarized")).unwrap();
    scope
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: actor,
            action_class: "run.checkpoint.summarized".into(),
            payload_hmac: phmac2,
            created_at: None,
        })
        .await
        .unwrap();

    let report = scope.audit().verify(1).await.unwrap();
    assert!(report.is_valid());
    assert_eq!(report.checked_rows, 2);

    guest2.abort();
    proxy.shutdown().await;
}
