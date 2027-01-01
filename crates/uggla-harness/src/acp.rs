//! Generic ACP (Agent Client Protocol) JSON-RPC 2.0 transport over stdio.
//!
//! Security invariants:
//! - Stdout is strictly parsed as newline-delimited JSON-RPC 2.0 frames.
//! - Stderr is drained into debug logs only; never mixed with protocol frames.
//! - No OAuth tokens, cookies, or keyring files are read, stored, or logged.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc, oneshot, watch};

use crate::claude_cli::{self, CliLink};
use crate::codex::{self, CodexLink};
use crate::confine::{self, Confine};
use crate::quota;
use crate::tree::{KillOnDrop, MARK_ENV, Proc, Tree};
use crate::usage::{Ledger, TurnUsage};

/// Specification for spawning an ACP subprocess.
#[derive(Debug, Clone, Default)]
pub struct AcpSpawnSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
    /// Which protocol the program speaks.
    pub dialect: Dialect,
    /// What the program may touch; the rest of the computer is hidden from it. `None` only for
    /// tests: every adapter sets it.
    pub confine: Option<Confine>,
}

/// The protocol of a harness program. They differ in few places, all of them in this file and in
/// [`crate::codex`] and [`crate::claude_cli`]; the rest of Uggla sees one kind of client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Dialect {
    /// ACP as Antigravity speaks it.
    #[default]
    Acp,
    /// ACP as `claude-agent-acp` speaks it: other `_meta`, and a request to steer a turn.
    Claude,
    /// Codex's own app-server protocol.
    Codex,
    /// The installed `claude` program itself, with the person's own sign-in.
    ClaudeCli,
}

/// Where the person finishes a sign-in, and the code to type there if there is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInLink {
    pub url: String,
    pub code: Option<String>,
}

/// Model descriptor reported dynamically by an ACP handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessModel {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What a session offers to choose from, and what it is set to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelMenu {
    pub models: Vec<HarnessModel>,
    /// Reasoning efforts, such as "low" and "high".
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// The models came as a session option, so one is chosen that way too.
    #[serde(default)]
    pub by_option: bool,
    /// What the program calls its option for the effort.
    #[serde(default)]
    pub effort_option: Option<String>,
    /// The efforts of each model, where the program lists them for all at once. "default" stands
    /// for no choice.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub efforts_by_model: BTreeMap<String, Vec<String>>,
}

impl ModelMenu {
    /// The efforts there are with `model`.
    #[must_use]
    pub fn efforts_for(&self, model: Option<&str>) -> &[String] {
        self.efforts_by_model
            .get(model.unwrap_or("default"))
            .unwrap_or(&self.efforts)
    }

    /// The name the chosen model is counted under.
    fn label(&self) -> Option<String> {
        let model = self.model.clone()?;
        Some(match &self.effort {
            Some(effort) if !model.ends_with(effort.as_str()) => format!("{model} ({effort})"),
            _ => model,
        })
    }
}

/// The model a person chose. `None` leaves it to the harness.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelChoice {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// A picture that goes with a prompt.
#[derive(Clone, PartialEq, Eq)]
pub struct PromptImage {
    pub mime_type: String,
    pub data_base64: String,
}

impl std::fmt::Debug for PromptImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PromptImage({}, {} bytes)",
            self.mime_type,
            self.data_base64.len()
        )
    }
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
    /// Reasoning efforts the session offers.
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub current_effort: Option<String>,
    /// The models came from `configOptions`.
    #[serde(default)]
    pub by_option: bool,
    #[serde(default)]
    pub effort_option: Option<String>,
    #[serde(default)]
    pub efforts_by_model: BTreeMap<String, Vec<String>>,
}

impl AcpNewSession {
    #[must_use]
    pub fn menu(&self) -> ModelMenu {
        ModelMenu {
            models: self.models.clone(),
            efforts: self.efforts.clone(),
            model: self.current_model_id.clone(),
            effort: self.current_effort.clone(),
            by_option: self.by_option,
            effort_option: self.effort_option.clone(),
            efforts_by_model: self.efforts_by_model.clone(),
        }
    }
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
    /// The program says that its provider refuses it, and may go on trying by itself.
    ProviderTrouble {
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
    #[error("{}", rpc_text(*code, message, data.as_ref()))]
    Rpc {
        code: i64,
        message: String,
        /// What the program adds for other programs to read.
        data: Option<Value>,
    },
    #[error("ACP request timed out after {0:?}")]
    Timeout(Duration),
    #[error("ACP process closed unexpectedly")]
    Closed,
    #[error("ACP serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("ACP agent reply was missing `{0}`")]
    BadReply(&'static str),
    /// Something the person set up has to be put right first.
    #[error("{0}")]
    Setup(String),
    /// The program's provider refused it a moment ago (see `HarnessManager::provider_refused`).
    #[error(
        "it is paused for another {} s, because its provider refused it: {why}",
        left.as_secs().max(1)
    )]
    Paused { left: Duration, why: String },
}

/// The longest explanation from an error's `data` that is shown.
const DETAIL_CHARS: usize = 300;

fn rpc_text(code: i64, message: &str, data: Option<&Value>) -> String {
    let detail = data
        .and_then(|d| {
            d.as_str().or_else(|| {
                [
                    "/details",
                    "/detail",
                    "/message",
                    "/error/message",
                    "/error",
                ]
                .iter()
                .find_map(|p| d.pointer(p)?.as_str())
            })
        })
        .map(str::trim)
        .filter(|d| !d.is_empty() && !message.contains(*d));
    match detail {
        Some(d) => {
            let d: String = d.chars().take(DETAIL_CHARS).collect();
            format!("{message}: {d} (error {code})")
        }
        None => format!("{message} (error {code})"),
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

/// How far gone a program is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Life {
    Alive,
    /// It no longer answers: it ended, or closed its output.
    Closed,
    /// It and all it started have ended.
    Ended,
}

/// Live ACP subprocess connection reusable across turns in a session. Dropping it ends the program
/// and all it started.
pub struct AcpClient {
    tree: Arc<Tree>,
    kill: watch::Sender<bool>,
    life: Arc<watch::Sender<Life>>,
    ledger: Arc<std::sync::Mutex<Ledger>>,
    /// The permission mode the session is in, as last reported.
    mode: Arc<watch::Sender<Option<String>>>,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending: Arc<Mutex<PendingMap>>,
    events_rx: Mutex<Option<mpsc::Receiver<AcpEvent>>>,
    events_tx: mpsc::Sender<AcpEvent>,
    permissions: PermissionHandler,
    dialect: Dialect,
    codex: Arc<CodexLink>,
    cli: Arc<CliLink>,
    /// The last sign-in link the program gave, on its error stream or in an answer.
    link: Arc<watch::Sender<Option<SignInLink>>>,
    takes_images: AtomicBool,
}

impl AcpClient {
    /// Spawn a new ACP subprocess and start background stdout/stderr readers.
    pub async fn spawn(spec: &AcpSpawnSpec) -> Result<Arc<Self>, AcpError> {
        let mut cmd = confine::command(spec).map_err(AcpError::Spawn)?;
        let mark = uuid::Uuid::new_v4().to_string();
        cmd.env(MARK_ENV, &mark);
        lead_a_group(&mut cmd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        let mut child = cmd.spawn().map_err(AcpError::Spawn)?;
        let stdin = child.stdin.take().ok_or(AcpError::MissingPipe)?;
        let stdout = child.stdout.take().ok_or(AcpError::MissingPipe)?;
        let stderr = child.stderr.take();
        let tree = Arc::new(Tree::new(child.id().ok_or(AcpError::Closed)?, mark));
        // From here on, whatever happens, nothing the program starts is left behind.
        let guard = KillOnDrop(Arc::clone(&tree));
        let secrets: Arc<Vec<String>> = Arc::new(secrets(&spec.env));

        let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
        // A long reply streams many small chunks; a full channel drops them.
        let (events_tx, events_rx) = mpsc::channel(4096);
        let permissions: PermissionHandler = Arc::new(std::sync::Mutex::new(None));

        let stdin = Arc::new(Mutex::new(stdin));
        let client = Arc::new(Self {
            tree: Arc::clone(&tree),
            kill: watch::Sender::new(false),
            life: Arc::new(watch::Sender::new(Life::Alive)),
            ledger: Arc::default(),
            mode: Arc::new(watch::Sender::new(None)),
            stdin: Arc::clone(&stdin),
            next_id: AtomicU64::new(1),
            pending: Arc::clone(&pending),
            events_rx: Mutex::new(Some(events_rx)),
            events_tx: events_tx.clone(),
            permissions: Arc::clone(&permissions),
            dialect: spec.dialect,
            codex: Arc::new(CodexLink::default()),
            cli: Arc::new(CliLink::new(spec.cwd.as_deref())),
            link: Arc::new(watch::Sender::new(None)),
            takes_images: AtomicBool::new(false),
        });

        // Drain stdout strictly as JSON-RPC 2.0 frames.
        let pending_reader = Arc::clone(&pending);
        let events_reader = events_tx.clone();
        let stdin_reader = Arc::clone(&stdin);
        let permissions_reader = Arc::clone(&permissions);
        let codex_reader = Arc::clone(&client.codex);
        let cli_reader = Arc::clone(&client.cli);
        let is_codex = spec.dialect == Dialect::Codex;
        let is_cli = spec.dialect == Dialect::ClaudeCli;
        // Only Antigravity goes on by itself for long after its provider refused it.
        let is_agy = spec.dialect == Dialect::Acp;
        let life_reader = Arc::clone(&client.life);
        let ledger_reader = Arc::clone(&client.ledger);
        let mode_reader = Arc::clone(&client.mode);
        let secrets_reader = Arc::clone(&secrets);
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            let mut line_begins = true;
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    tracing::debug!("ignoring non-JSON-RPC line from ACP stdout");
                    continue;
                };
                if is_cli {
                    let step = cli_reader.frame(&frame);
                    if let Some(usage) = &step.usage
                        && let Ok(mut ledger) = ledger_reader.lock()
                    {
                        ledger.update(usage);
                    }
                    for event in step.events {
                        let _ = events_reader.try_send(event);
                    }
                    if let Some((id, result)) = step.answered
                        && let Some(sender) = pending_reader.lock().await.remove(&id)
                    {
                        let _ = sender.send(result);
                    }
                    if let Some(reply) = step.reply {
                        write_frame(&stdin_reader, &reply).await;
                    }
                    if let Some(ask) = step.ask {
                        let handler = permissions_reader
                            .lock()
                            .ok()
                            .and_then(|h| h.as_ref().cloned());
                        let (stdin, events) = (Arc::clone(&stdin_reader), events_reader.clone());
                        tokio::spawn(async move {
                            let allow = match handler {
                                Some(h) => ask_person(&h, ask.tool_call.clone()).await,
                                None => {
                                    let title = ask.tool_call["title"].as_str();
                                    let title = title.unwrap_or("a tool").to_string();
                                    let _ = events.try_send(AcpEvent::PermissionDeclined { title });
                                    None
                                }
                            };
                            write_frame(&stdin, &claude_cli::decision(&ask, allow)).await;
                        });
                    }
                    if let Some(over) = step.over {
                        over.tell();
                    }
                    continue;
                }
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
                    if is_codex {
                        let reply = match codex_reader.request(method, params) {
                            codex::Request::Ask(ask) => {
                                let (id, stdin) = (id.clone(), Arc::clone(&stdin_reader));
                                tokio::spawn(async move {
                                    let allow = match handler {
                                        Some(h) => ask_person(&h, ask.tool_call).await,
                                        None => Some(false),
                                    };
                                    let reply = json!({ "jsonrpc": "2.0", "id": id,
                                                        "result": codex::decision(allow) });
                                    write_frame(&stdin, &reply).await;
                                });
                                continue;
                            }
                            codex::Request::Answer(result) => {
                                json!({ "jsonrpc": "2.0", "id": id, "result": result })
                            }
                            codex::Request::Unknown => method_not_found(id, method),
                        };
                        write_frame(&stdin_reader, &reply).await;
                        continue;
                    }
                    if method == "session/request_permission"
                        && let Some(handler) = handler
                    {
                        // Wait for the person in a task of its own, so the agent's other
                        // messages keep flowing while the question is open.
                        let (id, params) = (id.clone(), params.clone());
                        let stdin = Arc::clone(&stdin_reader);
                        tokio::spawn(async move {
                            let reply = decide_permission(&handler, &id, &params).await;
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
                    line_begins = true;
                    let tx = pending_reader.lock().await.remove(&id);
                    if let Some(sender) = tx {
                        if let Some(err) = frame.get("error") {
                            let _ = sender.send(Err(rpc_error(err, &secrets_reader)));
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
                    let event = if is_codex {
                        codex_reader.notification(method, params)
                    } else {
                        if let Some(update) = params.get("update") {
                            if let Ok(mut ledger) = ledger_reader.lock() {
                                ledger.update(update);
                            }
                            if let Some(mode) = mode_in_update(update) {
                                mode_reader.send_replace(Some(mode));
                            }
                        }
                        let event = parse_notification(method, params);
                        if is_agy {
                            provider_trouble(event, params, &mut line_begins)
                        } else {
                            event
                        }
                    };
                    if let Some(event) = event {
                        let _ = events_reader.try_send(event);
                    }
                }
            }
            // Process stdout closed: fail all pending requests cleanly.
            hang_up(&life_reader, &codex_reader, &cli_reader, &pending_reader).await;
        });
        tokio::spawn(watch_over(
            child,
            guard,
            reader,
            client.kill.subscribe(),
            Arc::clone(&client.life),
            (Arc::clone(&client.codex), Arc::clone(&client.cli)),
            pending,
        ));

        // Route stderr safely to diagnostic logs only.
        if let Some(err_stream) = stderr {
            let link = Arc::clone(&client.link);
            tokio::spawn(async move {
                let mut lines = BufReader::new(err_stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(found) = sign_in_link(&line) {
                        link.send_replace(Some(found));
                        // Such a link can carry a one-time code, so it is not logged.
                        continue;
                    }
                    let mut safe: String = scrub(&line, &secrets).chars().take(512).collect();
                    if is_cli {
                        safe = claude_cli::without_account(&safe);
                    }
                    if is_agy && quota::is_provider_trouble(&line) {
                        let message = safe.trim().to_string();
                        let _ = events_tx.try_send(AcpEvent::ProviderTrouble { message });
                    }
                    tracing::debug!(target: "uggla_acp_stderr", "{safe}");
                }
            });
        }

        Ok(client)
    }

    /// Whether the program can still answer.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        *self.life.borrow() >= Life::Closed
    }

    /// Waits until the program can no longer answer.
    pub async fn closed(&self) {
        let mut life = self.life.subscribe();
        let _ = life.wait_for(|l| *l >= Life::Closed).await;
    }

    /// Every process of this program that is running now. Empty where that cannot be told.
    #[must_use]
    pub fn processes(&self) -> HashSet<Proc> {
        self.tree.members()
    }

    /// What was used since the last call, as the program reported it.
    #[must_use]
    pub fn take_usage(&self) -> Option<TurnUsage> {
        self.ledger.lock().ok()?.take()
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

    /// The sign-in links this program gives, as they come.
    pub fn sign_in_links(&self) -> watch::Receiver<Option<SignInLink>> {
        self.link.subscribe()
    }

    /// Whether the program takes Uggla's tools only when a session opens, so their token has to
    /// last as long as the session. Antigravity is given a new one for each turn instead.
    #[must_use]
    pub fn token_per_session(&self) -> bool {
        self.dialect != Dialect::Acp
    }

    /// Hand a message to the turn that is running. `false` when this program cannot take one, or
    /// the turn is just ending.
    pub async fn steer(&self, session_id: &str, text: &str) -> bool {
        const STEER_TIMEOUT: Duration = Duration::from_secs(10);
        let sent = match self.dialect {
            Dialect::Acp => return false,
            Dialect::ClaudeCli => {
                let id = uuid::Uuid::new_v4().to_string();
                if !self.cli.add(&id) {
                    return false;
                }
                let sent = self.send(&claude_cli::user_message(&id, text, &[])).await;
                if sent.is_err() {
                    self.cli.take_back(&id);
                }
                return sent.is_ok();
            }
            Dialect::Claude => {
                self.request(
                    "_session/steering",
                    json!({
                        "sessionId": session_id,
                        "prompt": [{ "type": "text", "text": text }],
                        // Refuse rather than start a turn nobody is reading.
                        "_meta": { "steering": { "idleBehavior": "promptRequired" } },
                    }),
                    STEER_TIMEOUT,
                )
                .await
            }
            Dialect::Codex => {
                let Some(turn) = self.codex.turn_id() else {
                    return false;
                };
                self.request(
                    "turn/steer",
                    json!({
                        "threadId": session_id,
                        "expectedTurnId": turn,
                        "input": codex_input(text),
                    }),
                    STEER_TIMEOUT,
                )
                .await
            }
        };
        match sent {
            Ok(reply) => reply.get("outcome").and_then(Value::as_str) != Some("promptRequired"),
            Err(err) => {
                tracing::debug!(%err, "the running turn did not take a new message");
                false
            }
        }
    }

    /// Ask the agent to stop the turn running in `session_id` (`session/cancel`, a notification).
    /// The agent then answers the pending `session/prompt` with `stopReason: "cancelled"`.
    pub async fn cancel(&self, session_id: &str) -> Result<(), AcpError> {
        if self.dialect == Dialect::Codex {
            let Some(turn) = self.codex.turn_id() else {
                return Ok(());
            };
            return self
                .request(
                    "turn/interrupt",
                    json!({ "threadId": session_id, "turnId": turn }),
                    Duration::from_secs(10),
                )
                .await
                .map(|_| ());
        }
        if self.dialect == Dialect::ClaudeCli {
            if self.cli.interrupt() {
                let receipt = self
                    .control(claude_cli::interrupt(), CONTROL_TIMEOUT)
                    .await?;
                self.cli.interrupted(&receipt);
            }
            return Ok(());
        }
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id },
        }))
        .await
    }

    async fn send(&self, payload: &Value) -> Result<(), AcpError> {
        let mut line = serde_json::to_vec(payload)?;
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
        self.ask_program(
            timeout,
            |id| json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
        )
        .await
    }

    /// Like [`Self::request`], for the installed `claude`.
    async fn control(&self, request: Value, timeout: Duration) -> Result<Value, AcpError> {
        self.ask_program(timeout, |id| {
            json!({ "type": "control_request", "request_id": claude_cli::request_id(id),
                    "request": request })
        })
        .await
    }

    /// Sends the request `payload` makes for an id, and waits for the answer with that id.
    async fn ask_program(
        &self,
        timeout: Duration,
        payload: impl FnOnce(u64) -> Value,
    ) -> Result<Value, AcpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        // Looked at after the request is noted down: whoever closes the client says so first and
        // then answers every request noted down, so none is left waiting.
        if self.is_closed() {
            self.pending.lock().await.remove(&id);
            return Err(AcpError::Closed);
        }

        if let Err(err) = self.send(&payload(id)).await {
            self.pending.lock().await.remove(&id);
            return Err(err);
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
        if self.dialect == Dialect::Codex {
            return self.initialize_codex(timeout).await;
        }
        if self.dialect == Dialect::ClaudeCli {
            // Its handshake takes the bot's instructions, so it comes with the session.
            self.takes_images.store(true, Ordering::Relaxed);
            return Ok(AcpInitInfo {
                agent_name: Some("claude".into()),
                ..AcpInitInfo::default()
            });
        }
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

        let images = result.pointer("/agentCapabilities/promptCapabilities/image");
        self.takes_images
            .store(images == Some(&Value::Bool(true)), Ordering::Relaxed);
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
        if self.dialect == Dialect::Codex {
            return self.sign_in_codex(method_id, timeout).await;
        }
        self.request("authenticate", json!({ "methodId": method_id }), timeout)
            .await
    }

    /// Set the model, the reasoning effort or both for `session_id`. Returns the menu as it is
    /// afterwards. What the session does not offer is left to the program: the choice may be from
    /// before an update, and not every model has every effort.
    pub async fn choose_model(
        &self,
        session_id: &str,
        choice: &ModelChoice,
        mut menu: ModelMenu,
        timeout: Duration,
    ) -> Result<ModelMenu, AcpError> {
        // The model first: which efforts there are can depend on it.
        if let Some(wanted) = &choice.model {
            if !menu.models.iter().any(|m| m.id == *wanted) {
                tracing::warn!("the chosen model is no longer offered; the harness uses its own");
            } else if self.dialect == Dialect::ClaudeCli {
                let request = json!({ "subtype": "set_model", "model": wanted });
                self.control(request, timeout).await?;
                menu.efforts = menu.efforts_for(Some(wanted)).to_vec();
                menu.model = Some(wanted.clone());
            } else if menu.by_option {
                self.set_option(session_id, "model", wanted, &mut menu, timeout)
                    .await?;
            } else {
                self.request(
                    "session/set_model",
                    json!({ "sessionId": session_id, "modelId": wanted }),
                    timeout,
                )
                .await?;
                menu.model = Some(wanted.clone());
            }
        }
        if let Some(wanted) = &choice.effort
            && menu.efforts.contains(wanted)
        {
            if self.dialect == Dialect::ClaudeCli {
                self.control(claude_cli::set_effort(wanted), timeout)
                    .await?;
                menu.effort = Some(wanted.clone());
            } else if let Some(option) = menu.effort_option.clone() {
                self.set_option(session_id, &option, wanted, &mut menu, timeout)
                    .await?;
            }
        }
        self.count_under(&menu);
        Ok(menu)
    }

    async fn set_option(
        &self,
        session_id: &str,
        option: &str,
        value: &str,
        menu: &mut ModelMenu,
        timeout: Duration,
    ) -> Result<(), AcpError> {
        let reply = self
            .request(
                "session/set_config_option",
                json!({ "sessionId": session_id, "configId": option, "value": value }),
                timeout,
            )
            .await?;
        if option == "model" {
            menu.model = Some(value.to_string());
        } else {
            menu.effort = Some(value.to_string());
        }
        read_options(&reply, menu);
        // Another model can come with another permission mode. It is looked at before each prompt.
        if let Some(mode) = option_value(&reply, MODE_OPTION) {
            self.mode.send_replace(Some(mode));
        }
        Ok(())
    }

    fn count_under(&self, menu: &ModelMenu) {
        let name = match self.dialect {
            Dialect::Acp => menu.label(),
            // Claude Code names the model again with each figure, without an effort.
            _ => menu.model.clone(),
        };
        if let Ok(mut ledger) = self.ledger.lock() {
            ledger.set_model(name);
        }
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
        let reply = self
            .request(
                "session/resume",
                json!({
                    "sessionId": session_id,
                    "cwd": cwd.to_string_lossy(),
                    "mcpServers": mcp_servers,
                }),
                timeout,
            )
            .await?;
        // What it does not say is asked for before the next prompt.
        self.mode.send_replace(mode_in_reply(&reply));
        Ok(())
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
        self.new_session_with(cwd, system_prompt_append, None, timeout)
            .await
    }

    /// Like [`Self::new_session`], and gives the session Uggla's own tools: `mcp` is the address
    /// of its MCP server and a token.
    pub async fn new_session_with(
        &self,
        cwd: &std::path::Path,
        system_prompt_append: Option<&str>,
        mcp: Option<(&str, &str)>,
        timeout: Duration,
    ) -> Result<AcpNewSession, AcpError> {
        if self.dialect == Dialect::Codex {
            return self
                .new_codex_thread(cwd, system_prompt_append, mcp, timeout)
                .await;
        }
        if self.dialect == Dialect::ClaudeCli {
            return self
                .new_cli_session(system_prompt_append, mcp, timeout)
                .await;
        }
        let servers = mcp.map_or_else(
            || json!([]),
            |(url, token)| crate::mcp_server::servers_json(url, token),
        );
        let mut params = json!({ "cwd": cwd.to_string_lossy(), "mcpServers": servers });
        if self.dialect == Dialect::Claude {
            params["_meta"] = crate::claude_code::session_meta(system_prompt_append);
        } else if let Some(text) = system_prompt_append {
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
        let mut menu = ModelMenu {
            models,
            model: models_obj
                .and_then(|m| m.get("currentModelId"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| option_value(&res, "model")),
            ..ModelMenu::default()
        };
        read_options(&res, &mut menu);
        self.count_under(&menu);
        if self.dialect == Dialect::Claude {
            self.mode.send_replace(mode_in_reply(&res));
            self.ask_first(&session_id, timeout).await?;
        }
        Ok(AcpNewSession {
            session_id,
            models: menu.models,
            current_model_id: menu.model,
            efforts: menu.efforts,
            current_effort: menu.effort,
            by_option: menu.by_option,
            effort_option: menu.effort_option,
            efforts_by_model: menu.efforts_by_model,
        })
    }

    /// Makes sure the session is in the permission mode that asks before an edit or a command.
    /// Claude Code may start in another, and leaves out a setting it refuses without a word, so
    /// only what it then reports counts. A session that cannot be put there must not be used.
    async fn ask_first(&self, session_id: &str, timeout: Duration) -> Result<(), AcpError> {
        let asks = || self.mode.borrow().as_deref() == Some(ASKING_MODE);
        if asks() {
            return Ok(());
        }
        let was = self.mode.borrow().clone();
        let set = self
            .request(
                "session/set_config_option",
                json!({ "sessionId": session_id, "configId": MODE_OPTION, "value": ASKING_MODE }),
                timeout,
            )
            .await;
        let refused = match set {
            Ok(reply) => {
                if let Some(mode) = option_value(&reply, MODE_OPTION) {
                    self.mode.send_replace(Some(mode));
                }
                None
            }
            Err(err @ (AcpError::Closed | AcpError::Io(_))) => return Err(err),
            Err(err) => Some(err),
        };
        if !asks() {
            // The older request answers nothing: the mode comes in a message of its own.
            let mut mode = self.mode.subscribe();
            let params = json!({ "sessionId": session_id, "modeId": ASKING_MODE });
            self.request("session/set_mode", params, timeout).await.ok();
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                mode.wait_for(|m| m.as_deref() == Some(ASKING_MODE)),
            )
            .await;
        }
        if asks() {
            return Ok(());
        }
        let why = refused.map_or_else(String::new, |e| format!(" ({e})"));
        Err(AcpError::Setup(format!(
            "it did not switch to the mode that asks before each edit and command, so Uggla does \
             not use it. It is in `{}`{why}.",
            was.as_deref().unwrap_or("a mode it did not name")
        )))
    }

    /// Send a prompt turn to an existing ACP session.
    pub async fn prompt(
        &self,
        session_id: &str,
        text: &str,
        timeout: Duration,
    ) -> Result<Value, AcpError> {
        self.prompt_with(session_id, text, &[], timeout).await
    }

    /// Like [`Self::prompt`], with pictures. They are left out for a program that takes none; the
    /// text still names the files.
    pub async fn prompt_with(
        &self,
        session_id: &str,
        text: &str,
        images: &[PromptImage],
        timeout: Duration,
    ) -> Result<Value, AcpError> {
        if let Ok(mut ledger) = self.ledger.lock() {
            ledger.prompt_begins();
        }
        if self.dialect == Dialect::Codex {
            return self.codex_turn(session_id, text, timeout).await;
        }
        if self.dialect == Dialect::ClaudeCli {
            return self.cli_turn(text, images, timeout).await;
        }
        if self.dialect == Dialect::Claude && self.mode.borrow().as_deref() != Some("plan") {
            // It may have changed since the session was opened. "plan" changes nothing at all.
            self.ask_first(session_id, SET_MODE_TIMEOUT).await?;
        }
        let mut blocks = vec![json!({ "type": "text", "text": text })];
        if self.takes_images.load(Ordering::Relaxed) {
            blocks.extend(images.iter().map(
                |i| json!({ "type": "image", "mimeType": i.mime_type, "data": i.data_base64 }),
            ));
        }
        let res = self
            .request(
                "session/prompt",
                json!({ "sessionId": session_id, "prompt": blocks }),
                timeout,
            )
            .await?;
        if let Ok(mut ledger) = self.ledger.lock() {
            ledger.answer(&res);
        }
        let _ = self.events_tx.try_send(AcpEvent::Done {
            stop_reason: res
                .get("stopReason")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
        Ok(res)
    }

    /// Opens the one session an installed `claude` has for as long as it runs.
    async fn new_cli_session(
        &self,
        instructions: Option<&str>,
        mcp: Option<(&str, &str)>,
        timeout: Duration,
    ) -> Result<AcpNewSession, AcpError> {
        let reply = self
            .control(claude_cli::handshake(instructions), timeout)
            .await?;
        let menu = claude_cli::read_handshake(&reply)?;
        self.cli.set_pays(claude_cli::pays_per_use(&reply));
        if let Some(server) = mcp {
            let set = self
                .control(claude_cli::set_servers(server), timeout)
                .await?;
            if set
                .get("errors")
                .and_then(Value::as_object)
                .is_some_and(|e| !e.is_empty())
            {
                tracing::warn!("claude did not take Uggla's tools");
            }
        }
        Ok(AcpNewSession {
            session_id: "claude".into(),
            models: menu.models,
            efforts: menu.efforts,
            efforts_by_model: menu.efforts_by_model,
            ..AcpNewSession::default()
        })
    }

    async fn cli_turn(
        &self,
        text: &str,
        images: &[PromptImage],
        timeout: Duration,
    ) -> Result<Value, AcpError> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut end = self.cli.begin(&id)?;
        self.send(&claude_cli::user_message(&id, text, images))
            .await?;
        let mut look = tokio::time::interval(Duration::from_secs(1));
        let over = tokio::time::sleep(timeout);
        tokio::pin!(over);
        let outcome = loop {
            tokio::select! {
                done = &mut end => break done.unwrap_or(Err(AcpError::Closed)),
                _ = look.tick() => self.cli.look(),
                () = &mut over => break Err(AcpError::Timeout(timeout)),
            }
        };
        if outcome.is_err() && !self.is_closed() {
            // It may still be trying, and the next turn must find it idle.
            let _ = self
                .control(claude_cli::interrupt(), Duration::from_secs(3))
                .await;
        }
        outcome
    }

    async fn initialize_codex(&self, timeout: Duration) -> Result<AcpInitInfo, AcpError> {
        let reply = self
            .request(
                "initialize",
                json!({
                    "clientInfo": {
                        "name": "uggla",
                        "title": "Uggla",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "capabilities": null,
                }),
                timeout,
            )
            .await?;
        write_frame(
            &self.stdin,
            &json!({ "jsonrpc": "2.0", "method": "initialized" }),
        )
        .await;
        // The key goes over the pipe, never on the command line or in the environment, where
        // the commands Codex runs could see it.
        if let Some(key) = codex::api_key() {
            self.request(
                "account/login/start",
                json!({ "type": "apiKey", "apiKey": key }),
                timeout,
            )
            .await?;
        }
        Ok(AcpInitInfo {
            protocol_version: None,
            agent_name: Some("codex".into()),
            agent_version: reply
                .get("userAgent")
                .and_then(Value::as_str)
                .map(str::to_string),
            auth_methods: Vec::new(),
            capabilities: Value::Null,
        })
    }

    async fn sign_in_codex(&self, method: &str, timeout: Duration) -> Result<Value, AcpError> {
        const STEP: Duration = Duration::from_secs(20);
        // With a key the sign-in was done when the program started.
        if method != codex::SIGN_IN_API_KEY {
            let done = self.codex.expect_login();
            let reply = self
                .request(
                    "account/login/start",
                    json!({ "type": "chatgptDeviceCode" }),
                    STEP,
                )
                .await?;
            let link = codex::device_link(&reply).ok_or(AcpError::BadReply("verificationUrl"))?;
            self.link.send_replace(Some(link));
            match tokio::time::timeout(timeout, done).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(message))) => {
                    return Err(AcpError::Rpc {
                        code: -32000,
                        message,
                        data: None,
                    });
                }
                Ok(Err(_)) => return Err(AcpError::Closed),
                Err(_) => return Err(AcpError::Timeout(timeout)),
            }
        }
        let account = self.codex_account(STEP).await?;
        let plan = match account.get("type").and_then(Value::as_str) {
            Some("apiKey") => "API key".to_string(),
            _ => account
                .get("planType")
                .and_then(Value::as_str)
                .map_or_else(|| "ChatGPT".to_string(), |p| format!("ChatGPT {p}")),
        };
        // The place other harnesses report the plan in.
        Ok(json!({ "_meta": { "antigravity": { "tier": { "name": plan } } } }))
    }

    /// The account Codex is signed in to, or "authentication required".
    async fn codex_account(&self, timeout: Duration) -> Result<Value, AcpError> {
        let reply = self
            .request("account/read", json!({ "refreshToken": false }), timeout)
            .await?;
        let needed = reply.get("requiresOpenaiAuth") != Some(&Value::Bool(false));
        match reply.get("account").filter(|a| !a.is_null()) {
            Some(account) => Ok(account.clone()),
            None if needed => Err(AcpError::Rpc {
                code: -32000,
                message: "Authentication required".into(),
                data: None,
            }),
            None => Ok(Value::Null),
        }
    }

    async fn new_codex_thread(
        &self,
        cwd: &std::path::Path,
        instructions: Option<&str>,
        mcp: Option<(&str, &str)>,
        timeout: Duration,
    ) -> Result<AcpNewSession, AcpError> {
        self.codex_account(timeout).await?;
        let params = codex::thread_params(cwd, instructions, mcp, crate::mcp_server::SERVER_NAME);
        let reply = self.request("thread/start", params, timeout).await?;
        // What Codex says it applied is what counts: a requirement set on this computer, or a
        // version that reads the request differently, must not leave it running unasked.
        if reply.get("approvalPolicy").and_then(Value::as_str) != Some(codex::APPROVAL_POLICY)
            || reply.pointer("/sandbox/type").and_then(Value::as_str) == Some("dangerFullAccess")
        {
            return Err(AcpError::BadReply(
                "the approval policy and sandbox Uggla asked for",
            ));
        }
        let session_id = reply
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or(AcpError::BadReply("thread.id"))?
            .to_string();
        // Only for show, so a slow or missing answer does not hold up the conversation.
        let models = self
            .request("model/list", json!({}), Duration::from_secs(5))
            .await
            .ok()
            .and_then(|r| r.get("data").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|m| {
                Some(HarnessModel {
                    id: m.get("id")?.as_str()?.to_string(),
                    name: m
                        .get("displayName")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                })
            })
            .collect();
        Ok(AcpNewSession {
            session_id,
            models,
            current_model_id: reply
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string),
            ..AcpNewSession::default()
        })
    }

    async fn codex_turn(
        &self,
        thread_id: &str,
        text: &str,
        timeout: Duration,
    ) -> Result<Value, AcpError> {
        let end = self.codex.expect_end();
        self.request(
            "turn/start",
            json!({ "threadId": thread_id, "input": codex_input(text) }),
            Duration::from_secs(60),
        )
        .await?;
        match tokio::time::timeout(timeout, end).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err(AcpError::Closed),
            Err(_) => Err(AcpError::Timeout(timeout)),
        }
    }

    /// Ends the program and every process it started, and waits until they have ended.
    pub async fn shutdown(&self) {
        self.kill.send_replace(true);
        let mut life = self.life.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(5), life.wait_for(|l| *l == Life::Ended))
            .await;
    }
}

/// The permission mode in which Claude Code asks before each edit and command.
const ASKING_MODE: &str = "default";
const MODE_OPTION: &str = "mode";
const CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
const SET_MODE_TIMEOUT: Duration = Duration::from_secs(10);

/// The value of a session's setting `id` in an answer or update that lists them.
fn option_value(v: &Value, id: &str) -> Option<String> {
    let options = v.get("configOptions")?.as_array()?;
    let option = options
        .iter()
        .find(|o| o.get("id").and_then(Value::as_str) == Some(id))?;
    Some(option.get("currentValue")?.as_str()?.to_string())
}

/// Read the models and reasoning efforts out of `configOptions`, where there are any.
fn read_options(reply: &Value, menu: &mut ModelMenu) {
    let Some(all) = reply.get("configOptions").and_then(Value::as_array) else {
        return;
    };
    if all.is_empty() {
        return;
    }
    // It lists all there is, and a model may have no efforts.
    menu.efforts.clear();
    menu.effort = None;
    menu.effort_option = None;
    for option in all {
        let is = |name: &str| {
            [option.get("id"), option.get("category")]
                .iter()
                .any(|v| v.and_then(Value::as_str) == Some(name))
        };
        let current = option
            .get("currentValue")
            .and_then(Value::as_str)
            .map(str::to_string);
        // The choices may be in groups.
        let choices: Vec<HarnessModel> = option
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|o| match o.get("options").and_then(Value::as_array) {
                Some(group) => group.iter().collect(),
                None => vec![o],
            })
            .filter_map(|o| {
                Some(HarnessModel {
                    id: o.get("value")?.as_str()?.to_string(),
                    name: o.get("name").and_then(Value::as_str).map(str::to_string),
                })
            })
            // Claude Code's name for "no choice", which the person has in any case.
            .filter(|o| o.id != "default")
            .collect();
        if is("model") && !choices.is_empty() {
            menu.models = choices;
            menu.model = current.or(menu.model.take());
            menu.by_option = true;
        } else if is("thought_level") {
            menu.efforts = choices.into_iter().map(|c| c.id).collect();
            menu.effort = current.filter(|e| e != "default");
            menu.effort_option = option.get("id").and_then(Value::as_str).map(str::to_string);
        }
    }
}

/// The mode in the answer that opens or resumes a session.
fn mode_in_reply(reply: &Value) -> Option<String> {
    option_value(reply, MODE_OPTION).or_else(|| {
        let mode = reply.pointer("/modes/currentModeId")?;
        Some(mode.as_str()?.to_string())
    })
}

fn mode_in_update(update: &Value) -> Option<String> {
    match update.get("sessionUpdate").and_then(Value::as_str)? {
        "current_mode_update" => Some(update.get("currentModeId")?.as_str()?.to_string()),
        "config_option_update" => option_value(update, MODE_OPTION),
        _ => None,
    }
}

/// Lets the program lead a process group, so the group can be ended as a whole and a Ctrl-C in
/// the server's terminal goes to the server alone.
#[cfg_attr(not(unix), allow(unused_variables))]
fn lead_a_group(cmd: &mut Command) {
    #[cfg(unix)]
    cmd.process_group(0);
}

/// Says that the program no longer answers, and tells everyone who waits for it.
async fn hang_up(
    life: &watch::Sender<Life>,
    codex: &CodexLink,
    cli: &CliLink,
    pending: &Mutex<PendingMap>,
) {
    life.send_if_modified(|l| {
        let alive = *l == Life::Alive;
        if alive {
            *l = Life::Closed;
        }
        alive
    });
    codex.closed();
    cli.closed();
    for (_, sender) in pending.lock().await.drain() {
        let _ = sender.send(Err(AcpError::Closed));
    }
}

/// Waits for the program to end, or ends it when told to or when its client is dropped, and then
/// ends whatever it left running.
async fn watch_over(
    mut child: Child,
    guard: KillOnDrop,
    reader: tokio::task::JoinHandle<()>,
    mut kill: watch::Receiver<bool>,
    life: Arc<watch::Sender<Life>>,
    (codex, cli): (Arc<CodexLink>, Arc<CliLink>),
    pending: Arc<Mutex<PendingMap>>,
) {
    let told = tokio::select! {
        _ = child.wait() => false,
        _ = kill.wait_for(|k| *k) => true,
    };
    if told {
        guard.0.kill();
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    guard.0.root_ended();
    guard.0.kill();
    // What it wrote last may still be on the way.
    let _ = tokio::time::timeout(Duration::from_millis(500), reader).await;
    hang_up(&life, &codex, &cli, &pending).await;
    life.send_replace(Life::Ended);
}

/// The values among the program's own variables that must never be shown.
fn secrets(env: &[(String, String)]) -> Vec<String> {
    env.iter()
        .filter(|(name, value)| {
            ["KEY", "TOKEN", "SECRET"].iter().any(|s| name.contains(s)) && value.len() >= 8
        })
        .map(|(_, value)| value.trim().to_string())
        .collect()
}

fn scrub(text: &str, secrets: &[String]) -> String {
    secrets
        .iter()
        .fold(text.to_string(), |t, s| t.replace(s.as_str(), "[key]"))
}

fn rpc_error(err: &Value, secrets: &[String]) -> AcpError {
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown ACP error");
    AcpError::Rpc {
        code: err.get("code").and_then(Value::as_i64).unwrap_or(-32603),
        message: scrub(message, secrets),
        data: err
            .get("data")
            .filter(|d| !d.is_null())
            .and_then(|d| serde_json::from_str(&scrub(&d.to_string(), secrets)).ok()),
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

fn codex_input(text: &str) -> Value {
    json!([{ "type": "text", "text": text, "text_elements": [] }])
}

fn method_not_found(id: &Value, method: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32601, "message": format!("Method not found: {method}") },
    })
}

/// A web address to sign in at, if a line the program printed has one.
fn sign_in_link(line: &str) -> Option<SignInLink> {
    let start = line.find("https://")?;
    let url: String = line[start..]
        .chars()
        .take_while(|c| {
            !c.is_whitespace() && !c.is_control() && !matches!(c, '"' | '\'' | '<' | '>')
        })
        .collect();
    let url = url.trim_end_matches(['.', ',', ')', ']']).to_string();
    let host = url["https://".len()..].split(['/', '?', '#']).next()?;
    let about_signing_in = host.starts_with("accounts.")
        || host.starts_with("auth.")
        || host.starts_with("login.")
        || ["/oauth", "/device", "/login", "/authorize"]
            .iter()
            .any(|p| url.contains(p));
    (about_signing_in && !host.contains('@')).then_some(SignInLink { url, code: None })
}

/// Ask the person about a tool call. `None` when nobody answered.
async fn ask_person(handler: &mpsc::Sender<PermissionAsk>, tool_call: Value) -> Option<bool> {
    let field = |key: &str| {
        tool_call
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let title = field("title").unwrap_or_else(|| "use a tool".into());
    let kind = field("kind");
    let (tx, rx) = oneshot::channel();
    handler
        .send(PermissionAsk {
            title,
            kind,
            tool_call,
            reply: tx,
        })
        .await
        .ok()?;
    rx.await.ok()
}

/// Turn the person's answer to a permission request into the ACP reply: the agent's own "allow
/// once" or "reject once" option, or `cancelled` when nobody answered.
async fn decide_permission(
    handler: &mpsc::Sender<PermissionAsk>,
    id: &Value,
    params: &Value,
) -> Value {
    let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
    let allow = ask_person(handler, tool_call).await;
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
        _ => (method_not_found(id, method), None),
    }
}

/// Antigravity's own notice that its provider refuses it, in place of `event`. Its answers and its
/// tools' output are not looked at beyond that notice: they may be about such errors.
///
/// `line_begins` says whether the next piece of the answer begins a line: in the middle of a
/// sentence the same words are part of the answer.
fn provider_trouble(
    event: Option<AcpEvent>,
    params: &Value,
    line_begins: &mut bool,
) -> Option<AcpEvent> {
    const SAID_OR_DONE: [&str; 8] = [
        "agent_message_chunk",
        "agent_thought_chunk",
        "user_message_chunk",
        "tool_call",
        "tool_call_update",
        "plan",
        "available_commands_update",
        "usage_update",
    ];
    let trouble = match &event {
        Some(AcpEvent::TextDelta { text }) => {
            let notice = *line_begins && quota::is_attempt_notice(text);
            *line_begins = text.ends_with('\n');
            notice.then(|| text.clone())
        }
        Some(_) => {
            *line_begins = true;
            None
        }
        None => {
            let update = params.get("update")?;
            let kind = update.get("sessionUpdate").and_then(Value::as_str)?;
            let text = update.to_string();
            (!SAID_OR_DONE.contains(&kind) && quota::is_provider_trouble(&text)).then_some(text)
        }
    };
    match trouble {
        Some(text) => Some(AcpEvent::ProviderTrouble {
            message: text.trim().chars().take(512).collect(),
        }),
        None => event,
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

#[cfg(test)]
mod link_tests {
    use super::sign_in_link;

    #[test]
    fn a_sign_in_link_is_found_and_other_links_are_not() {
        let found = sign_in_link("Open https://accounts.google.com/o/oauth2/auth?x=1&y=2. Then")
            .expect("a sign-in link");
        assert_eq!(
            found.url,
            "https://accounts.google.com/o/oauth2/auth?x=1&y=2"
        );
        assert!(sign_in_link("visit https://example.com/device to go on").is_some());
        assert!(sign_in_link("see https://example.com/docs").is_none());
        assert!(
            sign_in_link("http://accounts.google.com/").is_none(),
            "not https"
        );
        assert!(sign_in_link("https://auth.a@evil.example/login").is_none());
    }
}

#[cfg(test)]
mod reply_tests {
    use super::*;

    #[test]
    fn models_and_efforts_are_read_from_session_options_in_groups_or_not() {
        let mut menu = ModelMenu::default();
        read_options(&json!({ "models": {} }), &mut menu);
        assert_eq!(menu, ModelMenu::default());
        read_options(
            &json!({ "configOptions": [
                { "id": "mode", "currentValue": "default", "options": [{ "value": "plan" }] },
                { "id": "model", "currentValue": "b", "options": [
                    { "value": "a", "name": "A" },
                    { "group": "more", "options": [{ "value": "b", "name": "B" }] },
                ] },
                { "id": "x", "category": "thought_level", "currentValue": "low",
                  "options": [{ "value": "low" }, { "value": "high" }] },
            ] }),
            &mut menu,
        );
        let ids: Vec<_> = menu.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(menu.efforts, ["low", "high"]);
        assert_eq!(menu.model.as_deref(), Some("b"));
        assert_eq!(menu.effort.as_deref(), Some("low"));
        assert!(menu.by_option);
        assert_eq!(menu.effort_option.as_deref(), Some("x"));

        // As Claude Code answers when a model without efforts was chosen.
        read_options(
            &json!({ "configOptions": [{ "id": "model", "currentValue": "haiku", "options": [
                { "value": "default", "name": "Default (recommended)" }, { "value": "haiku" }] }] }),
            &mut menu,
        );
        assert_eq!(menu.models.len(), 1, "\"default\" is no model to choose");
        assert_eq!(menu.model.as_deref(), Some("haiku"));
        assert!(menu.efforts.is_empty() && menu.effort.is_none() && menu.effort_option.is_none());
    }
}
