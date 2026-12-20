//! Generic ACP (Agent Client Protocol) JSON-RPC 2.0 transport over stdio.
//!
//! Security invariants:
//! - Stdout is strictly parsed as newline-delimited JSON-RPC 2.0 frames.
//! - Stderr is drained into debug logs only; never mixed with protocol frames.
//! - No OAuth tokens, cookies, or keyring files are read, stored, or logged.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc, oneshot};

/// Specification for spawning an ACP subprocess.
#[derive(Debug, Clone)]
pub struct AcpSpawnSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
}

/// Model descriptor reported dynamically by an ACP handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessModel {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The ACP protocol version this client speaks. Agents reply with the version they accept.
pub const ACP_PROTOCOL_VERSION: u64 = 1;

/// One way of signing in that the agent offers (`authMethods` in the `initialize` result).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpAuthMethod {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Result of an ACP `initialize` handshake.
///
/// The handshake does not say whether the person is signed in: ACP has no such field. That is
/// learned from `authenticate` or from whether `session/new` succeeds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AcpInitInfo {
    pub protocol_version: Option<u64>,
    pub agent_name: Option<String>,
    pub agent_version: Option<String>,
    pub auth_methods: Vec<AcpAuthMethod>,
    pub capabilities: Value,
}

/// Result of `session/new`: the session id and the models the agent offers for it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AcpNewSession {
    pub session_id: String,
    pub models: Vec<HarnessModel>,
    pub current_model_id: Option<String>,
}

/// Streaming event emitted by an ACP session turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpEvent {
    TextDelta {
        text: String,
    },
    ToolCall {
        /// The agent's `toolCallId`; empty when it sent none.
        #[serde(default)]
        id: String,
        name: String,
        input: Value,
    },
    /// A tool call the agent started has finished (`tool_call_update` with a final status).
    ToolCallDone {
        id: String,
        status: String,
    },
    Status {
        message: String,
    },
    /// The agent asked to run a tool while nobody was there to decide, so Uggla declined it
    /// rather than allow it unseen.
    PermissionDeclined {
        title: String,
    },
    Done {
        stop_reason: Option<String>,
    },
    Error {
        message: String,
    },
}

/// Errors produced by the ACP stdio transport.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    #[error("failed to spawn ACP process: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("ACP stdin/stdout pipe unavailable")]
    MissingPipe,
    #[error("ACP I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ACP JSON-RPC error ({code}): {message}")]
    Rpc { code: i64, message: String },
    #[error("ACP request timed out after {0:?}")]
    Timeout(Duration),
    #[error("ACP process closed unexpectedly")]
    Closed,
    #[error("ACP serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("ACP agent reply was missing `{0}`")]
    BadReply(&'static str),
}

impl AcpError {
    /// True when the agent refused because nobody is signed in. ACP reserves code -32000 for
    /// "authentication required"; the message check covers agents that use a generic code.
    #[must_use]
    pub fn is_auth_required(&self) -> bool {
        match self {
            Self::Rpc { code, message } => {
                let m = message.to_ascii_lowercase();
                *code == -32000
                    || m.contains("auth")
                    || m.contains("sign in")
                    || m.contains("log in")
                    || m.contains("login")
            }
            _ => false,
        }
    }
}

type PendingMap = HashMap<u64, oneshot::Sender<Result<Value, AcpError>>>;

/// A `session/request_permission` from the agent, waiting for a person to decide.
///
/// Send `true` to allow the tool once, `false` to refuse it. Dropping `reply` without an answer
/// cancels the request, which the agent treats as a refusal.
#[derive(Debug)]
pub struct PermissionAsk {
    /// What the agent wants to do, in its own words ("Create hello.txt").
    pub title: String,
    /// The ACP tool kind, such as `edit`, `delete` or `execute`.
    pub kind: Option<String>,
    /// The tool call as the agent sent it, including any diff of a file it would write.
    pub tool_call: Value,
    pub reply: oneshot::Sender<bool>,
}

type PermissionHandler = Arc<std::sync::Mutex<Option<mpsc::Sender<PermissionAsk>>>>;

/// Live ACP subprocess connection reusable across turns in a session.
pub struct AcpClient {
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending: Arc<Mutex<PendingMap>>,
    events_rx: Mutex<Option<mpsc::Receiver<AcpEvent>>>,
    events_tx: mpsc::Sender<AcpEvent>,
    permissions: PermissionHandler,
}

impl AcpClient {
    /// Spawn a new ACP subprocess and start background stdout/stderr readers.
    pub async fn spawn(spec: &AcpSpawnSpec) -> Result<Arc<Self>, AcpError> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().map_err(AcpError::Spawn)?;
        let stdin = child.stdin.take().ok_or(AcpError::MissingPipe)?;
        let stdout = child.stdout.take().ok_or(AcpError::MissingPipe)?;
        let stderr = child.stderr.take();

        let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
        // A long reply streams many small chunks; a full channel drops them.
        let (events_tx, events_rx) = mpsc::channel(4096);
        let permissions: PermissionHandler = Arc::new(std::sync::Mutex::new(None));

        let stdin = Arc::new(Mutex::new(stdin));
        let client = Arc::new(Self {
            child: Mutex::new(child),
            stdin: Arc::clone(&stdin),
            next_id: AtomicU64::new(1),
            pending: Arc::clone(&pending),
            events_rx: Mutex::new(Some(events_rx)),
            events_tx: events_tx.clone(),
            permissions: Arc::clone(&permissions),
        });

        // Drain stdout strictly as JSON-RPC 2.0 frames.
        let pending_reader = Arc::clone(&pending);
        let events_reader = events_tx.clone();
        let stdin_reader = Arc::clone(&stdin);
        let permissions_reader = Arc::clone(&permissions);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    tracing::debug!("ignoring non-JSON-RPC line from ACP stdout");
                    continue;
                };
                // A frame with both `method` and `id` is a request from the agent to us
                // (for example `session/request_permission`). It must be answered, and its id
                // belongs to the agent, so it must not be matched against our own requests.
                if let (Some(method), Some(id)) = (
                    frame.get("method").and_then(Value::as_str),
                    frame.get("id").filter(|v| !v.is_null()),
                ) {
                    let params = frame.get("params").unwrap_or(&Value::Null);
                    let handler = permissions_reader
                        .lock()
                        .ok()
                        .and_then(|h| h.as_ref().cloned());
                    if method == "session/request_permission"
                        && let Some(handler) = handler
                    {
                        // Wait for the person in a task of its own, so the agent's other
                        // messages keep flowing while the question is open.
                        let (id, params) = (id.clone(), params.clone());
                        let stdin = Arc::clone(&stdin_reader);
                        tokio::spawn(async move {
                            let reply = ask_person(&handler, &id, &params).await;
                            write_frame(&stdin, &reply).await;
                        });
                        continue;
                    }
                    let (reply, event) = answer_agent_request(method, id, params);
                    if let Some(event) = event {
                        let _ = events_reader.try_send(event);
                    }
                    write_frame(&stdin_reader, &reply).await;
                    continue;
                }
                if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                    let tx = pending_reader.lock().await.remove(&id);
                    if let Some(sender) = tx {
                        if let Some(err) = frame.get("error") {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                            let message = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown ACP error")
                                .to_string();
                            let _ = sender.send(Err(AcpError::Rpc { code, message }));
                        } else {
                            let result = frame.get("result").cloned().unwrap_or(Value::Null);
                            let _ = sender.send(Ok(result));
                        }
                    }
                    continue;
                }
                // Notification frame (no id).
                if let Some(method) = frame.get("method").and_then(Value::as_str) {
                    let params = frame.get("params").unwrap_or(&Value::Null);
                    if let Some(event) = parse_notification(method, params) {
                        let _ = events_reader.try_send(event);
                    }
                }
            }
            // Process stdout closed: fail all pending requests cleanly.
            let mut map = pending_reader.lock().await;
            for (_, sender) in map.drain() {
                let _ = sender.send(Err(AcpError::Closed));
            }
        });

        // Route stderr safely to diagnostic logs only.
        if let Some(err_stream) = stderr {
            tokio::spawn(async move {
                let mut lines = BufReader::new(err_stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let safe = if line.len() > 512 {
                        format!("{}...", &line[..512])
                    } else {
                        line
                    };
                    tracing::debug!(target: "uggla_acp_stderr", "{safe}");
                }
            });
        }

        Ok(client)
    }

    /// Take the streaming event receiver (available once per client).
    pub async fn take_events(&self) -> Option<mpsc::Receiver<AcpEvent>> {
        self.events_rx.lock().await.take()
    }

    /// Give back the receiver taken with [`Self::take_events`], for the next turn.
    pub async fn put_events(&self, rx: mpsc::Receiver<AcpEvent>) {
        *self.events_rx.lock().await = Some(rx);
    }

    /// Route the agent's permission requests to `handler`. With none set (the default), every
    /// request is declined, so nothing the agent asks for is ever allowed unseen.
    pub fn set_permission_handler(&self, handler: Option<mpsc::Sender<PermissionAsk>>) {
        if let Ok(mut slot) = self.permissions.lock() {
            *slot = handler;
        }
    }

    /// Ask the agent to stop the turn running in `session_id` (`session/cancel`, a notification).
    /// The agent then answers the pending `session/prompt` with `stopReason: "cancelled"`.
    pub async fn cancel(&self, session_id: &str) -> Result<(), AcpError> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id },
        });
        let mut line = serde_json::to_vec(&payload)?;
        line.push(b'\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(&line).await?;
        stdin.flush().await?;
        Ok(())
    }

    /// Send a JSON-RPC 2.0 request and await its response with a timeout.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, AcpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut line = serde_json::to_vec(&payload)?;
        line.push(b'\n');

        {
            let mut stdin = self.stdin.lock().await;
            if let Err(err) = stdin.write_all(&line).await {
                self.pending.lock().await.remove(&id);
                return Err(AcpError::Io(err));
            }
            if let Err(err) = stdin.flush().await {
                self.pending.lock().await.remove(&id);
                return Err(AcpError::Io(err));
            }
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(AcpError::Closed),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(AcpError::Timeout(timeout))
            }
        }
    }

    /// Perform the ACP `initialize` handshake: protocol version, agent identity, sign-in methods.
    pub async fn initialize(&self, timeout: Duration) -> Result<AcpInitInfo, AcpError> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": ACP_PROTOCOL_VERSION,
                    // Uggla does not let the agent read or write files or open terminals through
                    // it: the agent uses its own tools, and asks permission for them.
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false,
                    },
                    "clientInfo": {
                        "name": "uggla",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                }),
                timeout,
            )
            .await?;

        let agent_info = result.get("agentInfo");
        let text = |v: Option<&Value>, key: &str| {
            v.and_then(|o| o.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let auth_methods = result
            .get("authMethods")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|m| {
                        Some(AcpAuthMethod {
                            id: m.get("id")?.as_str()?.to_string(),
                            name: m
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string(),
                            description: text(Some(m), "description"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(AcpInitInfo {
            protocol_version: result.get("protocolVersion").and_then(Value::as_u64),
            agent_name: text(agent_info, "name"),
            agent_version: text(agent_info, "version"),
            auth_methods,
            capabilities: result
                .get("agentCapabilities")
                .cloned()
                .unwrap_or(Value::Null),
        })
    }

    /// Sign in with one of the methods the agent advertised in `initialize`.
    ///
    /// The agent runs the sign-in itself; Uggla never sees a token. The result is whatever the
    /// agent returns (Antigravity returns the account's plan under `_meta`).
    pub async fn authenticate(
        &self,
        method_id: &str,
        timeout: Duration,
    ) -> Result<Value, AcpError> {
        self.request("authenticate", json!({ "methodId": method_id }), timeout)
            .await
    }

    /// Re-open `session_id` with a fresh list of MCP servers. Antigravity uses the new servers'
    /// headers from the next tool call, which is how a per-run token replaces the last run's.
    /// No `_meta` is sent, so the session keeps the system prompt it was opened with.
    pub async fn resume_session(
        &self,
        session_id: &str,
        cwd: &std::path::Path,
        mcp_servers: Value,
        timeout: Duration,
    ) -> Result<(), AcpError> {
        self.request(
            "session/resume",
            json!({
                "sessionId": session_id,
                "cwd": cwd.to_string_lossy(),
                "mcpServers": mcp_servers,
            }),
            timeout,
        )
        .await
        .map(|_| ())
    }

    /// Open a new ACP session working in `cwd`, which must be an absolute path.
    ///
    /// `system_prompt_append` is text for the agent's own system prompt. Antigravity reads it from
    /// `_meta.antigravity.systemPrompt.append`; with `None` no `_meta` is sent at all.
    pub async fn new_session(
        &self,
        cwd: &std::path::Path,
        system_prompt_append: Option<&str>,
        timeout: Duration,
    ) -> Result<AcpNewSession, AcpError> {
        let mut params = json!({ "cwd": cwd.to_string_lossy(), "mcpServers": [] });
        if let Some(text) = system_prompt_append {
            params["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": text } } });
        }
        let res = self.request("session/new", params, timeout).await?;
        let session_id = res
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or(AcpError::BadReply("sessionId"))?
            .to_string();
        let models_obj = res.get("models");
        let models = models_obj
            .and_then(|m| m.get("availableModels"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|m| {
                        Some(HarnessModel {
                            id: m.get("modelId")?.as_str()?.to_string(),
                            name: m.get("name").and_then(Value::as_str).map(str::to_string),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let current_model_id = models_obj
            .and_then(|m| m.get("currentModelId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(AcpNewSession {
            session_id,
            models,
            current_model_id,
        })
    }

    /// Send a prompt turn to an existing ACP session.
    pub async fn prompt(
        &self,
        session_id: &str,
        text: &str,
        timeout: Duration,
    ) -> Result<Value, AcpError> {
        let res = self
            .request(
                "session/prompt",
                json!({
                    "sessionId": session_id,
                    "prompt": [{ "type": "text", "text": text }],
                }),
                timeout,
            )
            .await?;
        let _ = self.events_tx.try_send(AcpEvent::Done {
            stop_reason: res
                .get("stopReason")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
        Ok(res)
    }

    /// Gracefully terminate the ACP child process so no orphans remain.
    pub async fn shutdown(&self) {
        let mut child = self.child.lock().await;
        if let Ok(None) = child.try_wait() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        }
    }
}

async fn write_frame(stdin: &Mutex<ChildStdin>, frame: &Value) {
    if let Ok(mut bytes) = serde_json::to_vec(frame) {
        bytes.push(b'\n');
        let mut w = stdin.lock().await;
        let _ = w.write_all(&bytes).await;
        let _ = w.flush().await;
    }
}

/// Hand a permission request to the person and turn their answer into the ACP reply: the
/// agent's own "allow once" or "reject once" option, or `cancelled` when nobody answered.
async fn ask_person(handler: &mpsc::Sender<PermissionAsk>, id: &Value, params: &Value) -> Value {
    let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
    let title = tool_call
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("use a tool")
        .to_string();
    let kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (tx, rx) = oneshot::channel();
    let asked = handler
        .send(PermissionAsk {
            title,
            kind,
            tool_call,
            reply: tx,
        })
        .await
        .is_ok();
    let allow = if asked { rx.await.ok() } else { None };
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let pick = |wanted: &[&str]| {
        wanted.iter().find_map(|k| {
            options
                .iter()
                .find(|o| o.get("kind").and_then(Value::as_str) == Some(k))
                .and_then(|o| o.get("optionId").and_then(Value::as_str))
                .map(str::to_string)
        })
    };
    let chosen = match allow {
        // Only ever "once": the person approved this one action, not every later one.
        Some(true) => pick(&["allow_once"]),
        Some(false) => pick(&["reject_once", "reject_always"]),
        None => None,
    };
    let outcome = match chosen {
        Some(option_id) => json!({ "outcome": "selected", "optionId": option_id }),
        None => json!({ "outcome": "cancelled" }),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } })
}

/// Answer a request the agent sent to us. Returns the JSON-RPC reply and an event to report.
fn answer_agent_request(method: &str, id: &Value, params: &Value) -> (Value, Option<AcpEvent>) {
    match method {
        "session/request_permission" => {
            let title = params
                .get("toolCall")
                .and_then(|t| t.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("a tool")
                .to_string();
            (
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "outcome": { "outcome": "cancelled" } },
                }),
                Some(AcpEvent::PermissionDeclined { title }),
            )
        }
        // We advertised no file-system or terminal capability, so these are not ours to serve.
        _ => (
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") },
            }),
            None,
        ),
    }
}

fn parse_notification(method: &str, params: &Value) -> Option<AcpEvent> {
    if method != "session/update" {
        return None;
    }
    let update = params.get("update")?;
    match update.get("sessionUpdate").and_then(Value::as_str)? {
        "agent_message_chunk" => update
            .get("content")
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
            .map(|t| AcpEvent::TextDelta {
                text: t.to_string(),
            }),
        "tool_call" => Some(AcpEvent::ToolCall {
            id: update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            name: update
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string(),
            // The spec names the input `rawInput`; Antigravity sends `args`.
            input: update
                .get("rawInput")
                .or_else(|| update.get("args"))
                .cloned()
                .unwrap_or(Value::Null),
        }),
        "tool_call_update" => {
            let status = update.get("status").and_then(Value::as_str)?;
            if status != "completed" && status != "failed" {
                return None;
            }
            Some(AcpEvent::ToolCallDone {
                id: update
                    .get("toolCallId")
                    .and_then(Value::as_str)?
                    .to_string(),
                status: status.to_string(),
            })
        }
        _ => None,
    }
}
