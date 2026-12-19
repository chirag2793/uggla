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

/// Result of an ACP `initialize` handshake.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AcpInitInfo {
    pub protocol_version: Option<String>,
    pub authenticated: bool,
    pub models: Vec<HarnessModel>,
    pub capabilities: Value,
}

/// Streaming event emitted by an ACP session turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpEvent {
    TextDelta { text: String },
    ToolCall { name: String, input: Value },
    Status { message: String },
    Done { stop_reason: Option<String> },
    Error { message: String },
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
}

type PendingMap = HashMap<u64, oneshot::Sender<Result<Value, AcpError>>>;

/// Live ACP subprocess connection reusable across turns in a session.
pub struct AcpClient {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    next_id: AtomicU64,
    pending: Arc<Mutex<PendingMap>>,
    events_rx: Mutex<Option<mpsc::Receiver<AcpEvent>>>,
    events_tx: mpsc::Sender<AcpEvent>,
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
        let (events_tx, events_rx) = mpsc::channel(256);

        let client = Arc::new(Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            next_id: AtomicU64::new(1),
            pending: Arc::clone(&pending),
            events_rx: Mutex::new(Some(events_rx)),
            events_tx: events_tx.clone(),
        });

        // Drain stdout strictly as JSON-RPC 2.0 frames.
        let pending_reader = Arc::clone(&pending);
        let events_reader = events_tx.clone();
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

    /// Perform the ACP `initialize` handshake and parse dynamic capabilities/models.
    pub async fn initialize(&self, timeout: Duration) -> Result<AcpInitInfo, AcpError> {
        let result = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "1",
                    "clientInfo": {
                        "name": "uggla",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "capabilities": {},
                }),
                timeout,
            )
            .await?;

        let protocol_version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .map(str::to_string);
        let authenticated = result
            .get("authenticated")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let models = result
            .get("models")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        if let Some(id) = item.as_str() {
                            return Some(HarnessModel {
                                id: id.to_string(),
                                name: None,
                            });
                        }
                        let id = item.get("id")?.as_str()?;
                        let name = item.get("name").and_then(Value::as_str).map(str::to_string);
                        Some(HarnessModel {
                            id: id.to_string(),
                            name,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let capabilities = result.get("capabilities").cloned().unwrap_or(Value::Null);

        Ok(AcpInitInfo {
            protocol_version,
            authenticated,
            models,
            capabilities,
        })
    }

    /// Open a new ACP conversation session on the reused process.
    pub async fn new_session(
        &self,
        cwd: Option<&str>,
        timeout: Duration,
    ) -> Result<String, AcpError> {
        let params = match cwd {
            Some(path) => json!({ "cwd": path }),
            None => json!({}),
        };
        let res = self.request("session/new", params, timeout).await?;
        let session_id = res
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        Ok(session_id)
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

    /// Trigger the harness's built-in interactive authentication flow.
    pub async fn trigger_login(&self, timeout: Duration) -> Result<Value, AcpError> {
        self.request("auth/login", json!({}), timeout).await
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

fn parse_notification(method: &str, params: &Value) -> Option<AcpEvent> {
    match method {
        "session/update" => {
            let update = params.get("update").unwrap_or(params);
            let kind = update
                .get("sessionUpdate")
                .and_then(Value::as_str)
                .unwrap_or("");
            match kind {
                "agent_message_chunk" | "text_delta" => update
                    .get("content")
                    .and_then(|c| c.get("text").or(Some(c)))
                    .and_then(Value::as_str)
                    .map(|t| AcpEvent::TextDelta {
                        text: t.to_string(),
                    }),
                "tool_call" => Some(AcpEvent::ToolCall {
                    name: update
                        .get("title")
                        .or_else(|| update.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string(),
                    input: update.get("rawInput").cloned().unwrap_or(Value::Null),
                }),
                _ => update
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|t| AcpEvent::TextDelta {
                        text: t.to_string(),
                    }),
            }
        }
        "session/status" => {
            params
                .get("message")
                .and_then(Value::as_str)
                .map(|m| AcpEvent::Status {
                    message: m.to_string(),
                })
        }
        "session/error" => params
            .get("message")
            .and_then(Value::as_str)
            .map(|m| AcpEvent::Error {
                message: m.to_string(),
            }),
        _ => None,
    }
}
