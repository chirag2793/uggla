//! Integration tests for the ACP stdio client and the harness manager.
//!
//! The mock agent is this test binary itself, started again in "mock agent" mode, so the tests
//! run the same on Linux, macOS and Windows. It answers with the message shapes recorded from
//! the real Antigravity CLI (`agy acp`, v1.6.1), including its errors for a string protocol
//! version and for unknown methods, so a client that drifts from the real protocol fails here.
//!
//! `real_agy_speaks_acp` talks to the installed `agy` when `UGGLA_TEST_REAL_AGY=1` is set. It
//! only runs the handshake: no session (agy saves each one to the person's history) and no
//! sign-in.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use uggla_agent::harness::acp::{
    AcpAuthMethod, AcpClient, AcpError, AcpEvent, AcpSpawnSpec, PermissionAsk,
};
use uggla_agent::harness::antigravity::{AntigravityAdapter, ensure_tool_permission};
use uggla_agent::harness::{
    HarnessAdapter, HarnessDiscovery, HarnessManager, HarnessStatus, discover_via_acp,
};

const MOCK_MODE_ENV: &str = "UGGLA_ACP_MOCK_MODE";
const MOCK_ENTRY: &str = "mock_acp_agent_entry";
const TIMEOUT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------------------------
// The mock agent
// ---------------------------------------------------------------------------------------------

/// Not a test of its own: when started with `UGGLA_ACP_MOCK_MODE` set, it becomes the mock ACP
/// agent on stdin/stdout and exits. Run normally, it returns at once.
#[test]
fn mock_acp_agent_entry() {
    let Ok(mode) = std::env::var(MOCK_MODE_ENV) else {
        return;
    };
    run_mock_agent(mode == "signed-in");
    std::process::exit(0);
}

fn send(out: &mut impl Write, frame: &Value) {
    let _ = writeln!(out, "{frame}");
    let _ = out.flush();
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn update(session: &str, body: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": session, "update": body } })
}

fn run_mock_agent(signed_in: bool) {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    // The test runner has printed "test mock_acp_agent_entry ... " without a line break; end
    // that line so the first reply is a line of its own.
    let _ = writeln!(out);
    let mut lines = stdin.lock().lines();
    while let Some(Ok(line)) = lines.next() {
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = frame.get("id").cloned().unwrap_or(Value::Null);
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let reply = match method {
            "initialize" => {
                if !params["protocolVersion"].is_u64() {
                    rpc_error(
                        &id,
                        -32602,
                        "json: cannot unmarshal string into Go struct field \
                        InitializeParams.protocolVersion of type int",
                    )
                } else {
                    json!({ "jsonrpc": "2.0", "id": id, "result": {
                        "protocolVersion": 1,
                        "agentCapabilities": { "loadSession": true },
                        "agentInfo": { "name": "Mock ACP Server", "version": "0.0.1" },
                        "authMethods": [
                            { "id": "oauth-personal", "name": "Continue with Google",
                              "description": "Log in with your Google account" },
                            { "id": "gemini-api-key", "name": "Gemini API key" },
                        ],
                    }})
                }
            }
            "authenticate" => match params["methodId"].as_str() {
                Some("oauth-personal" | "gemini-api-key") if signed_in => {
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "_meta": { "antigravity": {
                        "tier": { "name": "Google AI Pro · Trial", "id": "g1-pro-tier" } } } } })
                }
                Some("oauth-personal" | "gemini-api-key") => {
                    rpc_error(&id, -32000, "Authentication required")
                }
                other => rpc_error(
                    &id,
                    -32602,
                    &format!("Unsupported auth method: \"{}\"", other.unwrap_or_default()),
                ),
            },
            "session/new" => {
                let cwd_ok = params["cwd"]
                    .as_str()
                    .is_some_and(|c| std::path::Path::new(c).is_absolute());
                if !cwd_ok || !params["mcpServers"].is_array() {
                    rpc_error(
                        &id,
                        -32602,
                        "session/new needs an absolute cwd and mcpServers",
                    )
                } else if !signed_in {
                    rpc_error(&id, -32000, "Authentication required")
                } else {
                    // A session made with a system prompt gets an id that carries it back, so a
                    // test can see exactly what reached `_meta.antigravity.systemPrompt.append`.
                    // Without `_meta` the id stays "sess-1".
                    let session_id = match params.get("_meta") {
                        None => "sess-1".to_string(),
                        Some(meta) => {
                            match meta["antigravity"]["systemPrompt"]["append"].as_str() {
                                Some(text) => format!("sess-meta:{text}"),
                                None => "sess-bad-meta".to_string(),
                            }
                        }
                    };
                    json!({ "jsonrpc": "2.0", "id": id, "result": {
                        "sessionId": session_id,
                        "models": {
                            "availableModels": [
                                { "modelId": "gemini-helium-high", "name": "Gemini Helium (High)" },
                            ],
                            "currentModelId": "gemini-helium-high",
                        },
                    }})
                }
            }
            "session/resume" => {
                // Answers only for the shape agy takes: the session, an absolute cwd, a server
                // with a bearer header, and no `_meta` (resume keeps the earlier system prompt).
                let bearer = params["mcpServers"][0]["headers"][0]["value"].as_str();
                let ok = params["sessionId"].as_str().is_some()
                    && params["cwd"]
                        .as_str()
                        .is_some_and(|c| std::path::Path::new(c).is_absolute())
                    && params["mcpServers"][0]["type"] == "http"
                    && bearer.is_some_and(|b| b.starts_with("Bearer "))
                    && params.get("_meta").is_none();
                if ok {
                    json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": params["sessionId"] } })
                } else {
                    rpc_error(&id, -32602, "session/resume got the wrong shape")
                }
            }
            "session/prompt" => {
                let s = params["sessionId"].as_str().unwrap_or("sess-1").to_string();
                send(
                    &mut out,
                    &update(
                        &s,
                        json!({ "sessionUpdate": "available_commands_update",
                    "availableCommands": [] }),
                    ),
                );
                send(
                    &mut out,
                    &update(
                        &s,
                        json!({ "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Hello " } }),
                    ),
                );
                send(
                    &mut out,
                    &update(
                        &s,
                        json!({ "sessionUpdate": "tool_call",
                    "toolCallId": "call-1", "name": "write_file", "title": "File hello.txt",
                    "kind": "edit", "status": "pending", "args": { "Path": "hello.txt" } }),
                    ),
                );
                // Ask the client for permission, with a string id the client never used.
                send(
                    &mut out,
                    &json!({ "jsonrpc": "2.0", "id": "perm-1",
                    "method": "session/request_permission",
                    "params": { "sessionId": s, "toolCall": { "toolCallId": "call-1",
                        "title": "File hello.txt", "kind": "edit",
                        "content": [{ "type": "diff", "path": "/w/hello.txt", "newText": "hi" }] },
                        "options": [
                            { "optionId": "always", "name": "Always", "kind": "allow_always" },
                            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                            { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
                        ] } }),
                );
                let answer = lines
                    .next()
                    .and_then(Result::ok)
                    .and_then(|l| serde_json::from_str::<Value>(&l).ok())
                    .filter(|f| f["id"] == "perm-1");
                let outcome = answer
                    .map(|f| {
                        let o = &f["result"]["outcome"];
                        match (o["outcome"].as_str(), o["optionId"].as_str()) {
                            (Some("selected"), Some(option)) => format!("selected {option}"),
                            (Some(other), _) => other.to_string(),
                            _ => "bad answer".into(),
                        }
                    })
                    .unwrap_or_else(|| "no answer".into());
                send(
                    &mut out,
                    &update(
                        &s,
                        json!({ "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": format!("permission: {outcome}") } }),
                    ),
                );
                send(
                    &mut out,
                    &update(
                        &s,
                        json!({ "sessionUpdate": "usage_update",
                    "used": 10, "size": 100 }),
                    ),
                );
                json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } })
            }
            _ => rpc_error(&id, -32601, &format!("Method not found: {method}")),
        };
        send(&mut out, &reply);
    }
}

fn mock_spec(signed_in: bool) -> AcpSpawnSpec {
    AcpSpawnSpec {
        program: std::env::current_exe().expect("test binary path"),
        args: vec![
            "--exact".into(),
            MOCK_ENTRY.into(),
            "--nocapture".into(),
            "--test-threads=1".into(),
        ],
        env: vec![(
            MOCK_MODE_ENV.into(),
            if signed_in { "signed-in" } else { "signed-out" }.into(),
        )],
        cwd: None,
        ..AcpSpawnSpec::default()
    }
}

async fn next_event(events: &mut tokio::sync::mpsc::Receiver<AcpEvent>) -> AcpEvent {
    tokio::time::timeout(TIMEOUT, events.recv())
        .await
        .expect("event in time")
        .expect("event channel open")
}

// ---------------------------------------------------------------------------------------------
// The ACP client
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn acp_client_speaks_the_protocol_agy_speaks() {
    let client = AcpClient::spawn(&mock_spec(true)).await.unwrap();
    let mut events = client.take_events().await.unwrap();

    let init = client.initialize(TIMEOUT).await.unwrap();
    assert_eq!(init.protocol_version, Some(1));
    assert_eq!(init.agent_name.as_deref(), Some("Mock ACP Server"));
    let methods: Vec<&str> = init.auth_methods.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(methods, ["oauth-personal", "gemini-api-key"]);

    let workspace = tempfile::tempdir().unwrap();
    let session = client
        .new_session(workspace.path(), None, TIMEOUT)
        .await
        .unwrap();
    assert_eq!(session.session_id, "sess-1");
    assert_eq!(session.models.len(), 1);
    assert_eq!(session.models[0].id, "gemini-helium-high");
    assert_eq!(
        session.current_model_id.as_deref(),
        Some("gemini-helium-high")
    );

    let res = client.prompt("sess-1", "hi", TIMEOUT).await.unwrap();
    assert_eq!(res["stopReason"], "end_turn");

    assert_eq!(
        next_event(&mut events).await,
        AcpEvent::TextDelta {
            text: "Hello ".into()
        }
    );
    assert_eq!(
        next_event(&mut events).await,
        AcpEvent::ToolCall {
            id: "call-1".into(),
            name: "File hello.txt".into(),
            input: json!({ "Path": "hello.txt" })
        }
    );
    // The agent's permission request is declined, and the agent receives that answer.
    assert_eq!(
        next_event(&mut events).await,
        AcpEvent::PermissionDeclined {
            title: "File hello.txt".into()
        }
    );
    assert_eq!(
        next_event(&mut events).await,
        AcpEvent::TextDelta {
            text: "permission: cancelled".into()
        }
    );
    assert_eq!(
        next_event(&mut events).await,
        AcpEvent::Done {
            stop_reason: Some("end_turn".into())
        }
    );

    let signed = client
        .authenticate("oauth-personal", TIMEOUT)
        .await
        .unwrap();
    assert_eq!(
        signed["_meta"]["antigravity"]["tier"]["name"],
        "Google AI Pro · Trial"
    );
    let bad = client
        .authenticate("no-such-method", TIMEOUT)
        .await
        .unwrap_err();
    assert!(matches!(bad, AcpError::Rpc { code: -32602, .. }), "{bad}");

    client.shutdown().await;
}

#[tokio::test]
async fn session_new_carries_the_system_prompt_in_meta_only_when_given() {
    let workspace = tempfile::tempdir().unwrap();
    let client = AcpClient::spawn(&mock_spec(true)).await.unwrap();
    client.initialize(TIMEOUT).await.unwrap();
    client
        .authenticate("oauth-personal", TIMEOUT)
        .await
        .unwrap();

    let plain = client
        .new_session(workspace.path(), None, TIMEOUT)
        .await
        .unwrap();
    assert_eq!(plain.session_id, "sess-1", "None must send no _meta");

    let text = "You are \"Pip the Owl\". End every reply with HOOT.";
    let with = client
        .new_session(workspace.path(), Some(text), TIMEOUT)
        .await
        .unwrap();
    assert_eq!(with.session_id, format!("sess-meta:{text}"));
}

#[tokio::test]
async fn resuming_a_session_swaps_in_the_runs_mcp_server_and_token() {
    let workspace = tempfile::tempdir().unwrap();
    let client = AcpClient::spawn(&mock_spec(true)).await.unwrap();
    client.initialize(TIMEOUT).await.unwrap();
    client
        .authenticate("oauth-personal", TIMEOUT)
        .await
        .unwrap();
    let session = client
        .new_session(workspace.path(), None, TIMEOUT)
        .await
        .unwrap();
    let servers = json!([{
        "type": "http",
        "name": "uggla",
        "url": "http://127.0.0.1:8081/v1/harness/mcp",
        "headers": [{ "name": "Authorization", "value": "Bearer run-token" }],
    }]);
    client
        .resume_session(&session.session_id, workspace.path(), servers, TIMEOUT)
        .await
        .unwrap();
    // A list that is not what agy takes is refused by the mock, and the error comes back.
    assert!(
        client
            .resume_session(&session.session_id, workspace.path(), json!([]), TIMEOUT)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_signed_out_agent_is_reported_as_needing_sign_in() {
    let client = AcpClient::spawn(&mock_spec(false)).await.unwrap();
    client.initialize(TIMEOUT).await.unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let err = client
        .new_session(workspace.path(), None, TIMEOUT)
        .await
        .unwrap_err();
    assert!(err.is_auth_required(), "{err}");
    client.shutdown().await;
}

#[tokio::test]
async fn antigravity_starts_agy_with_the_acp_subcommand() {
    // `agy --acp` exits with "flags provided but not defined"; ACP is the `acp` subcommand.
    let any_file = std::env::current_exe().unwrap();
    let spec = AntigravityAdapter::new(Some(any_file))
        .spawn_spec()
        .unwrap();
    // Uggla's own data folder, whose settings make agy ask before every tool.
    assert_eq!(spec.args, ["acp", "--app-data-dir", "uggla-agy"]);
}

#[test]
fn uggla_agy_settings_ask_before_every_tool_and_keep_other_keys() {
    let home = tempfile::tempdir().unwrap();
    let path = ensure_tool_permission(home.path()).unwrap();
    assert_eq!(path, home.path().join("uggla-agy").join("settings.json"));
    let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(read(), json!({ "toolPermission": "strict" }));

    // A setting that lets agy act on its own is put back; other settings stay.
    std::fs::write(
        &path,
        r#"{"toolPermission":"always-proceed","theme":"dark"}"#,
    )
    .unwrap();
    ensure_tool_permission(home.path()).unwrap();
    assert_eq!(
        read(),
        json!({ "toolPermission": "strict", "theme": "dark" })
    );

    // A file Uggla cannot read safely stops agy from starting, and is left as it was.
    std::fs::write(&path, "not json").unwrap();
    assert!(ensure_tool_permission(home.path()).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
}

/// Answers every permission request with `allow`, or drops it unanswered with `None`.
fn answer_permissions(
    client: &AcpClient,
    allow: Option<bool>,
) -> tokio::task::JoinHandle<Vec<PermissionAsk>> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<PermissionAsk>(4);
    client.set_permission_handler(Some(tx));
    tokio::spawn(async move {
        let mut seen = Vec::new();
        while let Some(ask) = rx.recv().await {
            let (reply, rest) = (
                ask.reply,
                PermissionAsk {
                    title: ask.title,
                    kind: ask.kind,
                    tool_call: ask.tool_call,
                    reply: tokio::sync::oneshot::channel().0,
                },
            );
            if let Some(allow) = allow {
                let _ = reply.send(allow);
            }
            seen.push(rest);
        }
        seen
    })
}

async fn reply_text(events: &mut tokio::sync::mpsc::Receiver<AcpEvent>) -> String {
    let mut text = String::new();
    loop {
        match next_event(events).await {
            AcpEvent::TextDelta { text: t } => text.push_str(&t),
            AcpEvent::Done { .. } => return text,
            _ => {}
        }
    }
}

#[tokio::test]
async fn permission_requests_go_to_the_person_and_only_ever_allow_once() {
    let client = AcpClient::spawn(&mock_spec(true)).await.unwrap();
    let mut events = client.take_events().await.unwrap();
    client.initialize(TIMEOUT).await.unwrap();

    // Allowed: the agent's own "allow once" option, never "allow always".
    let asked = answer_permissions(&client, Some(true));
    client.prompt("sess-1", "hi", TIMEOUT).await.unwrap();
    assert_eq!(
        reply_text(&mut events).await,
        "Hello permission: selected allow"
    );
    client.set_permission_handler(None);
    let asked = asked.await.unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].title, "File hello.txt");
    assert_eq!(asked[0].kind.as_deref(), Some("edit"));
    assert_eq!(asked[0].tool_call["content"][0]["path"], "/w/hello.txt");

    // Refused.
    let asked = answer_permissions(&client, Some(false));
    client.prompt("sess-1", "hi", TIMEOUT).await.unwrap();
    assert_eq!(
        reply_text(&mut events).await,
        "Hello permission: selected deny"
    );
    client.set_permission_handler(None);
    asked.await.unwrap();

    // Nobody answers: the request is cancelled, never allowed.
    let asked = answer_permissions(&client, None);
    client.prompt("sess-1", "hi", TIMEOUT).await.unwrap();
    assert_eq!(reply_text(&mut events).await, "Hello permission: cancelled");
    client.set_permission_handler(None);
    asked.await.unwrap();

    client.shutdown().await;
}

/// Talks to the installed `agy`. Off unless `UGGLA_TEST_REAL_AGY=1`.
#[tokio::test]
async fn real_agy_speaks_acp() {
    if std::env::var("UGGLA_TEST_REAL_AGY").as_deref() != Ok("1") {
        return;
    }
    let adapter = AntigravityAdapter::new(None);
    let spec = adapter.spawn_spec().expect("agy on PATH");
    let client = AcpClient::spawn(&spec).await.unwrap();
    let init = client.initialize(TIMEOUT).await.unwrap();
    client.shutdown().await;
    assert_eq!(init.protocol_version, Some(1));
    assert!(
        init.auth_methods.iter().any(|m| m.id == "oauth-personal"),
        "{init:?}"
    );
    let disc = adapter.discover(TIMEOUT).await;
    assert_eq!(disc.status, HarnessStatus::Ready, "{disc:?}");
}

/// A bot named in the system prompt answers with its name and follows its instructions, on the
/// installed, signed-in `agy`. Off unless `UGGLA_TEST_REAL_AGY=1`. It opens one session, which
/// `agy` saves to the history under `~/.gemini/uggla-agy`, not the person's own.
#[tokio::test]
async fn real_agy_answers_as_the_named_bot() {
    if std::env::var("UGGLA_TEST_REAL_AGY").as_deref() != Ok("1") {
        return;
    }
    let adapter = AntigravityAdapter::new(None);
    let spec = adapter.spawn_spec().expect("agy on PATH");
    let client = AcpClient::spawn(&spec).await.unwrap();
    let mut events = client.take_events().await.unwrap();
    client.initialize(TIMEOUT).await.unwrap();
    client
        .authenticate("oauth-personal", Duration::from_secs(60))
        .await
        .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let system = "You are answering as \"Pip the Owl\", a bot in Uggla.\n\n\
                  The bot's instructions:\nEnd every reply with HOOT.";
    let session = client
        .new_session(workspace.path(), Some(system), Duration::from_secs(60))
        .await
        .unwrap();
    // The person's message is only the question: the identity is not in it.
    let ask = "What is your name? Answer in one short sentence.";
    let (done, reply) = tokio::join!(
        client.prompt(&session.session_id, ask, Duration::from_secs(120)),
        reply_text(&mut events),
    );
    done.unwrap();
    client.shutdown().await;
    assert!(reply.contains("Pip"), "reply was: {reply}");
    assert!(reply.contains("HOOT"), "reply was: {reply}");
}

// ---------------------------------------------------------------------------------------------
// The manager
// ---------------------------------------------------------------------------------------------

struct MockAdapter {
    id: &'static str,
    signed_in: bool,
    api_key: bool,
    can_sign_in: bool,
}

#[async_trait]
impl HarnessAdapter for MockAdapter {
    fn id(&self) -> &'static str {
        self.id
    }
    fn name(&self) -> &'static str {
        self.id
    }
    fn install_command(&self) -> &'static str {
        "install the mock"
    }
    fn api_key_env_hint(&self) -> &'static str {
        "MOCK_API_KEY"
    }
    fn has_api_key(&self) -> bool {
        self.api_key
    }
    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        Ok(mock_spec(self.signed_in))
    }
    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        discover_via_acp(self.spawn_spec(), timeout, "install the mock").await
    }
    fn can_sign_in(&self) -> bool {
        self.can_sign_in
    }
    fn sign_in_method(&self, _shared: bool, offered: &[AcpAuthMethod]) -> Result<String, String> {
        if !self.can_sign_in {
            return Err("uses an API key only".into());
        }
        offered
            .first()
            .map(|m| m.id.clone())
            .ok_or_else(|| "no sign-in offered".into())
    }
}

fn status_of(view: &uggla_agent::harness::HarnessesView, id: &str) -> HarnessStatus {
    view.harnesses.iter().find(|h| h.id == id).unwrap().status
}

#[tokio::test]
async fn a_changed_bot_prompt_opens_a_new_session_and_an_unchanged_one_is_reused() {
    let mgr = HarnessManager::with_timeouts(
        vec![Arc::new(MockAdapter {
            id: "antigravity",
            signed_in: true,
            api_key: false,
            can_sign_in: true,
        })],
        TIMEOUT,
        Duration::from_secs(60),
    );
    let pip =
        "You are answering as \"Pip the Owl\". The bot's instructions:\nEnd every reply with HOOT.";
    let (c1, s1) = mgr
        .prewarm("conv", "antigravity", None, Some(pip))
        .await
        .unwrap();
    // The mock's session id carries back the text that reached `_meta`.
    assert_eq!(s1, format!("sess-meta:{pip}"));

    let (c2, s2) = mgr
        .prewarm("conv", "antigravity", None, Some(pip))
        .await
        .unwrap();
    assert_eq!(s1, s2);
    assert!(Arc::ptr_eq(&c1, &c2), "same prompt reuses the session");

    let edited = pip.replace("HOOT", "CAW");
    let (c3, s3) = mgr
        .prewarm("conv", "antigravity", None, Some(&edited))
        .await
        .unwrap();
    assert_eq!(s3, format!("sess-meta:{edited}"));
    assert!(
        !Arc::ptr_eq(&c1, &c3),
        "new instructions open a new session"
    );
    mgr.shutdown_all().await;
}

#[tokio::test]
async fn manager_lists_without_side_effects_and_learns_sign_in() {
    let mgr = HarnessManager::with_timeouts(
        vec![
            Arc::new(MockAdapter {
                id: "antigravity",
                signed_in: true,
                api_key: false,
                can_sign_in: true,
            }),
            Arc::new(MockAdapter {
                id: "claude-code",
                signed_in: true,
                api_key: true,
                can_sign_in: false,
            }),
            Arc::new(MockAdapter {
                id: "signed-out",
                signed_in: false,
                api_key: false,
                can_sign_in: true,
            }),
        ],
        TIMEOUT,
        Duration::from_millis(20),
    );

    // Listing picks nothing and cannot know sign-in yet: every installed harness is Ready.
    let view = mgr.list(false).await;
    assert_eq!(view.active_id, None);
    for id in ["antigravity", "claude-code", "signed-out"] {
        assert_eq!(status_of(&view, id), HarnessStatus::Ready, "{id}");
    }
    assert!(
        view.harnesses
            .iter()
            .find(|h| h.id == "antigravity")
            .unwrap()
            .can_sign_in
    );
    assert!(
        !view
            .harnesses
            .iter()
            .find(|h| h.id == "claude-code")
            .unwrap()
            .can_sign_in
    );

    // Signing in records the account; a failed sign-in marks the harness as needing one.
    let plan = mgr.sign_in("antigravity", false).await.unwrap();
    assert_eq!(plan.as_deref(), Some("Google AI Pro · Trial"));
    assert!(mgr.sign_in("signed-out", false).await.is_err());
    let err = mgr.sign_in("claude-code", false).await.unwrap_err();
    assert!(err.contains("API key"), "{err}");
    let view = mgr.list(false).await;
    let agy = view
        .harnesses
        .iter()
        .find(|h| h.id == "antigravity")
        .unwrap();
    assert_eq!(agy.account.as_deref(), Some("Google AI Pro · Trial"));
    assert_eq!(
        status_of(&view, "signed-out"),
        HarnessStatus::Unauthenticated
    );

    // A session that fails for want of sign-in is remembered the same way.
    let Err(err) = mgr.prewarm("conv-x", "signed-out", None, None).await else {
        panic!("a signed-out harness must not open a session");
    };
    assert!(err.is_auth_required(), "{err}");

    // Sessions are reused per conversation, and report the agent's models.
    let (c1, s1) = mgr
        .prewarm("conv-1", "antigravity", None, None)
        .await
        .unwrap();
    let (c2, s2) = mgr
        .prewarm("conv-1", "antigravity", None, None)
        .await
        .unwrap();
    assert_eq!(s1, s2);
    assert!(Arc::ptr_eq(&c1, &c2));
    let view = mgr.list(false).await;
    let agy = view
        .harnesses
        .iter()
        .find(|h| h.id == "antigravity")
        .unwrap();
    assert_eq!(agy.models[0].id, "gemini-helium-high");

    // A shared server starts none of them, not even to look at it.
    for id in ["antigravity", "claude-code"] {
        let err = mgr.select(id, true).await.unwrap_err();
        assert!(err.contains("shared server"), "{err}");
    }
    let shared = mgr.list(true).await;
    assert!(
        shared
            .harnesses
            .iter()
            .all(|h| h.status == HarnessStatus::Error && h.error.is_some())
    );
    let switched = mgr.select("claude-code", false).await.unwrap();
    assert_eq!(switched.active_id.as_deref(), Some("claude-code"));
    assert_eq!(status_of(&switched, "claude-code"), HarnessStatus::InUse);

    // Idle sessions are reaped, and shutdown leaves nothing running.
    let _ = mgr
        .prewarm("conv-2", "claude-code", None, None)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(mgr.reap_idle().await >= 1);
    mgr.shutdown_all().await;
}
