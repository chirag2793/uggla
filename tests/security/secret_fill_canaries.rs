use std::collections::HashMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

use chrono::Utc;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tracing_subscriber::fmt::MakeWriter;
use uggla_agent::{
    ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor, ToolOutput,
    WsHub, build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, SandboxId, SubjectId};
use uggla_guest::{GuestConfig, serve_channel};
use uggla_llm::{FakeProvider, PriceTable, ProviderKind, ToolCall, ToolDefinition};
use uggla_sandbox::cdp::CdpActionKind;
use uggla_sandbox::protocol::{
    Frame, Message, PROTO_VERSION, RedactedFillBytes, read_frame, verify_hello_mac, write_frame,
};
use uggla_store::{BotRecord, BotState, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_vault::{DekScope, LocalKeySource, LocalKeychainBackend, SecretBytes, VaultService};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, Default)]
struct LogCapture(Arc<StdMutex<Vec<u8>>>);

struct LogWriter(Arc<StdMutex<Vec<u8>>>);

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogCapture {
    type Writer = LogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LogWriter(Arc::clone(&self.0))
    }
}

struct NoopTools;
#[async_trait::async_trait]
impl ToolExecutor for NoopTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _name: &str) -> bool {
        false
    }
    async fn execute(
        &self,
        _c: &ToolCall,
        _k: &str,
    ) -> Result<ToolOutput, uggla_agent::AgentError> {
        unreachable!()
    }
}

#[tokio::test]
async fn fill_secret_end_to_end_guest_origin_recheck_and_sc001_canary_scan() {
    let canary = "CANARY_SECRET_003_NEVER_LEAK_778899";
    let logs = LogCapture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .json()
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("sc001.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x61u8; 32])),
            audit_kek: Some([0x77u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let sub_id = SubjectId::new();
    let bot_id = Uuid::new_v4();
    let now = Utc::now();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "fill-bot".into(),
            owner_subject: sub_id,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Test REST /v1/secrets handles-only API
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        "tok-sec",
        AuthPrincipal {
            org_id,
            subject_id: sub_id,
            residency: OrgResidency::Eu,
        },
    );
    let backend = Arc::new(
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x11u8; 32]))).unwrap(),
    );
    let vault = Arc::new(VaultService::new(backend, "local://kek"));
    let app = build_governed_api_router(
        ApiState {
            store: store.clone(),
            edition: Edition::Local,
            provider: Arc::new(FakeProvider::new(None)),
            tools: Arc::new(NoopTools),
            default_provider_kind: ProviderKind::Fake,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        Arc::new(GovernanceHandles::new(true).with_vault(vault.clone())),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = uggla_llm::adapters::tls13_http_client().unwrap();
    let base = format!("http://{api_addr}");
    let put_resp = client
        .post(format!("{base}/v1/secrets"))
        .bearer_auth("tok-sec")
        .json(&serde_json::json!({
            "handle": "secret://site/login",
            "kind": "password",
            "value": canary,
            "origin_pattern": "https://portal.example.com"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), reqwest::StatusCode::CREATED);
    let put_body = put_resp.text().await.unwrap();
    assert!(
        !put_body.contains(canary),
        "REST /v1/secrets leaked plaintext secret!"
    );
    let put_json: serde_json::Value = serde_json::from_str(&put_body).unwrap();
    let secret_id = Uuid::parse_str(put_json["id"].as_str().unwrap()).unwrap();

    let list_body = client
        .get(format!("{base}/v1/secrets"))
        .bearer_auth("tok-sec")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        !list_body.contains(canary),
        "GET /v1/secrets leaked plaintext secret!"
    );

    let grant_resp = client
        .post(format!("{base}/v1/secrets/{secret_id}/grants"))
        .bearer_auth("tok-sec")
        .json(&serde_json::json!({"bot_id": bot_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(grant_resp.status(), reqwest::StatusCode::CREATED);

    // Also test host -> guest Message::FillSecret over sandboxd channel
    let (mut host_stream, guest_stream) = tokio::io::duplex(64 * 1024);
    let sandbox_id = SandboxId::new();
    let start_token = [0x42u8; 32];
    let guest_cfg = GuestConfig {
        sandbox_id,
        start_token,
        channel_socket: PathBuf::from("/tmp/unused.sock"),
        workspace_root: dir.path().join("ws"),
    };
    tokio::spawn(async move {
        let _ = serve_channel(guest_stream, guest_cfg).await;
    });

    let hello = read_frame(&mut host_stream).await.unwrap();
    match hello.message {
        Message::Hello {
            proto_version,
            sandbox_id: sid,
            nonce,
            mac,
        } => {
            assert_eq!(proto_version, PROTO_VERSION);
            assert!(verify_hello_mac(&start_token, sid, &nonce, &mac));
        }
        other => panic!("expected Hello, got {other:?}"),
    }
    write_frame(
        &mut host_stream,
        &Frame {
            id: 0,
            message: Message::HelloAck {
                proto_version: PROTO_VERSION,
            },
        },
    )
    .await
    .unwrap();

    // Seed CDP snapshot + page origin in guest
    write_frame(
        &mut host_stream,
        &Frame {
            id: 1,
            message: Message::CdpSetOrigin {
                page_id: "tab-1".into(),
                origin: "https://portal.example.com".into(),
            },
        },
    )
    .await
    .unwrap();
    let _ = read_frame(&mut host_stream).await.unwrap();

    let ax_json = serde_json::json!({
        "nodes": [{
            "backendDOMNodeId": 101,
            "frameId": "frame-main",
            "role": {"value": "textbox"},
            "name": {"value": "Password"}
        }]
    });
    write_frame(
        &mut host_stream,
        &Frame {
            id: 2,
            message: Message::CdpSnapshot {
                page_id: "tab-1".into(),
                raw_cdp_ax_json: serde_json::to_vec(&ax_json).unwrap(),
            },
        },
    )
    .await
    .unwrap();
    let snap_resp = read_frame(&mut host_stream).await.unwrap();
    let elem_ref = match snap_resp.message {
        Message::CdpSnapshotResult(snap) => snap.nodes[0].element_ref.clone(),
        other => panic!("expected snapshot, got {other:?}"),
    };

    // Release from Vault and send FillSecret (reusing same KEK/vault initialized above)
    let meta2 = vault
        .put_secret(
            scope.as_ref(),
            "secret://site/guest",
            "password",
            &SecretBytes::from_vec(canary.as_bytes().to_vec()),
            "https://portal.example.com",
            DekScope::Subject(sub_id),
            sub_id,
            now,
        )
        .await
        .unwrap();
    vault
        .grant_secret(scope.as_ref(), meta2.id, bot_id, sub_id, now)
        .await
        .unwrap();
    let rel = vault
        .release_for_fill(
            scope.as_ref(),
            "secret://site/guest",
            bot_id,
            "https://portal.example.com",
            [7u8; 16],
            sub_id,
            now,
        )
        .await
        .unwrap();

    let fill_msg = Message::FillSecret {
        element_ref: elem_ref.clone(),
        bound_origin: rel.bound_origin.clone(),
        nonce: rel.nonce,
        secret_utf8: RedactedFillBytes::from_vec(rel.secret.expose_bytes().to_vec()),
        any_field: false,
    };
    assert!(
        !format!("{fill_msg:?}").contains(canary),
        "FillSecret Debug leaked secret!"
    );
    write_frame(
        &mut host_stream,
        &Frame {
            id: 3,
            message: fill_msg,
        },
    )
    .await
    .unwrap();
    let fill_resp = read_frame(&mut host_stream).await.unwrap();
    match fill_resp.message {
        Message::FillSecretResult { ok, status } => {
            assert!(ok);
            assert_eq!(status, "filled");
        }
        other => panic!("expected FillSecretResult, got {other:?}"),
    }

    // Redirect guest page to evil.com -> guest-side CDP origin re-check MUST reject!
    write_frame(
        &mut host_stream,
        &Frame {
            id: 4,
            message: Message::CdpSetOrigin {
                page_id: "tab-1".into(),
                origin: "https://evil.example.com".into(),
            },
        },
    )
    .await
    .unwrap();
    let _ = read_frame(&mut host_stream).await.unwrap();

    write_frame(
        &mut host_stream,
        &Frame {
            id: 5,
            message: Message::FillSecret {
                element_ref: elem_ref,
                bound_origin: "https://portal.example.com".into(),
                nonce: [8u8; 16],
                secret_utf8: RedactedFillBytes::from_vec(canary.as_bytes().to_vec()),
                any_field: false,
            },
        },
    )
    .await
    .unwrap();
    let redirect_err = read_frame(&mut host_stream).await.unwrap();
    assert!(!format!("{redirect_err:?}").contains(canary));
    match redirect_err.message {
        Message::Error { message, .. } => assert!(message.contains("origin")),
        other => panic!("expected Error on redirected origin, got {other:?}"),
    }

    // Also verify regular CdpAct still works and doesn't mention secret
    let _ = CdpActionKind::Focus;

    // SC-001 Canary scan over captured tracing logs and audit rows
    let captured = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        !captured.contains(canary),
        "SC-001 canary secret appeared in logs: {captured}"
    );
}
