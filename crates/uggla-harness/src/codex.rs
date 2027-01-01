//! Codex harness adapter over `codex app-server` (JSON-RPC on stdio).
//!
//! Codex does not speak ACP. Its app server has threads and turns instead of sessions and
//! prompts, answers `turn/start` at once and reports the end of the turn later, and asks for
//! approval with requests of its own. [`CodexLink`] keeps what is needed to present all of that
//! to the rest of Uggla as if it were ACP, so one chat bridge serves every harness.
//!
//! Safety: every thread starts with approval policy `untrusted` (Codex asks before anything but
//! a few commands it knows only read) and sandbox `workspace-write`, without network. Uggla
//! turns each request into an approval card and only ever answers "accept" (this once).
//!
//! Codex runs with a home folder of Uggla's own, so none of the person's Codex settings, rules or
//! plugins apply here. With an API key the key is kept in memory only
//! (`cli_auth_credentials_store = "ephemeral"`) and never written there.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::acp::{AcpAuthMethod, AcpError, AcpEvent, AcpSpawnSpec, Dialect, SignInLink};
use crate::confine::Confine;
use crate::{HarnessAdapter, HarnessDiscovery, discover_via_acp, find_on_path};

pub const CODEX_BIN_ENV: &str = "UGGLA_CODEX_BIN";

/// Codex asks before running anything it does not know to be harmless.
pub(crate) const APPROVAL_POLICY: &str = "untrusted";
/// What an approved command may still not do: write outside the workspace.
pub(crate) const SANDBOX: &str = "workspace-write";

pub(crate) const SIGN_IN_API_KEY: &str = "api-key";
pub(crate) const SIGN_IN_DEVICE: &str = "chatgpt-device";

/// The key Codex runs on, if the server has one for it.
pub(crate) fn api_key() -> Option<String> {
    ["CODEX_API_KEY", "OPENAI_API_KEY"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

#[derive(Debug, Default, Clone)]
pub struct CodexAdapter {
    binary_override: Option<PathBuf>,
}

impl CodexAdapter {
    #[must_use]
    pub fn new(binary_override: Option<PathBuf>) -> Self {
        Self { binary_override }
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(p) = &self.binary_override {
            return p.exists().then(|| p.clone());
        }
        if let Ok(path) = std::env::var(CODEX_BIN_ENV)
            && !path.trim().is_empty()
        {
            let p = PathBuf::from(path.trim());
            return p.exists().then_some(p);
        }
        find_on_path("codex")
    }
}

#[async_trait]
impl HarnessAdapter for CodexAdapter {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn name(&self) -> &'static str {
        "Codex"
    }

    fn install_command(&self) -> &'static str {
        "npm install -g @openai/codex"
    }

    fn api_key_env_hint(&self) -> &'static str {
        "OPENAI_API_KEY"
    }

    fn has_api_key(&self) -> bool {
        api_key().is_some()
    }

    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        let Some(program) = self.resolve_binary() else {
            return Err(AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "codex binary not found on PATH",
            )));
        };
        let home = crate::private_dir("codex-home").map_err(AcpError::Spawn)?;
        let mut args = vec!["app-server".to_string()];
        if self.has_api_key() {
            args.extend([
                "-c".into(),
                "cli_auth_credentials_store=\"ephemeral\"".into(),
            ]);
        }
        Ok(AcpSpawnSpec {
            program,
            args,
            env: vec![("CODEX_HOME".into(), home.to_string_lossy().into_owned())],
            cwd: None,
            dialect: Dialect::Codex,
            confine: Some(Confine {
                writable: vec![home, crate::default_workspace().map_err(AcpError::Spawn)?],
                readable: Vec::new(),
                nests_seatbelt: true,
                open_by_default: false,
            }),
        })
    }

    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        discover_via_acp(
            self.spawn_spec(),
            timeout,
            "Install the Codex CLI (`codex`) and make sure it is on PATH.",
        )
        .await
    }

    fn sign_in_method(&self, shared: bool, _offered: &[AcpAuthMethod]) -> Result<String, String> {
        if self.has_api_key() {
            return Ok(SIGN_IN_API_KEY.into());
        }
        if shared {
            return Err(
                "Codex needs an OpenAI API key on a shared server. Set OPENAI_API_KEY for the \
                 Uggla server."
                    .into(),
            );
        }
        // Codex signs the person in itself, with a code they enter on OpenAI's page. That works
        // when the server is on another computer too, where a browser redirect would not.
        Ok(SIGN_IN_DEVICE.into())
    }
}

/// An approval Codex waits for, in the form the person is asked, and how to answer it.
pub(crate) struct Ask {
    /// Shaped like an ACP `toolCall`: `title`, `kind`, `locations`, `content`, `rawInput`.
    pub tool_call: Value,
}

/// What a request from Codex calls for.
pub(crate) enum Request {
    /// A person decides; answer with [`decision`].
    Ask(Ask),
    /// Uggla answers by itself, always with the least it can say.
    Answer(Value),
    Unknown,
}

/// The answer to a command or file approval. `None`: nobody decided, so the turn stops.
pub(crate) fn decision(allow: Option<bool>) -> Value {
    json!({ "decision": match allow {
        // Never "acceptForSession": the person approved this one action.
        Some(true) => "accept",
        Some(false) => "decline",
        None => "cancel",
    } })
}

type TurnEnd = oneshot::Sender<Result<Value, AcpError>>;

/// What Uggla remembers about a running app server.
#[derive(Default)]
pub(crate) struct CodexLink {
    /// The turn that is running, once Codex has named it.
    turn_id: Mutex<Option<String>>,
    /// Told when that turn is over.
    end: Mutex<Option<TurnEnd>>,
    /// Told when a sign-in is over.
    login: Mutex<Option<oneshot::Sender<Result<(), String>>>>,
    /// Changes Codex announced, by item: its request to approve one names only the item.
    changes: Mutex<HashMap<String, Value>>,
    /// The latest "used up until" time, in Unix seconds, of a rate limit that is used up.
    limited_until: Mutex<Option<i64>>,
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

impl CodexLink {
    pub fn turn_id(&self) -> Option<String> {
        self.turn_id.lock().ok()?.clone()
    }

    /// Start waiting for the end of the next turn.
    pub fn expect_end(&self) -> oneshot::Receiver<Result<Value, AcpError>> {
        let (tx, rx) = oneshot::channel();
        if let Ok(mut id) = self.turn_id.lock() {
            *id = None;
        }
        if let Ok(mut end) = self.end.lock() {
            *end = Some(tx);
        }
        rx
    }

    pub fn expect_login(&self) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        if let Ok(mut slot) = self.login.lock() {
            *slot = Some(tx);
        }
        rx
    }

    /// The program is gone: whoever waits is told.
    pub fn closed(&self) {
        if let Ok(mut end) = self.end.lock()
            && let Some(tx) = end.take()
        {
            let _ = tx.send(Err(AcpError::Closed));
        }
        if let Ok(mut login) = self.login.lock() {
            login.take();
        }
    }

    pub fn request(&self, method: &str, params: &Value) -> Request {
        match method {
            "item/commandExecution/requestApproval" => Request::Ask(command_ask(params)),
            "item/fileChange/requestApproval" => {
                let changes = text(params, "itemId")
                    .and_then(|id| self.changes.lock().ok()?.get(id).cloned());
                Request::Ask(change_ask(params, changes.as_ref()))
            }
            // More access than the thread has is never handed out.
            "item/permissions/requestApproval" => {
                Request::Answer(json!({ "permissions": {}, "scope": "turn" }))
            }
            "item/tool/requestUserInput" => Request::Answer(json!({ "answers": {} })),
            "mcpServer/elicitation/request" => {
                Request::Answer(json!({ "action": "decline", "content": null, "_meta": null }))
            }
            "execCommandApproval" | "applyPatchApproval" => {
                Request::Answer(json!({ "decision": "denied" }))
            }
            _ => Request::Unknown,
        }
    }

    pub fn notification(&self, method: &str, params: &Value) -> Option<AcpEvent> {
        match method {
            "turn/started" => {
                let id = params.pointer("/turn/id")?.as_str()?.to_string();
                *self.turn_id.lock().ok()? = Some(id);
                None
            }
            "turn/completed" => {
                *self.turn_id.lock().ok()? = None;
                if let Ok(mut c) = self.changes.lock() {
                    c.clear();
                }
                let end = self.end.lock().ok()?.take()?;
                let _ = end.send(self.outcome(params.get("turn")?));
                None
            }
            "item/agentMessage/delta" => Some(AcpEvent::TextDelta {
                text: text(params, "delta")?.to_string(),
            }),
            "item/started" => {
                let item = params.get("item")?;
                let id = text(item, "id")?.to_string();
                if text(item, "type") == Some("fileChange")
                    && let Ok(mut c) = self.changes.lock()
                {
                    c.insert(id.clone(), item.clone());
                }
                let (name, input) = describe(item)?;
                Some(AcpEvent::ToolCall { id, name, input })
            }
            "item/completed" => {
                let item = params.get("item")?;
                match text(item, "type")? {
                    // Separate messages arrive with nothing between them.
                    "agentMessage" => Some(AcpEvent::TextDelta {
                        text: "\n\n".into(),
                    }),
                    _ => {
                        describe(item)?;
                        Some(AcpEvent::ToolCallDone {
                            id: text(item, "id")?.to_string(),
                            status: text(item, "status").unwrap_or("completed").to_string(),
                        })
                    }
                }
            }
            "account/login/completed" => {
                let done = self.login.lock().ok()?.take()?;
                let _ = done.send(if params.get("success") == Some(&Value::Bool(true)) {
                    Ok(())
                } else {
                    Err(text(params, "error")
                        .unwrap_or("the sign-in did not finish")
                        .to_string())
                });
                None
            }
            "account/rateLimits/updated" => {
                let limits = params.get("rateLimits")?;
                let until = ["primary", "secondary"]
                    .iter()
                    .filter_map(|w| limits.get(w))
                    .filter(|w| {
                        w.get("usedPercent")
                            .and_then(Value::as_f64)
                            .is_some_and(|p| p >= 100.0)
                    })
                    .filter_map(|w| w.get("resetsAt").and_then(Value::as_i64))
                    .max();
                *self.limited_until.lock().ok()? = until;
                None
            }
            _ => None,
        }
    }

    /// A finished turn as the answer to an ACP prompt.
    fn outcome(&self, turn: &Value) -> Result<Value, AcpError> {
        match text(turn, "status") {
            Some("completed") => Ok(json!({ "stopReason": "end_turn" })),
            Some("interrupted") => Ok(json!({ "stopReason": "cancelled" })),
            _ => {
                let error = turn.get("error").unwrap_or(&Value::Null);
                let mut message = text(error, "message")
                    .unwrap_or("the turn failed")
                    .to_string();
                let info = error.get("codexErrorInfo");
                let signed_out = info == Some(&json!("unauthorized"));
                // Codex tells when a limit ends in a message of its own, not in the error.
                if matches!(
                    info.and_then(Value::as_str),
                    Some("usageLimitExceeded" | "rateLimitExceeded")
                ) {
                    message.push_str(" (rate limit)");
                    if let Some(at) = self
                        .limited_until
                        .lock()
                        .ok()
                        .and_then(|u| *u)
                        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                    {
                        message
                            .push_str(&format!(" resets at {}", at.format("%Y-%m-%dT%H:%M:%SZ")));
                    }
                }
                Err(AcpError::Rpc {
                    code: if signed_out { -32000 } else { -32603 },
                    message,
                    data: None,
                })
            }
        }
    }
}

/// What to show for an item that is an action; `None` for text, reasoning and the like.
fn describe(item: &Value) -> Option<(String, Value)> {
    Some(match text(item, "type")? {
        "commandExecution" => (
            "Run command".into(),
            json!({ "command": item.get("command"), "cwd": item.get("cwd") }),
        ),
        "fileChange" => ("Change files".into(), json!({ "paths": paths(item) })),
        "mcpToolCall" => (
            format!(
                "{}: {}",
                text(item, "server").unwrap_or("mcp"),
                text(item, "tool").unwrap_or("tool")
            ),
            item.get("arguments").cloned().unwrap_or(Value::Null),
        ),
        "webSearch" => (
            "Search the web".into(),
            json!({ "query": item.get("query") }),
        ),
        _ => return None,
    })
}

fn paths(item: &Value) -> Vec<&str> {
    item.get("changes")
        .and_then(Value::as_array)
        .map(|c| c.iter().filter_map(|c| text(c, "path")).collect())
        .unwrap_or_default()
}

fn command_ask(params: &Value) -> Ask {
    let command = text(params, "command").unwrap_or("(Codex did not say which command)");
    let mut title = "Run a command".to_string();
    if let Some(host) = params
        .pointer("/networkApprovalContext/host")
        .and_then(Value::as_str)
    {
        title = format!("Connect to {host}");
    }
    if let Some(reason) = text(params, "reason").filter(|r| !r.trim().is_empty()) {
        title.push_str(&format!(": {}", reason.trim()));
    }
    Ask {
        tool_call: json!({
            "title": title,
            "kind": "execute",
            "rawInput": { "command": command, "cwd": params.get("cwd") },
        }),
    }
}

fn change_ask(params: &Value, item: Option<&Value>) -> Ask {
    let mut title = "Change files".to_string();
    if let Some(reason) = text(params, "reason").filter(|r| !r.trim().is_empty()) {
        title.push_str(&format!(": {}", reason.trim()));
    }
    let changes = item
        .and_then(|i| i.get("changes"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let deletes = changes
        .iter()
        .any(|c| c.pointer("/kind/type").and_then(Value::as_str) == Some("delete"));
    let content: Vec<Value> = changes
        .iter()
        .map(|c| json!({ "type": "diff", "path": c.get("path"), "newText": c.get("diff") }))
        .collect();
    let locations: Vec<Value> = changes
        .iter()
        .map(|c| json!({ "path": c.get("path") }))
        .collect();
    Ask {
        tool_call: json!({
            "title": title,
            "kind": if deletes { "delete" } else { "edit" },
            "locations": locations,
            "content": content,
        }),
    }
}

/// `thread/start` for a conversation. `mcp` is Uggla's own server: its address and token.
pub(crate) fn thread_params(
    cwd: &std::path::Path,
    instructions: Option<&str>,
    mcp: Option<(&str, &str)>,
    server_name: &str,
) -> Value {
    let mut config = serde_json::Map::new();
    if let Some((url, token)) = mcp {
        config.insert(
            "mcp_servers".into(),
            json!({ server_name: {
                "url": url,
                "http_headers": { "Authorization": format!("Bearer {token}") },
                // Uggla's server asks the person before every write by itself.
                "default_tools_approval_mode": "approve",
                // It waits for that answer inside the call.
                "tool_timeout_sec": 1_000,
            } }),
        );
    }
    json!({
        "cwd": cwd.to_string_lossy(),
        "approvalPolicy": APPROVAL_POLICY,
        "sandbox": SANDBOX,
        "developerInstructions": instructions,
        "config": config,
    })
}

pub(crate) fn device_link(reply: &Value) -> Option<SignInLink> {
    Some(SignInLink {
        url: text(reply, "verificationUrl")?.to_string(),
        code: text(reply, "userCode").map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_change_is_shown_with_what_it_would_write() {
        let link = CodexLink::default();
        let started = link.notification(
            "item/started",
            &json!({ "item": { "type": "fileChange", "id": "i1", "changes": [
                { "path": "/ws/a.txt", "kind": { "type": "add" }, "diff": "hello" } ] } }),
        );
        assert!(matches!(started, Some(AcpEvent::ToolCall { id, .. }) if id == "i1"));
        let Request::Ask(ask) = link.request(
            "item/fileChange/requestApproval",
            &json!({ "itemId": "i1", "threadId": "t", "turnId": "u" }),
        ) else {
            panic!("a change is for the person to decide")
        };
        assert_eq!(ask.tool_call["kind"], "edit");
        assert_eq!(ask.tool_call["content"][0]["newText"], "hello");
        assert_eq!(ask.tool_call["locations"][0]["path"], "/ws/a.txt");
    }

    #[test]
    fn an_answer_is_only_ever_for_this_once() {
        assert_eq!(decision(Some(true)), json!({ "decision": "accept" }));
        assert_eq!(decision(Some(false)), json!({ "decision": "decline" }));
        assert_eq!(decision(None), json!({ "decision": "cancel" }));
        let link = CodexLink::default();
        let Request::Answer(a) = link.request("item/permissions/requestApproval", &json!({}))
        else {
            panic!()
        };
        assert_eq!(a["permissions"], json!({}), "no extra access");
    }

    #[tokio::test]
    async fn a_used_up_limit_says_when_it_ends() {
        let link = CodexLink::default();
        let end = link.expect_end();
        link.notification(
            "account/rateLimits/updated",
            &json!({ "rateLimits": { "primary": { "usedPercent": 100, "resetsAt": 4_102_444_800_i64 } } }),
        );
        link.notification(
            "turn/completed",
            &json!({ "turn": { "id": "u", "status": "failed",
                "error": { "message": "You hit your limit", "codexErrorInfo": "usageLimitExceeded" } } }),
        );
        let err = end.await.unwrap().unwrap_err().to_string();
        assert!(crate::quota::is_quota_error(&err), "{err}");
        assert!(err.contains("resets at 2100-01-01T00:00:00Z"), "{err}");
    }
}
