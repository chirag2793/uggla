//! Integration tests for the ACP stdio runtime and HarnessManager lifecycle
//! using a real mock ACP subprocess over stdin/stdout JSON-RPC 2.0.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use uggla_agent::harness::acp::{AcpClient, AcpError, AcpEvent, AcpSpawnSpec, HarnessModel};
use uggla_agent::harness::{HarnessAdapter, HarnessDiscovery, HarnessManager, HarnessStatus};

#[cfg(unix)]
fn write_mock_acp_script(dir: &std::path::Path, authenticated: bool, model_id: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let script = dir.join("mock_acp.py");
    let auth_str = if authenticated { "True" } else { "False" };
    let body = format!(
        r#"#!/usr/bin/env python3
import json, sys

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        sys.stderr.write("diagnostic log only - never on stdout\n")
        sys.stderr.flush()
        resp = {{
            "jsonrpc": "2.0",
            "id": rid,
            "result": {{
                "protocolVersion": "1",
                "authenticated": {auth_str},
                "models": [{{"id": "{model_id}", "name": "Mock Model"}}],
                "capabilities": {{"streaming": True}},
            }},
        }}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "session/new":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"sessionId": "sess-1"}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "session/prompt":
        note = {{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "update": {{
                    "sessionUpdate": "agent_message_chunk",
                    "content": {{"text": "hello from mock acp"}},
                }}
            }},
        }}
        sys.stdout.write(json.dumps(note) + "\n")
        sys.stdout.flush()
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "auth/login":
        resp = {{
            "jsonrpc": "2.0",
            "id": rid,
            "result": {{"message": "Login started", "url": "https://example.invalid/login"}},
        }}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#
    );
    std::fs::write(&script, body).expect("write mock acp script");
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    script
}

#[derive(Clone)]
struct MockAdapter {
    id: &'static str,
    name: &'static str,
    script: PathBuf,
    api_key: bool,
}

#[async_trait]
impl HarnessAdapter for MockAdapter {
    fn id(&self) -> &'static str {
        self.id
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn install_command(&self) -> &'static str {
        "echo install"
    }
    fn api_key_env_hint(&self) -> &'static str {
        "MOCK_API_KEY"
    }
    fn has_api_key(&self) -> bool {
        self.api_key
    }
    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        Ok(AcpSpawnSpec {
            program: self.script.clone(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
        })
    }
    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        let client = AcpClient::spawn(&self.spawn_spec().unwrap()).await.unwrap();
        let res = match client.initialize(timeout).await {
            Ok(info) => HarnessDiscovery {
                status: if info.authenticated {
                    HarnessStatus::Ready
                } else {
                    HarnessStatus::Unauthenticated
                },
                models: info.models,
                error: None,
                auth_hint: None,
            },
            Err(err) => HarnessDiscovery {
                status: HarnessStatus::Error,
                models: Vec::new(),
                error: Some(err.to_string()),
                auth_hint: None,
            },
        };
        client.shutdown().await;
        res
    }
}

#[cfg(unix)]
#[tokio::test]
async fn acp_handshake_stream_and_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_mock_acp_script(dir.path(), true, "mock-model-v1");
    let spec = AcpSpawnSpec {
        program: script,
        args: Vec::new(),
        env: Vec::new(),
        cwd: None,
    };

    let client = AcpClient::spawn(&spec).await.unwrap();
    let mut events = client.take_events().await.unwrap();

    let init = client.initialize(Duration::from_secs(5)).await.unwrap();
    assert!(init.authenticated);
    assert_eq!(
        init.models,
        vec![HarnessModel {
            id: "mock-model-v1".into(),
            name: Some("Mock Model".into()),
        }]
    );

    let session_id = client
        .new_session(None, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(session_id, "sess-1");

    let prompt_res = client
        .prompt(&session_id, "hi", Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(prompt_res["stopReason"], "end_turn");

    let first = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        first,
        AcpEvent::TextDelta {
            text: "hello from mock acp".into(),
        }
    );

    let done = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        done,
        AcpEvent::Done {
            stop_reason: Some("end_turn".into()),
        }
    );

    client.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn manager_handles_auth_states_switching_prewarm_reap_and_shared_guardrail() {
    let dir = tempfile::tempdir().unwrap();
    let agy_script = write_mock_acp_script(dir.path(), true, "agy-model");
    let sub_dir = dir.path().join("claude");
    std::fs::create_dir_all(&sub_dir).unwrap();
    let claude_ready = write_mock_acp_script(&sub_dir, true, "claude-model");
    let unauth_dir = dir.path().join("unauth");
    std::fs::create_dir_all(&unauth_dir).unwrap();
    let unauth_script = write_mock_acp_script(&unauth_dir, false, "unauth-model");

    let mgr = HarnessManager::with_timeouts(
        vec![
            std::sync::Arc::new(MockAdapter {
                id: "antigravity",
                name: "Antigravity",
                script: agy_script,
                api_key: false,
            }),
            std::sync::Arc::new(MockAdapter {
                id: "claude-code",
                name: "Claude Code",
                script: claude_ready,
                api_key: true,
            }),
            std::sync::Arc::new(MockAdapter {
                id: "unauth-harness",
                name: "Unauth Harness",
                script: unauth_script,
                api_key: false,
            }),
        ],
        Duration::from_secs(5),
        Duration::from_millis(20),
    );

    let view = mgr.list(false).await;
    assert_eq!(view.active_id.as_deref(), Some("antigravity"));
    assert_eq!(view.harnesses[0].status, HarnessStatus::InUse);
    assert_eq!(view.harnesses[1].status, HarnessStatus::Ready);
    assert_eq!(view.harnesses[2].status, HarnessStatus::Unauthenticated);

    // Prewarm and reuse the same session process.
    let (c1, s1) = mgr.prewarm("conv-1", "antigravity", None).await.unwrap();
    let (c2, s2) = mgr.prewarm("conv-1", "antigravity", None).await.unwrap();
    assert_eq!(s1, s2);
    assert!(std::sync::Arc::ptr_eq(&c1, &c2));

    // Shared server mode blocks switching to a harness without an API key.
    let err = mgr.select("antigravity", true).await.unwrap_err();
    assert!(err.contains("MOCK_API_KEY"));

    // Switching to claude-code (has API key) succeeds and cleans up old session.
    let switched = mgr.select("claude-code", true).await.unwrap();
    assert_eq!(switched.active_id.as_deref(), Some("claude-code"));

    // Triggering login on unauthenticated harness succeeds via ACP auth/login.
    let login = mgr.trigger_login("unauth-harness").await.unwrap();
    assert_eq!(login["message"], "Login started");

    // Idle reaping cleans up pooled sessions after timeout.
    let _ = mgr.prewarm("conv-2", "claude-code", None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(mgr.reap_idle().await, 1);

    mgr.shutdown_all().await;
}
