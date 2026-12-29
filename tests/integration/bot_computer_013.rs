use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::Router;
use axum::extract::Query;
use axum::response::Html;
use axum::routing::get;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use uggla_agent::agent_loop::ToolExecutor;
use uggla_agent::api::GovernanceHandles;
use uggla_agent::sandbox::{SandboxManager, SandboxTools, VaultFillContext};
use uggla_agent::{ApiState, AuthPrincipal, StaticTokenVerifier, WsHub, build_governed_api_router};
use uggla_core::{
    OrgId, OrgResidency, ProviderZdrMetadata, Region, SandboxId, SubjectId, ZdrStatus,
};
use uggla_guest::browser::BrowserEngine;
use uggla_guest::browser::files::{MAX_BOT_FILE_BYTES, sanitize_file_name, validate_file_size};
use uggla_guest::desktop::{Desktop, DesktopCapture, DesktopFrames, RawScreen};
use uggla_guest::desktop_input::{DesktopInput, InputSink};
use uggla_guest::{GuestConfig, serve_channel_with_desktop};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderKind, TokenUsage,
};
use uggla_sandbox::cdp::ElementRef;
use uggla_sandbox::container::ContainerDriver;
use uggla_sandbox::driver::{SandboxQuota, SandboxSpec};
use uggla_sandbox::egress::EgressPolicyConfig;
use uggla_sandbox::host_channel::HostChannelListener;
use uggla_sandbox::stream::{
    ScreenFormat, ScreenFrame, ScreenSource, StreamClientMessage, StreamServerMessage,
};
use uggla_store::{
    BotEgressRuleRecord, BotFileDirection, BotRecord, BotState, ControlLeaseRecord,
    EgressRuleEffect, HelpRequestRecord, HelpRequestState, PolicyRuleRecord, RunRecord, RunState,
    SandboxRecord, SessionRecord, Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_vault::{DekScope, SecretBytes};
use uuid::Uuid;
use zeroize::Zeroizing;

/// The first textbox's element reference in a rendered snapshot: interactive elements are one
/// JSON element reference per line after the "Interactive elements" heading.
fn textbox_ref(summary: &str) -> ElementRef {
    summary
        .lines()
        .skip_while(|l| !l.starts_with("Interactive elements"))
        .filter(|l| l.starts_with('{'))
        .filter_map(|l| serde_json::from_str::<ElementRef>(l).ok())
        .find(|r| r.role == "textbox")
        .unwrap_or_else(|| panic!("no textbox in snapshot:\n{summary}"))
}

fn encode_b64(data: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[((n >> 18) & 0x3f) as usize] as char);
        out.push(TBL[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TBL[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TBL[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[allow(deprecated)]
fn init_crypto() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn zdr_eu() -> Option<ProviderZdrMetadata> {
    Some(ProviderZdrMetadata {
        region: Region::parse("eu-central-1"),
        zdr_status: ZdrStatus::PlatformManagedZdr,
    })
}

async fn setup_store(dir: &tempfile::TempDir, name: &str) -> (Arc<SqliteStore>, OrgId, Uuid) {
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join(format!("{name}.db")),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x41u8; 32])),
            audit_kek: Some([0x42u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let org_id = OrgId::new();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let now = Utc::now();
    let bot = BotRecord {
        id: Uuid::new_v4(),
        org_id,
        name: format!("computer-bot-{name}"),
        owner_subject: SubjectId::new(),
        config: json!({"model": "claude-sonnet-4-6", "system_prompt": "Test bot"}),
        state: BotState::Active,
        created_at: now,
        updated_at: now,
    };
    scope.bots().upsert(bot.clone()).await.unwrap();
    (store, org_id, bot.id)
}

/// A desktop the test switches on and off. Its pixels change on every capture so each frame is
/// new, the way a busy desktop looks to the viewer.
struct SwitchableDesktop {
    running: Arc<std::sync::atomic::AtomicBool>,
    tick: u8,
}

impl DesktopCapture for SwitchableDesktop {
    fn capture(&mut self) -> Result<Option<RawScreen>, String> {
        if !self.running.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(None);
        }
        self.tick = self.tick.wrapping_add(1);
        Ok(Some(RawScreen {
            width: 160,
            height: 100,
            bgrx: vec![self.tick; 160 * 100 * 4],
        }))
    }
}

/// A desktop's mouse and keyboard that only write down what they were asked to do, on a
/// 160x100 screen like [`SwitchableDesktop`]'s. Control is keycode 37, Shift 50, "a" 38.
struct RecordingInput(Arc<std::sync::Mutex<Vec<String>>>);

impl InputSink for RecordingInput {
    fn screen_size(&mut self) -> Result<(u16, u16), String> {
        Ok((160, 100))
    }
    fn motion(&mut self, x: u16, y: u16) -> Result<(), String> {
        self.0.lock().unwrap().push(format!("move {x},{y}"));
        Ok(())
    }
    fn button(&mut self, button: u8, pressed: bool) -> Result<(), String> {
        let what = if pressed { "down" } else { "up" };
        self.0
            .lock()
            .unwrap()
            .push(format!("button {button} {what}"));
        Ok(())
    }
    fn keycode_for(&mut self, keysym: u32) -> Result<Option<(u8, bool)>, String> {
        Ok(match keysym {
            0xffe3 => Some((37, false)),
            0xffe1 => Some((50, false)),
            0x61 => Some((38, false)),
            _ => None,
        })
    }
    fn bind_spare(&mut self, _keysym: u32) -> Result<u8, String> {
        Ok(200)
    }
    fn key(&mut self, keycode: u8, pressed: bool) -> Result<(), String> {
        let what = if pressed { "down" } else { "up" };
        self.0.lock().unwrap().push(format!("key {keycode} {what}"));
        Ok(())
    }
    fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }
}

async fn attach_guest_to_manager(
    dir: &tempfile::TempDir,
    bot_id: Uuid,
) -> (Arc<SandboxManager>, tokio::task::JoinHandle<()>) {
    attach_guest_with_desktop(dir, bot_id, Desktop::none()).await
}

async fn attach_guest_with_desktop(
    dir: &tempfile::TempDir,
    bot_id: Uuid,
    desktop: Desktop,
) -> (Arc<SandboxManager>, tokio::task::JoinHandle<()>) {
    let ws = dir.path().join("ws").join(bot_id.to_string());
    let ch = dir.path().join("ch").join(bot_id.simple().to_string());
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&ch).unwrap();
    let sock = ch.join("chan.sock");
    let sbx_id = SandboxId::from_uuid(bot_id);
    let token = [0x77u8; 32];

    let listener = HostChannelListener::bind(&sock, sbx_id, token)
        .await
        .unwrap();
    let cfg = GuestConfig {
        sandbox_id: sbx_id,
        start_token: token,
        channel_socket: sock,
        workspace_root: ws.clone(),
    };
    let guest_task = tokio::spawn(async move {
        let stream = tokio::net::UnixStream::connect(&cfg.channel_socket)
            .await
            .unwrap();
        let _ = serve_channel_with_desktop(stream, cfg, BrowserEngine::TestDouble, desktop).await;
    });
    let session = listener.accept_authenticated().await.unwrap();
    let driver = ContainerDriver::connect_local_defaults().unwrap();
    driver
        .register_connected_session(
            SandboxSpec {
                sandbox_id: sbx_id,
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
    let manager = SandboxManager::new_with_driver(
        driver,
        dir.path().join("ws"),
        dir.path().join("ch"),
        4,
        900,
    );
    (manager, guest_task)
}

type LiveSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The next binary screen frame on a Live View socket, skipping JSON messages.
async fn next_screen_frame(ws: &mut LiveSocket) -> ScreenFrame {
    loop {
        match tokio::time::timeout(StdDuration::from_secs(3), ws.next())
            .await
            .expect("no screen frame in time")
        {
            Some(Ok(WsMsg::Binary(raw))) => return ScreenFrame::decode(&raw).unwrap(),
            Some(Ok(_)) => continue,
            other => panic!("socket ended: {other:?}"),
        }
    }
}

async fn send_json(ws: &mut LiveSocket, msg: &StreamClientMessage) {
    ws.send(WsMsg::Text(serde_json::to_string(msg).unwrap().into()))
        .await
        .unwrap();
}

/// The reply to one piece of input: a frame or a Pong, never an error.
async fn assert_no_error_reply(ws: &mut LiveSocket) {
    match tokio::time::timeout(StdDuration::from_secs(3), ws.next())
        .await
        .expect("no reply in time")
    {
        Some(Ok(WsMsg::Binary(_))) => {}
        Some(Ok(WsMsg::Text(raw))) => {
            let parsed: StreamServerMessage = serde_json::from_str(&raw).unwrap();
            assert!(
                !matches!(parsed, StreamServerMessage::Error { .. }),
                "{parsed:?}"
            );
        }
        other => panic!("unexpected reply: {other:?}"),
    }
}

/// The next JSON message on a Live View socket, skipping screen frames.
async fn next_json(ws: &mut LiveSocket) -> StreamServerMessage {
    loop {
        match tokio::time::timeout(StdDuration::from_secs(3), ws.next())
            .await
            .expect("no message in time")
        {
            Some(Ok(WsMsg::Text(raw))) => return serde_json::from_str(&raw).unwrap(),
            Some(Ok(_)) => continue,
            other => panic!("socket ended: {other:?}"),
        }
    }
}

#[tokio::test]
async fn live_stream_gateway_and_zero_frame_persistence_013() {
    init_crypto();
    let dir = tempdir().unwrap();
    let (store, org_id, bot_id) = setup_store(&dir, "stream").await;
    let desktop_running = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let desktop_events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (manager, guest_task) = attach_guest_with_desktop(
        &dir,
        bot_id,
        Desktop::new(
            DesktopFrames::new(Box::new(SwitchableDesktop {
                running: Arc::clone(&desktop_running),
                tick: 0,
            })),
            DesktopInput::new(Box::new(RecordingInput(Arc::clone(&desktop_events)))),
        ),
    )
    .await;
    let take_events = || std::mem::take(&mut *desktop_events.lock().unwrap());
    let sbx_id = SandboxId::from_uuid(bot_id);

    let scope = store.scope(org_id).await.unwrap();
    scope
        .sandboxes()
        .upsert(SandboxRecord {
            id: sbx_id,
            org_id,
            bot_id,
            driver: "container".into(),
            state: "running".into(),
            host_ref: None,
            created_at: Utc::now(),
        })
        .await
        .unwrap();

    let token = "stream-token-013".to_string();
    let subject = SubjectId::new();
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        token.clone(),
        AuthPrincipal {
            org_id,
            subject_id: subject,
            residency: OrgResidency::Eu,
        },
    );
    // The same person's id in another organisation: a lease from this one must not let them in.
    let other_org_token = "stream-token-013-other-org".to_string();
    verifier.insert(
        other_org_token.clone(),
        AuthPrincipal {
            org_id: OrgId::new(),
            subject_id: subject,
            residency: OrgResidency::Eu,
        },
    );

    let provider = Arc::new(FakeProvider::new(zdr_eu()));
    let tools = Arc::new(SandboxTools::new(Arc::clone(&manager), bot_id));
    let gov = Arc::new(GovernanceHandles::new(true).with_sandboxes(Arc::clone(&manager)));
    let app = build_governed_api_router(
        ApiState {
            store: store.clone(),
            edition: uggla_core::Edition::Local,
            provider,
            tools,
            default_provider_kind: ProviderKind::Fake,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::new(64)),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        gov,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut req = format!("ws://{addr}/v1/sandboxes/{}/stream", sbx_id.0)
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    req.headers_mut()
        .insert("Origin", "http://127.0.0.1".parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();

    // A status line, then browser frames (no desktop yet), as binary messages labelled browser.
    let audits_before = scope.audit().list_from(1).await.unwrap().len();
    assert!(matches!(
        next_json(&mut ws).await,
        StreamServerMessage::StatusLine { .. }
    ));
    let first = next_screen_frame(&mut ws).await;
    assert_eq!(first.source, ScreenSource::Browser);
    assert_eq!(first.format, ScreenFormat::Png);
    assert!(first.image.starts_with(b"\x89PNG"));
    // Watching writes nothing: a few more capture ticks add no audit record.
    tokio::time::sleep(StdDuration::from_millis(800)).await;
    assert_eq!(
        scope.audit().list_from(1).await.unwrap().len(),
        audits_before,
        "viewing frames must not write audit records"
    );

    // Pointer / Key / Scroll blocked in view-only mode without ControlLease.
    for msg in [
        StreamClientMessage::Pointer {
            x: 10,
            y: 20,
            button: 1,
        },
        StreamClientMessage::Key {
            key: "SuperSecretKeystroke".into(),
            pressed: true,
        },
        StreamClientMessage::Scroll { dx: 0, dy: 120 },
    ] {
        ws.send(WsMsg::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
        let reply = loop {
            if let Some(Ok(WsMsg::Text(raw))) =
                tokio::time::timeout(StdDuration::from_secs(2), ws.next())
                    .await
                    .unwrap()
            {
                let parsed: StreamServerMessage = serde_json::from_str(&raw).unwrap();
                if matches!(parsed, StreamServerMessage::Error { .. }) {
                    break parsed;
                }
            }
        };
        assert!(matches!(reply, StreamServerMessage::Error { .. }));
    }

    // Acquire lease -> Pointer, Key, and Scroll succeed and emit ScreenPng.
    let http = Client::new();
    let lease: ControlLeaseRecord = http
        .post(format!("http://{addr}/v1/sandboxes/{}/lease", sbx_id.0))
        .bearer_auth(&token)
        .json(&json!({"ttl_secs": 120}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for msg in [
        StreamClientMessage::Pointer {
            x: 42,
            y: 84,
            button: 1,
        },
        StreamClientMessage::Key {
            key: "TypedCanary987".into(),
            pressed: true,
        },
        StreamClientMessage::Scroll { dx: 0, dy: 240 },
    ] {
        ws.send(WsMsg::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
        // Input reaches the browser and answers with a fresh browser frame (or a Pong).
        let reply = tokio::time::timeout(StdDuration::from_secs(2), ws.next())
            .await
            .unwrap();
        match reply {
            Some(Ok(WsMsg::Binary(raw))) => {
                assert_eq!(
                    ScreenFrame::decode(&raw).unwrap().source,
                    ScreenSource::Browser
                );
            }
            Some(Ok(WsMsg::Text(raw))) => {
                let parsed: StreamServerMessage = serde_json::from_str(&raw).unwrap();
                assert!(
                    !matches!(parsed, StreamServerMessage::Error { .. }),
                    "{parsed:?}"
                );
            }
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    // The bot starts its desktop: the same socket now shows it, labelled desktop, as JPEG.
    desktop_running.store(true, std::sync::atomic::Ordering::SeqCst);
    let desk = loop {
        let frame = next_screen_frame(&mut ws).await;
        if frame.source == ScreenSource::Desktop {
            break frame;
        }
    };
    assert_eq!(desk.format, ScreenFormat::Jpeg);
    assert_eq!((desk.width, desk.height), (160, 100));
    assert!(desk.image.starts_with(&[0xFF, 0xD8]));

    // Under the lease, input now reaches the desktop the person sees: a right-click (clamped
    // to the screen), Control held down, and a wheel click.
    take_events();
    for msg in [
        StreamClientMessage::Pointer {
            x: 5000,
            y: 30,
            button: 2,
        },
        StreamClientMessage::Key {
            key: "Control".into(),
            pressed: true,
        },
        StreamClientMessage::Scroll { dx: 0, dy: 100 },
    ] {
        send_json(&mut ws, &msg).await;
        assert_no_error_reply(&mut ws).await;
    }
    // The gateway applies input after replying, so wait (bounded) for the last event.
    let mut seen = Vec::new();
    for _ in 0..100 {
        seen.extend(take_events());
        if seen.len() >= 6 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        seen,
        [
            "move 159,30",
            "button 3 down",
            "button 3 up",
            "key 37 down",
            "button 5 down",
            "button 5 up",
        ]
    );

    // Another organisation cannot use this lease, even with the same person's id and the
    // lease id in hand: the lease is looked up in the caller's own organisation.
    let mut other_req = format!(
        "ws://{addr}/v1/sandboxes/{}/stream?mode=control&lease_id={}",
        sbx_id.0, lease.id
    )
    .into_client_request()
    .unwrap();
    other_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {other_org_token}").parse().unwrap(),
    );
    other_req
        .headers_mut()
        .insert("Origin", "http://127.0.0.1".parse().unwrap());
    if let Ok((mut other_ws, _)) = tokio_tungstenite::connect_async(other_req).await {
        send_json(
            &mut other_ws,
            &StreamClientMessage::Key {
                key: "a".into(),
                pressed: true,
            },
        )
        .await;
        assert!(matches!(
            next_json(&mut other_ws).await,
            StreamServerMessage::Error { .. }
        ));
        let _ = other_ws.close(None).await;
    }
    assert!(
        take_events().is_empty(),
        "another org's input reached the desktop"
    );

    // Hand back while Control is still down: the held key is let go of, so the bot does not
    // carry on with Control pressed.
    let rel = http
        .delete(format!(
            "http://{addr}/v1/sandboxes/{}/lease?lease_id={}",
            sbx_id.0, lease.id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert!(rel.status().is_success());
    let released = tokio::time::timeout(StdDuration::from_secs(4), async {
        loop {
            if desktop_events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == "key 37 up")
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        released.is_ok(),
        "held Control was not released at hand back"
    );
    take_events();

    // After hand back, view-only stays view-only on the desktop too.
    send_json(
        &mut ws,
        &StreamClientMessage::Pointer {
            x: 1,
            y: 1,
            button: 0,
        },
    )
    .await;
    assert!(matches!(
        next_json(&mut ws).await,
        StreamServerMessage::Error { .. }
    ));
    assert!(
        take_events().is_empty(),
        "view-only input reached the desktop"
    );

    // Take control again and hold Shift, then close the socket: Shift is let go of too.
    let lease: ControlLeaseRecord = http
        .post(format!("http://{addr}/v1/sandboxes/{}/lease", sbx_id.0))
        .bearer_auth(&token)
        .json(&json!({"ttl_secs": 120}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    send_json(
        &mut ws,
        &StreamClientMessage::Key {
            key: "Shift".into(),
            pressed: true,
        },
    )
    .await;
    assert_no_error_reply(&mut ws).await;
    let mut ctl_req = format!(
        "ws://{addr}/v1/sandboxes/{}/stream?mode=control&lease_id={}",
        sbx_id.0, lease.id
    )
    .into_client_request()
    .unwrap();
    ctl_req
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    ctl_req
        .headers_mut()
        .insert("Origin", "http://127.0.0.1".parse().unwrap());
    let (mut ctl_ws, _) = tokio_tungstenite::connect_async(ctl_req).await.unwrap();
    // Wait for the desktop frame, so input on this socket goes to the desktop.
    loop {
        if next_screen_frame(&mut ctl_ws).await.source == ScreenSource::Desktop {
            break;
        }
    }
    send_json(
        &mut ctl_ws,
        &StreamClientMessage::Key {
            key: "a".into(),
            pressed: true,
        },
    )
    .await;
    assert_no_error_reply(&mut ctl_ws).await;
    let _ = ctl_ws.close(None).await;
    drop(ctl_ws);
    let released = tokio::time::timeout(StdDuration::from_secs(4), async {
        loop {
            if desktop_events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == "key 38 up")
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        released.is_ok(),
        "keys were not released when the socket closed"
    );
    take_events();

    // The desktop stops: back to the browser.
    desktop_running.store(false, std::sync::atomic::Ordering::SeqCst);
    loop {
        if next_screen_frame(&mut ws).await.source == ScreenSource::Browser {
            break;
        }
    }

    // Release lease -> next Scroll rejected immediately.
    let rel = http
        .delete(format!(
            "http://{addr}/v1/sandboxes/{}/lease?lease_id={}",
            sbx_id.0, lease.id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert!(rel.status().is_success());

    ws.send(WsMsg::Text(
        serde_json::to_string(&StreamClientMessage::Scroll { dx: 0, dy: 50 })
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();
    let blocked = loop {
        if let Some(Ok(WsMsg::Text(raw))) =
            tokio::time::timeout(StdDuration::from_secs(2), ws.next())
                .await
                .unwrap()
        {
            let parsed: StreamServerMessage = serde_json::from_str(&raw).unwrap();
            if matches!(parsed, StreamServerMessage::Error { .. }) {
                break parsed;
            }
        }
    };
    assert!(matches!(blocked, StreamServerMessage::Error { .. }));

    // Audit records exist for stream input and ZERO typed characters are persisted in audit logs.
    let audits = scope.audit().list_from(1).await.unwrap();
    assert!(
        audits
            .iter()
            .any(|a| a.action_class == "stream.control.input")
    );
    let audit_dbg = format!("{audits:?}");
    assert!(!audit_dbg.contains("TypedCanary987"));
    assert!(!audit_dbg.contains("89PNG"));
    assert!(!audit_dbg.contains("USF1"));

    guest_task.abort();
}

#[tokio::test]
async fn ask_human_durable_pause_and_resume_013() {
    init_crypto();
    let dir = tempdir().unwrap();
    let (store, org_id, bot_id) = setup_store(&dir, "help").await;
    let (manager, guest_task) = attach_guest_to_manager(&dir, bot_id).await;
    let subject = SubjectId::new();

    // Allow `ask_human` in policy for this bot.
    store
        .scope(org_id)
        .await
        .unwrap()
        .policy_rules()
        .upsert(PolicyRuleRecord {
            id: Uuid::new_v4(),
            org_id,
            bot_id: Some(bot_id),
            tool_glob: "ask_human".into(),
            risk_class: "read".into(),
            origin_matcher: None,
            taint_condition: "any".into(),
            effect: "allow".into(),
            taint_safe: true,
            scope: "always".into(),
            expires_at: None,
            created_by: subject,
            version: 1,
        })
        .await
        .unwrap();

    let provider = Arc::new(FakeProvider::new(zdr_eu()));
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::ToolCallStart {
                    index: 0,
                    id: "call_help_1".into(),
                    name: "ask_human".into(),
                },
                Delta::ToolCallArgsDelta {
                    index: 0,
                    json_fragment: r#"{"reason":"sign_in"}"#.into(),
                },
                Delta::Usage(TokenUsage {
                    input_tokens: 10,
                    output_tokens: 10,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::ToolUse),
            ],
            per_delta_delay: StdDuration::ZERO,
        })
        .await;
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("Resumed after human sign-in.".into()),
                Delta::Usage(TokenUsage {
                    input_tokens: 10,
                    output_tokens: 10,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: StdDuration::ZERO,
        })
        .await;

    let token = "help-token-013".to_string();
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        token.clone(),
        AuthPrincipal {
            org_id,
            subject_id: subject,
            residency: OrgResidency::Eu,
        },
    );

    let tools = Arc::new(SandboxTools::new(Arc::clone(&manager), bot_id));
    let gov = Arc::new(GovernanceHandles::new(true).with_sandboxes(Arc::clone(&manager)));
    let app = build_governed_api_router(
        ApiState {
            store: store.clone(),
            edition: uggla_core::Edition::Local,
            provider,
            tools,
            default_provider_kind: ProviderKind::Fake,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::new(64)),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        gov,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let http = Client::new();
    let sess: SessionRecord = http
        .post(format!("http://{addr}/v1/bots/{bot_id}/sessions"))
        .bearer_auth(&token)
        .json(&json!({"title": "Help Flow"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let posted: Value = http
        .post(format!("http://{addr}/v1/sessions/{}/messages", sess.id))
        .bearer_auth(&token)
        .json(&json!({"content": "Log into dashboard", "model": "claude-sonnet-4-6"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run_id: Uuid = serde_json::from_value(posted["run_id"].clone()).unwrap();

    // Poll until NeedsAttention + Waiting help request.
    let mut paused = false;
    for _ in 0..40 {
        let r: RunRecord = http
            .get(format!("http://{addr}/v1/runs/{run_id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if r.state == RunState::NeedsAttention {
            paused = true;
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    }
    assert!(paused, "run did not pause to NeedsAttention on ask_human");

    let helps: Vec<HelpRequestRecord> = http
        .get(format!("http://{addr}/v1/runs/{run_id}/help"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(helps.len(), 1);
    assert_eq!(helps[0].state, HelpRequestState::Waiting);

    let resolved: HelpRequestRecord = http
        .post(format!("http://{addr}/v1/runs/{run_id}/help/resolve"))
        .bearer_auth(&token)
        .json(&json!({"help_request_id": helps[0].id, "accept": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resolved.state, HelpRequestState::Done);

    let mut completed = false;
    for _ in 0..40 {
        let r: RunRecord = http
            .get(format!("http://{addr}/v1/runs/{run_id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if r.state == RunState::Completed {
            completed = true;
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    }
    assert!(
        completed,
        "run did not resume and complete after help resolve"
    );

    let scope = store.scope(org_id).await.unwrap();
    let audits = scope.audit().list_from(1).await.unwrap();
    assert!(audits.iter().any(|a| a.action_class == "help.requested"));
    assert!(audits.iter().any(|a| a.action_class == "help.resolved"));
    guest_task.abort();
}

#[tokio::test]
async fn per_bot_encrypted_profile_files_and_egress_lifecycle_013() {
    init_crypto();
    let dir = tempdir().unwrap();
    let (store, org_id, bot_id) = setup_store(&dir, "lifecycle").await;
    let (manager, guest_task) = attach_guest_to_manager(&dir, bot_id).await;
    let gov = Arc::new(GovernanceHandles::new(true).with_sandboxes(Arc::clone(&manager)));

    let token = "life-token-013".to_string();
    let subject = SubjectId::new();
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        token.clone(),
        AuthPrincipal {
            org_id,
            subject_id: subject,
            residency: OrgResidency::Eu,
        },
    );
    let app = build_governed_api_router(
        ApiState {
            store: store.clone(),
            edition: uggla_core::Edition::Local,
            provider: Arc::new(FakeProvider::new(zdr_eu())),
            tools: Arc::new(SandboxTools::new(Arc::clone(&manager), bot_id)),
            default_provider_kind: ProviderKind::Fake,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::new(64)),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        Arc::clone(&gov),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Write dummy profile state inside workspace and seal with per-bot DEK.
    let prof_dir = manager.workspace_dir_for(bot_id).join(".chrome-profile");
    std::fs::create_dir_all(&prof_dir).unwrap();
    std::fs::write(prof_dir.join("cookies.txt"), b"session-cookie-canary-777").unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let sealed_rec = manager
        .seal_and_store_profile(&*scope, &gov.vault, bot_id)
        .await
        .unwrap();
    let on_disk_cipher = std::fs::read(&sealed_rec.object_ref).unwrap();
    assert!(!String::from_utf8_lossy(&on_disk_cipher).contains("session-cookie-canary-777"));

    // Wipe plain file, restore via profile_restore -> file returns cleanly.
    std::fs::remove_file(prof_dir.join("cookies.txt")).unwrap();
    assert!(
        manager
            .restore_profile_from_store(&*scope, &gov.vault, bot_id)
            .await
            .unwrap()
    );
    let restored = std::fs::read_to_string(prof_dir.join("cookies.txt")).unwrap();
    assert_eq!(restored, "session-cookie-canary-777");

    let http = Client::new();
    // Clear profile endpoint deletes DB row and encrypted blob.
    let del_prof = http
        .delete(format!("http://{addr}/v1/bots/{bot_id}/profile"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_prof.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(
        scope
            .computer()
            .get_browser_profile(bot_id)
            .await
            .unwrap()
            .is_none()
    );

    // A running browser would write the logins back, so clearing them stops the computer.
    let computer = SandboxId::from_uuid(bot_id);
    assert!(manager.driver().health(computer).await.is_err());

    // Bot files upload/download limits + path escape + taint metadata.
    let escape = http
        .post(format!("http://{addr}/v1/bots/{bot_id}/files"))
        .bearer_auth(&token)
        .json(&json!({
            "filename": "../escape.txt",
            "content_base64": encode_b64(b"x"),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(escape.status(), reqwest::StatusCode::BAD_REQUEST);

    let oversize = vec![0x61u8; MAX_BOT_FILE_BYTES + 1];
    let big = http
        .post(format!("http://{addr}/v1/bots/{bot_id}/files"))
        .bearer_auth(&token)
        .json(&json!({
            "filename": "big.bin",
            "content_base64": encode_b64(&oversize),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(big.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);

    let uploaded: Value = http
        .post(format!("http://{addr}/v1/bots/{bot_id}/files"))
        .bearer_auth(&token)
        .json(&json!({
            "filename": "report.txt",
            "content_base64": encode_b64(b"hello computer file"),
            "direction": BotFileDirection::FromBot,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(uploaded["tainted"], true);
    let file_id = uploaded["id"].as_str().unwrap();

    let downloaded = http
        .get(format!("http://{addr}/v1/bots/{bot_id}/files/{file_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(downloaded.status(), reqwest::StatusCode::OK);
    assert_eq!(
        downloaded.bytes().await.unwrap().as_ref(),
        b"hello computer file"
    );

    // Egress rules CRUD.
    let put_rule: BotEgressRuleRecord = http
        .put(format!("http://{addr}/v1/bots/{bot_id}/egress"))
        .bearer_auth(&token)
        .json(&json!({"domain_suffix": "example.org", "effect": EgressRuleEffect::Allow}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put_rule.suffix, "example.org");
    let listed: Vec<BotEgressRuleRecord> = http
        .get(format!("http://{addr}/v1/bots/{bot_id}/egress"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    let del_rule = http
        .delete(format!("http://{addr}/v1/bots/{bot_id}/egress/example.org"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_rule.status(), reqwest::StatusCode::NO_CONTENT);

    // Local browser: off by default, refuses to turn on without a browser on the machine, and
    // revoking while off is harmless.
    let lb_status: Value = http
        .get(format!("http://{addr}/v1/bots/{bot_id}/local-browser"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(lb_status["active"], false);
    assert_eq!(
        lb_status["available"], false,
        "this harness has no local browser"
    );
    let lb_enable = http
        .post(format!("http://{addr}/v1/bots/{bot_id}/local-browser"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(lb_enable.status(), reqwest::StatusCode::BAD_REQUEST);
    let lb_revoke = http
        .delete(format!("http://{addr}/v1/bots/{bot_id}/local-browser"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(lb_revoke.status(), reqwest::StatusCode::NO_CONTENT);
    let lb_unknown = http
        .get(format!(
            "http://{addr}/v1/bots/{}/local-browser",
            Uuid::new_v4()
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(lb_unknown.status(), reqwest::StatusCode::NOT_FOUND);

    // Re-seal profile and delete bot -> cleans up profile, files, and workspace.
    let (awake, second_guest) = attach_guest_to_manager(&dir, bot_id).await;
    awake
        .seal_and_store_profile(&*scope, &gov.vault, bot_id)
        .await
        .unwrap();
    let del_bot = http
        .delete(format!("http://{addr}/v1/bots/{bot_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_bot.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(
        scope
            .computer()
            .get_browser_profile(bot_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        scope
            .computer()
            .list_bot_files(bot_id)
            .await
            .unwrap()
            .is_empty()
    );

    assert!(validate_file_size(&[0u8; 1024]).is_ok());
    assert_eq!(sanitize_file_name("good.txt").unwrap(), "good.txt");
    guest_task.abort();
    second_guest.abort();
}

#[tokio::test]
async fn vault_fill_origin_bound_and_zero_leak_013() {
    init_crypto();
    let dir = tempdir().unwrap();
    let (store, org_id, bot_id) = setup_store(&dir, "fill").await;
    let (manager, guest_task) = attach_guest_to_manager(&dir, bot_id).await;
    let gov = GovernanceHandles::new(true);
    let subject = SubjectId::new();
    let scope = store.scope(org_id).await.unwrap();

    // Serve login HTML page on local HTTP.
    let login_site = Router::new().route(
        "/login",
        get(|| async {
            Html(
                "<html><title>Login</title><body><input type='password' aria-label='Password' /><button>Sign in</button></body></html>",
            )
        }),
    );
    let site_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site_addr = site_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(site_listener, login_site).await;
    });

    let pw_probe = ["canary", "-login-", "never-leak-value"].concat();
    let secret_canary = pw_probe.as_str();
    let meta = gov
        .vault
        .put_secret(
            &*scope,
            "secret://site/login",
            "password",
            &SecretBytes::from_vec(secret_canary.as_bytes().to_vec()),
            &format!("http://{site_addr}"),
            DekScope::Org,
            subject,
            Utc::now(),
        )
        .await
        .unwrap();
    gov.vault
        .grant_secret(&*scope, meta.id, bot_id, subject, Utc::now())
        .await
        .unwrap();

    let tools =
        SandboxTools::new(Arc::clone(&manager), bot_id).with_vault_context(VaultFillContext {
            store: Arc::clone(&store) as Arc<dyn Store>,
            vault: Arc::clone(&gov.vault),
            org_id,
            actor: subject,
        });

    let open_res = tools
        .execute(
            &uggla_llm::ToolCall {
                id: "1".into(),
                name: "browser_open".into(),
                arguments_json: json!({"url": format!("http://{site_addr}/login")}).to_string(),
            },
            "k1",
        )
        .await
        .unwrap();
    assert!(open_res.summary.contains("Login"));

    let snap_res = tools
        .execute(
            &uggla_llm::ToolCall {
                id: "2".into(),
                name: "browser_snapshot".into(),
                arguments_json: json!({"page_id": ""}).to_string(),
            },
            "k2",
        )
        .await
        .unwrap();
    // Parse nodes from snapshot output and locate textbox element_ref.
    let input_ref = textbox_ref(&snap_res.summary);

    let fill_res = tools
        .execute(
            &uggla_llm::ToolCall {
                id: "3".into(),
                name: "browser_type".into(),
                arguments_json: json!({
                    "element_ref": input_ref,
                    "secret_handle": "secret://site/login",
                })
                .to_string(),
            },
            "k3",
        )
        .await
        .unwrap();
    assert!(fill_res.summary.contains("filled saved secret"));
    assert!(!fill_res.summary.contains(secret_canary));

    // Wrong origin must fail closed without revealing secret.
    manager
        .set_current_origin(bot_id, "https://phishing.evil.test")
        .await;
    let denied = tools
        .execute(
            &uggla_llm::ToolCall {
                id: "4".into(),
                name: "browser_type".into(),
                arguments_json: json!({
                    "element_ref": input_ref,
                    "secret_handle": "secret://site/login",
                })
                .to_string(),
            },
            "k4",
        )
        .await
        .unwrap();
    assert!(denied.summary.starts_with("error:"));
    assert!(!denied.summary.contains(secret_canary));

    let audits = scope.audit().list_from(1).await.unwrap();
    assert!(
        audits
            .iter()
            .any(|a| a.action_class == "browser.secret.fill")
    );
    assert!(!format!("{audits:?}").contains(secret_canary));
    guest_task.abort();
}

#[tokio::test]
async fn scripted_20_task_site_benchmark_013() {
    init_crypto();
    let dir = tempdir().unwrap();
    let (store, org_id, bot_id) = setup_store(&dir, "site20").await;
    let (manager, guest_task) = attach_guest_to_manager(&dir, bot_id).await;
    let _scope = store.scope(org_id).await.unwrap();

    let site = Router::new().route(
        "/task",
        get(|Query(q): Query<HashMap<String, String>>| async move {
            let n: usize = q.get("n").and_then(|v| v.parse().ok()).unwrap_or(1);
            let term = q.get("q").map(String::as_str).unwrap_or("");
            Html(format!(
                "<html><title>Task {n} {term}</title><body>\
                 <input type='text' aria-label='Field {n}' />\
                 <a href='/task?n={}'>Next</a>\
                 <button>Action {n}</button>\
                 </body></html>",
                n + 1
            ))
        }),
    );
    let site_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site_addr = site_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(site_listener, site).await;
    });

    let tools = SandboxTools::new(Arc::clone(&manager), bot_id);
    let mut passed = 0usize;

    for task_idx in 1..=20 {
        let open = tools
            .execute(
                &uggla_llm::ToolCall {
                    id: format!("o-{task_idx}"),
                    name: "browser_open".into(),
                    arguments_json: json!({
                        "url": format!("http://{site_addr}/task?n={task_idx}&q=ok")
                    })
                    .to_string(),
                },
                &format!("ok-{task_idx}"),
            )
            .await
            .unwrap();
        let snap = tools
            .execute(
                &uggla_llm::ToolCall {
                    id: format!("s-{task_idx}"),
                    name: "browser_snapshot".into(),
                    arguments_json: json!({"page_id": ""}).to_string(),
                },
                &format!("sk-{task_idx}"),
            )
            .await
            .unwrap();
        if open.summary.contains(&format!("Task {task_idx}")) && snap.summary.contains("button") {
            let input_ref = textbox_ref(&snap.summary);
            let typed = tools
                .execute(
                    &uggla_llm::ToolCall {
                        id: format!("t-{task_idx}"),
                        name: "browser_type".into(),
                        arguments_json: json!({
                            "element_ref": input_ref,
                            "text": format!("value-{task_idx}"),
                        })
                        .to_string(),
                    },
                    &format!("tk-{task_idx}"),
                )
                .await
                .unwrap();
            if !typed.summary.starts_with("error:") {
                passed += 1;
            }
        }
    }

    assert!(passed >= 18, "SC-001 benchmark passed {passed}/20 (< 18)");
    assert_eq!(passed, 20);
    guest_task.abort();
}
