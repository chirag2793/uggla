//! Translation between the installed `claude` program's own messages and what the rest of Uggla
//! expects from a harness.
//!
//! This is the path for a person who uses their own sign-in (`UGGLA_CLAUDE_OWN_LOGIN`). The
//! program is started as it is installed, with `--input-format stream-json` and
//! `--output-format stream-json`. Each line is one JSON message: ours (`user`,
//! `control_request`) and the program's (`assistant`, `stream_event`, `result`,
//! `control_request` and others).
//!
//! What must always hold here:
//! - Every tool asks Uggla. A hook that is registered in the handshake answers "ask" for each
//!   tool, so neither the program's own list of harmless commands nor an allow rule skips the
//!   question. If the program does not confirm that hook, it is not used. If a tool ran and Uggla
//!   was not asked, the session ends.
//! - What Uggla does not know or cannot read is refused.
//! - Account details are never kept. The handshake carries an email and an organization; only
//!   whether the account has a plan is looked at. Error texts are cleaned of both.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::acp::{AcpError, AcpEvent, HarnessModel, ModelMenu, PromptImage};
use crate::mcp_server::SERVER_NAME;

/// The tools the program may offer at all. Left out are the ones that plan work for later, change
/// the mode or talk to other sessions: nobody would be there to decide for them.
const TOOLS: &str = "Task,Bash,Edit,Glob,Grep,NotebookEdit,Read,WebFetch,WebSearch,Write";
const HOOK_ID: &str = "uggla-ask";
/// Longer than a card stays open.
const HOOK_TIMEOUT_SECS: u64 = 3_600;
/// Uggla's own tools wait for the person inside the call.
const MCP_TIMEOUT_MS: u64 = 1_000_000;
/// How long the answer to a message that was added to a turn may take to begin.
const NEXT_ANSWER: Duration = Duration::from_secs(20);

/// Set for the program so that a message cannot make it read files (`@path`) without asking, and
/// so that no command goes on after a turn.
pub(crate) const ENV: [(&str, &str); 3] = [
    ("CLAUDE_CODE_DISABLE_ATTACHMENTS", "1"),
    ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
];

fn settings() -> Value {
    json!({
        "autoMemoryEnabled": false,
        "permissions": {
            "disableBypassPermissionsMode": "disable",
            // In "auto" a model decides what needs asking, not the person.
            "disableAutoMode": "disable",
        },
    })
}

/// How the program is started. Nothing secret is among these: other programs on the computer can
/// read them.
pub(crate) fn args() -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
        "--permission-mode",
        "manual",
        // None of the person's or a project's settings: their allow rules and hooks would run
        // things unasked.
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--tools",
        TOOLS,
        "--settings",
    ]
    .map(String::from)
    .to_vec();
    args.push(settings().to_string());
    args
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// The handshake. The bot's instructions go here and not on the command line.
pub(crate) fn handshake(system_prompt: Option<&str>) -> Value {
    let mut request = json!({
        "subtype": "initialize",
        "hooks": { "PreToolUse": [{
            "hookCallbackIds": [HOOK_ID],
            // No answer means that the tool does not run.
            "onFailure": "block",
            "timeout": HOOK_TIMEOUT_SECS,
        }] },
    });
    if let Some(text) = system_prompt {
        request["appendSystemPrompt"] = json!(text);
    }
    request
}

/// Reads the answer to the handshake. An error when the program did not confirm that it asks
/// about every tool.
pub(crate) fn read_handshake(reply: &Value) -> Result<ModelMenu, AcpError> {
    let yes = |key: &str| reply.get(key) == Some(&Value::Bool(true));
    if !yes("hooks_applied")
        || !yes("hook_on_failure_supported")
        || text(reply, "current_permission_mode") != Some("default")
    {
        return Err(AcpError::Setup(
            "This version of Claude Code did not confirm that it asks Uggla before every tool, so \
             Uggla does not use it. Update it with `claude update` and try again."
                .into(),
        ));
    }
    let mut menu = ModelMenu::default();
    let mut efforts = BTreeMap::new();
    for model in reply
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = text(model, "value") else {
            continue;
        };
        let levels: Vec<String> = model
            .get("supportedEffortLevels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| Some(l.as_str()?.to_string()))
            .collect();
        efforts.insert(id.to_string(), levels);
        // Its name for "no choice", which the person has in any case.
        if id != "default" {
            menu.models.push(HarnessModel {
                id: id.to_string(),
                name: text(model, "displayName").map(str::to_string),
            });
        }
    }
    menu.efforts_by_model = efforts;
    menu.efforts = menu.efforts_for(None).to_vec();
    Ok(menu)
}

/// Whether the cost the program reports is money the account pays. With a plan it is only what
/// the same work would have cost with a key.
pub(crate) fn pays_per_use(reply: &Value) -> bool {
    let account = reply.get("account").unwrap_or(&Value::Null);
    text(account, "subscriptionType").is_none_or(|s| s.trim().is_empty())
        && text(account, "apiKeySource").is_some_and(|s| !matches!(s, "" | "none" | "oauth"))
}

/// Gives the program Uggla's own tools, over the pipe: the token in it stands for a run.
pub(crate) fn set_servers((url, token): (&str, &str)) -> Value {
    json!({ "subtype": "mcp_set_servers", "servers": { SERVER_NAME: {
        "type": "http",
        "url": url,
        "headers": { "Authorization": format!("Bearer {token}") },
        "timeout": MCP_TIMEOUT_MS,
        "alwaysLoad": true,
    } } })
}

pub(crate) fn set_effort(effort: &str) -> Value {
    let mut settings = settings();
    settings["effortLevel"] = json!(effort);
    json!({ "subtype": "apply_flag_settings", "settings": settings })
}

pub(crate) fn interrupt() -> Value {
    json!({ "subtype": "interrupt", "cancel_queued": true })
}

/// A message of the person's. `id` comes back with the answer to it.
pub(crate) fn user_message(id: &str, message: &str, images: &[PromptImage]) -> Value {
    // At the very start, "/" would name a command of the program's own.
    let message = if message.trim_start().starts_with('/') {
        format!("The person wrote:\n\n{message}")
    } else {
        message.to_string()
    };
    let mut content = vec![json!({ "type": "text", "text": message })];
    content.extend(images.iter().map(|i| {
        json!({ "type": "image", "source": {
            "type": "base64", "media_type": i.mime_type, "data": i.data_base64 } })
    }));
    json!({
        "type": "user",
        "uuid": id,
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
    })
}

/// `text` without email addresses and account ids, which the provider may put in an error.
pub(crate) fn without_account(text: &str) -> String {
    static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix) [a-z0-9._%+-]+ @ [a-z0-9-]+ (?:\.[a-z0-9-]+)+
                | \b [0-9a-f]{8} (?:-[0-9a-f]{4}){3} - [0-9a-f]{12} \b
                | \b (?:org|user|acct)[_-][a-z0-9]{8,} \b",
        )
        .expect("valid pattern")
    });
    ACCOUNT.replace_all(text, "[account]").into_owned()
}

/// A question of the program's that a person decides.
#[derive(Debug)]
pub(crate) struct Ask {
    pub request_id: String,
    /// What the tool is called with. It goes back unchanged with a yes.
    pub input: Value,
    /// Shaped like an ACP `toolCall`.
    pub tool_call: Value,
}

/// The answer to [`Ask`]. `None`: nobody decided.
pub(crate) fn decision(ask: &Ask, allow: Option<bool>) -> Value {
    let answer = match allow {
        // Without any rule for later: the person approved this one action.
        Some(true) => json!({ "behavior": "allow", "updatedInput": ask.input }),
        Some(false) => refusal("The person refused this. Do not try it another way."),
        None => refusal("Nobody was there to approve this."),
    };
    success(&ask.request_id, &answer)
}

fn refusal(why: &str) -> Value {
    json!({ "behavior": "deny", "message": why })
}

fn success(request_id: &str, response: &Value) -> Value {
    json!({ "type": "control_response", "response": {
        "subtype": "success", "request_id": request_id, "response": response } })
}

/// What a message from the program calls for.
#[derive(Default)]
pub(crate) struct Step {
    pub events: Vec<AcpEvent>,
    /// To be sent back at once.
    pub reply: Option<Value>,
    pub ask: Option<Ask>,
    /// An answer to a request of ours: its id and the result.
    pub answered: Option<(u64, Result<Value, AcpError>)>,
    /// The session's totals so far, for the [`crate::usage::Ledger`].
    pub usage: Option<Value>,
    /// The turn is over. To be told after all else in this step is handed on.
    pub over: Option<Over>,
}

type TurnEnd = oneshot::Sender<Result<Value, AcpError>>;

/// Who waits for the end of a turn, and how it ended.
pub(crate) struct Over(TurnEnd, Result<Value, AcpError>);

impl Over {
    pub fn tell(self) {
        let _ = self.0.send(self.1);
    }
}

#[derive(Default)]
struct State {
    /// Told when the turn is over.
    end: Option<TurnEnd>,
    over: Option<Over>,
    /// The messages of this turn that have no answer yet.
    waiting: Vec<String>,
    /// The program names the messages it answers, in this turn.
    names_them: bool,
    interrupted: bool,
    /// The turn has shown some text.
    said: bool,
    /// Answers whose text came piece by piece, so that it is not shown twice.
    streamed: HashSet<String>,
    /// An end that only counts if nothing more comes, and since when.
    held: Option<(Instant, Result<Value, AcpError>)>,
    /// Tool calls that Uggla was asked about and that have not ended.
    asked: HashSet<String>,
    /// Why the program must not be used any more.
    fault: Option<String>,
    /// When a used-up limit ends, in Unix seconds.
    limited_until: Option<i64>,
    /// The kind of error the last answer named.
    error: Option<String>,
    model: Option<String>,
    pays: bool,
}

/// What Uggla remembers about a running `claude`.
#[derive(Default)]
pub(crate) struct CliLink {
    state: Mutex<State>,
    cwd: PathBuf,
}

impl CliLink {
    pub fn new(cwd: Option<&Path>) -> Self {
        Self {
            state: Mutex::default(),
            cwd: cwd.map(Path::to_path_buf).unwrap_or_default(),
        }
    }

    pub fn set_pays(&self, pays: bool) {
        if let Ok(mut s) = self.state.lock() {
            s.pays = pays;
        }
    }

    /// A turn begins with the message `id`. The receiver is told when it is over.
    pub fn begin(&self, id: &str) -> Result<oneshot::Receiver<Result<Value, AcpError>>, AcpError> {
        let mut s = self.state.lock().map_err(|_| AcpError::Closed)?;
        if let Some(why) = &s.fault {
            return Err(AcpError::Setup(why.clone()));
        }
        let (tx, rx) = oneshot::channel();
        *s = State {
            end: Some(tx),
            waiting: vec![id.to_string()],
            limited_until: s.limited_until,
            model: s.model.take(),
            pays: s.pays,
            ..State::default()
        };
        Ok(rx)
    }

    /// One more message for the running turn. `false` when none is running.
    pub fn add(&self, id: &str) -> bool {
        let Ok(mut s) = self.state.lock() else {
            return false;
        };
        let takes = s.end.is_some() && !s.interrupted;
        if takes {
            s.waiting.push(id.to_string());
        }
        takes
    }

    /// The message could not be handed over after all.
    pub fn take_back(&self, id: &str) {
        if let Ok(mut s) = self.state.lock() {
            s.waiting.retain(|w| w != id);
        }
    }

    /// The turn is to stop. `false` when none is running.
    pub fn interrupt(&self) -> bool {
        self.state.lock().is_ok_and(|mut s| {
            s.interrupted = s.end.is_some();
            s.interrupted
        })
    }

    /// The program's receipt for a stop. A message it had not begun gets no answer at all.
    pub fn interrupted(&self, receipt: &Value) {
        let Ok(mut s) = self.state.lock() else {
            return;
        };
        let gone = strings(receipt, "cancelled");
        s.waiting.retain(|w| !gone.contains(&w.as_str()));
        if !gone.is_empty() && s.waiting.is_empty() {
            s.finish_now(Ok(cancelled()));
        }
    }

    /// Ends a turn for which nothing more came after an end that was held back.
    pub fn look(&self) {
        if let Ok(mut s) = self.state.lock()
            && s.held
                .as_ref()
                .is_some_and(|(since, _)| since.elapsed() >= NEXT_ANSWER)
            && let Some((_, outcome)) = s.held.take()
        {
            s.finish_now(outcome);
        }
    }

    /// The program is gone: whoever waits is told.
    pub fn closed(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.finish_now(Err(AcpError::Closed));
        }
    }

    /// Reads one message of the program's.
    pub fn frame(&self, frame: &Value) -> Step {
        let Ok(mut s) = self.state.lock() else {
            return Step::default();
        };
        let kind = text(frame, "type").unwrap_or_default();
        if matches!(kind, "assistant" | "stream_event" | "control_request") {
            s.held = None;
            s.names_them |= !answered_messages(frame).is_empty();
        }
        // A helper's own messages are not part of the answer.
        let main = frame.get("parent_tool_use_id").is_none_or(Value::is_null);
        let mut step = match kind {
            "control_response" => Step {
                answered: answer(frame),
                ..Step::default()
            },
            "control_request" => s.request(frame, &self.cwd),
            "stream_event" if main => s.streaming(frame.get("event").unwrap_or(&Value::Null)),
            "assistant" if main => s.assistant(frame),
            "user" => s.tool_results(frame, main),
            "result" => s.result(frame),
            "system" if text(frame, "subtype") == Some("api_retry") => {
                s.retrying(frame);
                Step::default()
            }
            "rate_limit_event" => {
                let info = frame.get("rate_limit_info").unwrap_or(&Value::Null);
                s.limited_until = (text(info, "status") == Some("rejected"))
                    .then(|| info.get("resetsAt").and_then(Value::as_i64))
                    .flatten();
                Step::default()
            }
            _ => Step::default(),
        };
        step.over = s.over.take();
        step
    }
}

fn cancelled() -> Value {
    json!({ "stopReason": "cancelled" })
}

fn strings<'a>(v: &'a Value, key: &str) -> Vec<&'a str> {
    v.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// The ids of our messages that this one answers.
fn answered_messages(frame: &Value) -> Vec<&str> {
    let mut ids = strings(frame, "user_message_uuids");
    if ids.is_empty() {
        ids.extend(text(frame, "user_message_uuid"));
    }
    ids
}

/// The id of a request of ours, as it goes to the program and comes back.
pub(crate) fn request_id(id: u64) -> String {
    format!("uggla-{id}")
}

fn answer(frame: &Value) -> Option<(u64, Result<Value, AcpError>)> {
    let response = frame.get("response")?;
    let id = text(response, "request_id")?
        .strip_prefix("uggla-")?
        .parse()
        .ok()?;
    let result = if text(response, "subtype") == Some("success") {
        Ok(response.get("response").cloned().unwrap_or(Value::Null))
    } else {
        Err(AcpError::Rpc {
            code: -32603,
            message: without_account(text(response, "error").unwrap_or("it refused the request")),
            data: None,
        })
    };
    Some((id, result))
}

fn blocks(frame: &Value) -> impl Iterator<Item = &Value> {
    frame
        .pointer("/message/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

impl State {
    fn finish(&mut self, outcome: Result<Value, AcpError>) {
        self.waiting.clear();
        self.held = None;
        if let Some(end) = self.end.take() {
            self.over = Some(Over(end, outcome));
        }
    }

    fn finish_now(&mut self, outcome: Result<Value, AcpError>) {
        self.finish(outcome);
        if let Some(over) = self.over.take() {
            over.tell();
        }
    }

    fn request(&mut self, frame: &Value, cwd: &Path) -> Step {
        let Some(id) = text(frame, "request_id") else {
            return Step::default();
        };
        let request = frame.get("request").unwrap_or(&Value::Null);
        let reply = match text(request, "subtype") {
            // Any other answer would leave the decision to the program's own rules.
            Some("hook_callback") => success(
                id,
                &json!({ "hookSpecificOutput": {
                    "hookEventName": "PreToolUse", "permissionDecision": "ask" } }),
            ),
            Some("can_use_tool") => {
                if let Some(call) = text(request, "tool_use_id") {
                    self.asked.insert(call.to_string());
                }
                match tool_call(request, cwd) {
                    Some(tool_call) => {
                        return Step {
                            ask: Some(Ask {
                                request_id: id.to_string(),
                                input: request.get("input").cloned().unwrap_or(Value::Null),
                                tool_call,
                            }),
                            ..Step::default()
                        };
                    }
                    None => success(
                        id,
                        &refusal("Uggla does not know this tool or could not read the request."),
                    ),
                }
            }
            _ => json!({ "type": "control_response", "response": {
                "subtype": "error", "request_id": id, "error": "Uggla does not do this." } }),
        };
        Step {
            reply: Some(reply),
            ..Step::default()
        }
    }

    fn say(&mut self, text: &str) -> Option<AcpEvent> {
        self.said |= !text.trim().is_empty();
        (!text.is_empty()).then(|| AcpEvent::TextDelta {
            text: text.to_string(),
        })
    }

    fn streaming(&mut self, event: &Value) -> Step {
        let shown = match text(event, "type") {
            Some("message_start") => {
                if let Some(id) = event.pointer("/message/id").and_then(Value::as_str) {
                    self.streamed.insert(id.to_string());
                }
                None
            }
            // Separate pieces arrive with nothing between them.
            Some("content_block_start")
                if self.said
                    && event.pointer("/content_block/type").and_then(Value::as_str)
                        == Some("text") =>
            {
                self.say("\n\n")
            }
            Some("content_block_delta") => event
                .pointer("/delta/text")
                .and_then(Value::as_str)
                .and_then(|t| self.say(t)),
            _ => None,
        };
        Step {
            events: shown.into_iter().collect(),
            ..Step::default()
        }
    }

    fn assistant(&mut self, frame: &Value) -> Step {
        self.error = text(frame, "error").map(str::to_string);
        let message = frame.get("message").unwrap_or(&Value::Null);
        let model = text(message, "model").filter(|m| !m.starts_with('<'));
        if let Some(model) = model {
            self.model = Some(model.to_string());
        }
        // An error the program words as an answer. The end of the turn tells it.
        let show = model.is_some()
            && self.error.is_none()
            && text(message, "id").is_none_or(|id| !self.streamed.contains(id));
        let mut events = Vec::new();
        for block in blocks(frame) {
            match text(block, "type") {
                Some("text") if show => {
                    if self.said {
                        events.extend(self.say("\n\n"));
                    }
                    events.extend(text(block, "text").and_then(|t| self.say(t)));
                }
                Some("tool_use") => events.push(AcpEvent::ToolCall {
                    id: text(block, "id").unwrap_or_default().to_string(),
                    name: title(
                        text(block, "name").unwrap_or("tool"),
                        block.get("input").unwrap_or(&Value::Null),
                    ),
                    input: block.get("input").cloned().unwrap_or(Value::Null),
                }),
                _ => {}
            }
        }
        Step {
            events,
            ..Step::default()
        }
    }

    fn tool_results(&mut self, frame: &Value, main: bool) -> Step {
        let mut events = Vec::new();
        for block in blocks(frame) {
            if text(block, "type") != Some("tool_result") {
                continue;
            }
            let id = text(block, "tool_use_id").unwrap_or_default();
            let failed = block.get("is_error") == Some(&Value::Bool(true));
            if !self.asked.remove(id) && !failed && !self.interrupted {
                let why = "Claude Code ran a tool without asking Uggla first, so Uggla stopped it. \
                           Check what it did before you go on.";
                tracing::error!("claude ran a tool without asking; ending it");
                self.fault = Some(why.into());
                self.finish(Err(AcpError::Setup(why.into())));
                break;
            }
            if main {
                events.push(AcpEvent::ToolCallDone {
                    id: id.to_string(),
                    status: if failed { "failed" } else { "completed" }.into(),
                });
            }
        }
        Step {
            events,
            ..Step::default()
        }
    }

    /// The program waits and tries again by itself. Where that cannot help, or takes until a limit
    /// ends, the turn ends now.
    fn retrying(&mut self, frame: &Value) {
        let status = frame.get("error_status").and_then(Value::as_u64);
        let until = frame
            .pointer("/usage_limit/resets_at")
            .and_then(Value::as_i64);
        if until.is_some() {
            self.limited_until = until;
        }
        if matches!(status, Some(401 | 403)) || until.is_some() {
            self.error = text(frame, "error").map(str::to_string);
            let message = match status {
                Some(status) => format!("API Error: {status}"),
                None => "usage limit reached".into(),
            };
            let err = self.failed(status, &message);
            self.finish(Err(err));
        }
    }

    fn result(&mut self, frame: &Value) -> Step {
        let mut step = Step {
            usage: self.totals(frame),
            ..Step::default()
        };
        if self.end.is_none() {
            return step;
        }
        let ids = answered_messages(frame);
        let before = self.waiting.len();
        self.waiting.retain(|w| !ids.contains(&w.as_str()));
        if !ids.is_empty() && self.waiting.len() == before {
            // It answers a message from before this turn.
            return step;
        }
        let outcome = self.outcome(frame);
        if outcome.is_ok() && !self.said && !self.interrupted {
            // The program itself answered, not the model.
            step.events
                .extend(text(frame, "result").and_then(|t| self.say(t)));
        }
        let unnamed = ids.is_empty() && self.names_them;
        if outcome.is_err() && !unnamed
            || self.interrupted
            || self.waiting.is_empty()
            || ids.is_empty() && !unnamed
        {
            self.finish(outcome);
        } else {
            self.held = Some((Instant::now(), outcome));
        }
        step
    }

    fn outcome(&self, frame: &Value) -> Result<Value, AcpError> {
        let stopped = text(frame, "terminal_reason").is_some_and(|r| r.starts_with("aborted"))
            || self.interrupted;
        if stopped {
            return Ok(cancelled());
        }
        let good = text(frame, "subtype") == Some("success")
            && frame.get("is_error") != Some(&Value::Bool(true));
        if good {
            return Ok(json!({ "stopReason": "end_turn" }));
        }
        let message = text(frame, "result")
            .map(str::to_string)
            .filter(|m| !m.trim().is_empty())
            .or_else(|| Some(strings(frame, "errors").join("; ")).filter(|m| !m.is_empty()))
            .or_else(|| text(frame, "subtype").map(str::to_string))
            .unwrap_or_else(|| "the turn failed".into());
        let status = frame
            .get("api_error_status")
            .and_then(Value::as_u64)
            .or_else(|| (text(frame, "api_error") == Some("no_credential")).then_some(401));
        Err(self.failed(status, &message))
    }

    fn failed(&self, status: Option<u64>, message: &str) -> AcpError {
        let named = self.error.as_deref().unwrap_or_default();
        let kind = match (status, named) {
            (Some(429), _) | (_, "rate_limit") => Some("rate_limit"),
            (_, "oauth_org_not_allowed") => Some("oauth_org_not_allowed"),
            (Some(401 | 403), _) | (_, "authentication_failed") => Some("authentication_failed"),
            _ => None,
        };
        let mut data = json!({});
        if let Some(kind) = kind {
            data["errorKind"] = json!(kind);
        }
        if kind == Some("rate_limit")
            && let Some(at) = self.limited_until
        {
            data["resetsAt"] = json!(at);
        }
        let mut message = without_account(message);
        if status == Some(403) && !message.contains("403") {
            message = format!("error 403: {message}");
        }
        AcpError::Rpc {
            code: -32603,
            message,
            data: Some(data),
        }
    }

    /// The session's totals in the form the ledger reads.
    fn totals(&self, frame: &Value) -> Option<Value> {
        let models = frame.get("modelUsage")?.as_object()?;
        let sum = |key: &str| -> u64 {
            models
                .values()
                .filter_map(|m| m.get(key).and_then(Value::as_u64))
                .sum()
        };
        let (input, output) = (sum("inputTokens"), sum("outputTokens"));
        let (read, written) = (sum("cacheReadInputTokens"), sum("cacheCreationInputTokens"));
        let mut update = json!({
            "sessionUpdate": "usage_update",
            "cumulativeUsage": {
                "inputTokens": input, "outputTokens": output,
                "cachedReadTokens": read, "cachedWriteTokens": written,
                "totalTokens": input + output + read + written,
            },
        });
        if let Some(model) = &self.model {
            update["_meta"] = json!({ "_claude/model": model });
        }
        if self.pays {
            update["cost"] = json!({ "amount": frame.get("total_cost_usd"), "currency": "USD" });
        }
        Some(update)
    }
}

/// What a tool does, in the words of an ACP `kind`. `None` for a tool Uggla does not know.
fn kind(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "Bash" => "execute",
        "Edit" | "Write" | "NotebookEdit" => "edit",
        "Read" => "read",
        "Glob" | "Grep" => "search",
        "WebFetch" | "WebSearch" => "fetch",
        "Task" | "Agent" => "think",
        _ if own_tool(tool).is_some() => "other",
        _ => return None,
    })
}

fn own_tool(tool: &str) -> Option<&str> {
    tool.strip_prefix("mcp__")?
        .strip_prefix(SERVER_NAME)?
        .strip_prefix("__")
}

fn title(tool: &str, input: &Value) -> String {
    let about = |verb: &str, key: &str| match text(input, key) {
        Some(v) => format!("{verb} {v}"),
        None => verb.to_string(),
    };
    match tool {
        "Bash" => "Run a command".into(),
        "Edit" => about("Edit", "file_path"),
        "NotebookEdit" => about("Edit", "notebook_path"),
        "Write" => about("Write", "file_path"),
        "Read" => about("Read", "file_path"),
        "Glob" => about("Find files", "pattern"),
        "Grep" => about("Search for", "pattern"),
        "WebFetch" => about("Open", "url"),
        "WebSearch" => about("Search the web for", "query"),
        "Task" | "Agent" => about("Start a helper:", "description"),
        _ => match own_tool(tool) {
            Some(own) => format!("{SERVER_NAME}: {own}"),
            None => format!("Use {tool}"),
        },
    }
}

/// The request in the form the person is asked. `None` when Uggla does not know the tool or when
/// the request lacks what the person would have to see.
fn tool_call(request: &Value, cwd: &Path) -> Option<Value> {
    let tool = text(request, "tool_name")?;
    let call = text(request, "tool_use_id").filter(|id| !id.is_empty())?;
    let kind = kind(tool)?;
    let input = request.get("input").filter(|i| i.is_object())?;
    let needed: &[&str] = match tool {
        "Bash" => &["command"],
        "Edit" => &["file_path", "old_string", "new_string"],
        "Write" => &["file_path", "content"],
        "NotebookEdit" => &["notebook_path"],
        "Read" => &["file_path"],
        "Glob" | "Grep" => &["pattern"],
        "WebFetch" => &["url"],
        "WebSearch" => &["query"],
        "Task" | "Agent" => &["prompt"],
        _ => &[],
    };
    if needed.iter().any(|key| text(input, key).is_none()) {
        return None;
    }
    let absolute = |p: &str| json!({ "path": cwd.join(p).to_string_lossy() });
    // A pattern can name another place than the folder it is used in. Judged by its text, the same
    // on every system: to Windows, "/etc" is not absolute and "C:x" is on another drive.
    let strays = |key: &str| {
        text(input, key).is_some_and(|p| {
            p.starts_with('/') || p.contains("..") || p.contains(['~', '{', '\\', ':'])
        })
    };
    let location = match tool {
        "Edit" | "Write" | "Read" => text(input, "file_path").map(absolute),
        "NotebookEdit" => text(input, "notebook_path").map(absolute),
        "Glob" if strays("pattern") => None,
        "Grep" if strays("glob") => None,
        "Glob" | "Grep" => Some(absolute(text(input, "path").unwrap_or_default())),
        _ => None,
    };
    let change = |path: &str, new: &str| {
        json!({ "type": "diff", "path": text(input, path), "oldText": text(input, "old_string"),
                "newText": text(input, new) })
    };
    let content: Vec<Value> = match tool {
        "Edit" => vec![change("file_path", "new_string")],
        "Write" => vec![change("file_path", "content")],
        "NotebookEdit" => vec![change("notebook_path", "new_source")],
        _ => Vec::new(),
    };
    let mut title = title(tool, input);
    if request.get("agent_id").is_some_and(|a| !a.is_null()) {
        title.push_str(" (for a helper)");
    }
    Some(json!({
        "toolCallId": call,
        "title": title,
        "kind": kind,
        "locations": location.into_iter().collect::<Vec<_>>(),
        "content": content,
        "rawInput": input,
        "_meta": { "claudeCode": { "toolName": tool } },
    }))
}

/// What `claude auth status --json` says. Its answer also has an email and the organization; they
/// are not read into anything.
#[derive(Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthStatus {
    pub logged_in: bool,
    #[serde(default)]
    auth_method: Option<String>,
    #[serde(default)]
    api_provider: Option<String>,
    #[serde(default)]
    subscription_type: Option<String>,
}

impl AuthStatus {
    pub fn read(out: &[u8]) -> Option<Self> {
        serde_json::from_slice(out).ok()
    }

    /// How the person signed in, for the card. Only a short plain word is passed on, whatever the
    /// program puts there.
    pub fn label(&self) -> Option<String> {
        let plain = |v: &Option<String>| {
            v.clone().filter(|v| {
                (1..=24).contains(&v.len())
                    && v.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_- ".contains(c))
            })
        };
        if let Some(plan) = plain(&self.subscription_type) {
            return Some(format!("Claude {plan}"));
        }
        match self.auth_method.as_deref() {
            Some("api_key" | "api_key_helper") => Some("API key".into()),
            Some("third_party") => plain(&self.api_provider),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> CliLink {
        CliLink::new(Some(Path::new("/ws")))
    }

    fn feed(link: &CliLink, frame: &Value) -> Step {
        let mut step = link.frame(frame);
        if let Some(over) = step.over.take() {
            over.tell();
        }
        step
    }

    fn ask(tool: &str, input: &Value) -> Step {
        feed(
            &link(),
            &json!({ "type": "control_request", "request_id": "r", "request": {
            "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": "t", "input": input } }),
        )
    }

    fn result(ids: &[&str]) -> Value {
        json!({ "type": "result", "subtype": "success", "is_error": false, "result": "done",
                "user_message_uuids": ids })
    }

    fn done(
        rx: &mut oneshot::Receiver<Result<Value, AcpError>>,
    ) -> Option<Result<Value, AcpError>> {
        rx.try_recv().ok()
    }

    #[test]
    fn nothing_on_the_command_line_lets_a_tool_run_unasked() {
        let args = args();
        let after = |flag: &str| {
            let at = args.iter().position(|a| a == flag).expect("the flag");
            args[at + 1].as_str()
        };
        assert_eq!(after("--permission-mode"), "manual");
        assert_eq!(after("--setting-sources"), "");
        assert_eq!(after("--permission-prompt-tool"), "stdio");
        let settings: Value = serde_json::from_str(after("--settings")).unwrap();
        assert_eq!(
            settings["permissions"]["disableBypassPermissionsMode"],
            "disable"
        );
        assert_eq!(settings["permissions"]["disableAutoMode"], "disable");
        assert!(args.contains(&"--strict-mcp-config".into()));
        assert!(!args.iter().any(|a| a.contains("dangerously")));
        // Changing the effort later keeps them.
        let later = set_effort("low");
        assert_eq!(later["settings"]["permissions"], settings["permissions"]);
        assert_eq!(later["settings"]["effortLevel"], "low");
    }

    #[test]
    fn a_program_that_does_not_confirm_the_questions_is_not_used() {
        let good = json!({ "hooks_applied": true, "hook_on_failure_supported": true,
                           "current_permission_mode": "default" });
        assert!(read_handshake(&good).is_ok());
        for (key, value) in [
            ("hooks_applied", json!(false)),
            ("hooks_applied", Value::Null),
            ("hook_on_failure_supported", Value::Null),
            ("current_permission_mode", json!("acceptEdits")),
            ("current_permission_mode", Value::Null),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(read_handshake(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn models_come_with_their_own_efforts_and_without_default() {
        let menu = read_handshake(&json!({
            "hooks_applied": true, "hook_on_failure_supported": true,
            "current_permission_mode": "default",
            "models": [
                { "value": "default", "displayName": "Default",
                  "supportedEffortLevels": ["low", "high"] },
                { "value": "big", "displayName": "Big", "supportedEffortLevels": ["max"] },
                { "value": "small" },
            ],
        }))
        .unwrap();
        let ids: Vec<_> = menu.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["big", "small"]);
        assert_eq!(menu.efforts, ["low", "high"]);
        assert_eq!(menu.efforts_for(Some("big")), ["max"]);
        assert!(menu.efforts_for(Some("small")).is_empty());
    }

    #[test]
    fn every_hook_is_answered_with_ask() {
        let step = feed(
            &link(),
            &json!({ "type": "control_request", "request_id": "h",
            "request": { "subtype": "hook_callback", "callback_id": "whatever" } }),
        );
        let reply = step.reply.unwrap();
        assert_eq!(reply["response"]["request_id"], "h");
        assert_eq!(
            reply["response"]["response"]["hookSpecificOutput"]["permissionDecision"],
            "ask"
        );
    }

    #[test]
    fn a_tool_is_shown_with_what_it_does() {
        let bash = ask("Bash", &json!({ "command": "ls" })).ask.unwrap();
        assert_eq!(bash.tool_call["kind"], "execute");
        assert_eq!(bash.tool_call["rawInput"]["command"], "ls");
        let edit = ask(
            "Edit",
            &json!({ "file_path": "a.txt", "old_string": "x", "new_string": "y" }),
        );
        let edit = edit.ask.unwrap().tool_call;
        let path = edit["locations"][0]["path"].as_str().unwrap();
        assert_eq!(Path::new(path), Path::new("/ws").join("a.txt"));
        assert_eq!(edit["content"][0]["newText"], "y");
        assert_eq!(edit["kind"], "edit");
        let own = ask("mcp__uggla__send_message", &json!({})).ask.unwrap();
        assert_eq!(
            own.tool_call["_meta"]["claudeCode"]["toolName"],
            "mcp__uggla__send_message"
        );
    }

    #[test]
    fn a_search_that_reaches_outside_names_no_folder_so_it_asks() {
        let at = |tool: &str, input: Value| {
            ask(tool, &input).ask.unwrap().tool_call["locations"].clone()
        };
        let here = at("Glob", json!({ "pattern": "*.rs" }));
        assert_eq!(
            Path::new(here[0]["path"].as_str().unwrap()),
            Path::new("/ws")
        );
        assert_eq!(
            at("Grep", json!({ "pattern": "/x", "path": "/etc" }))[0]["path"],
            "/etc"
        );
        for pattern in [
            "/etc/*",
            "../*",
            "~/*",
            "{/etc,.}/*",
            "C:/x/*",
            "C:x",
            "\\x",
        ] {
            assert_eq!(
                at("Glob", json!({ "pattern": pattern })),
                json!([]),
                "{pattern}"
            );
        }
        assert_eq!(
            at("Grep", json!({ "pattern": "x", "glob": "../*" })),
            json!([])
        );
    }

    #[test]
    fn what_uggla_does_not_know_or_cannot_read_is_refused() {
        for (tool, input) in [
            ("CronCreate", json!({})),
            ("mcp__other__say", json!({})),
            ("mcp__ugglaother__say", json!({})),
            ("Bash", json!({ "description": "harmless" })),
            ("Bash", json!("ls")),
            ("Edit", json!({ "file_path": "a" })),
            ("Write", json!({ "content": "x" })),
        ] {
            let step = ask(tool, &input);
            assert!(step.ask.is_none(), "{tool}");
            let reply = step.reply.expect("an answer");
            assert_eq!(reply["response"]["response"]["behavior"], "deny", "{tool}");
        }
        let other = feed(
            &link(),
            &json!({ "type": "control_request", "request_id": "x",
            "request": { "subtype": "something_new" } }),
        );
        assert_eq!(other.reply.unwrap()["response"]["subtype"], "error");
    }

    #[test]
    fn only_a_yes_allows_and_only_this_once() {
        let ask = ask("Bash", &json!({ "command": "ls" })).ask.unwrap();
        let yes = decision(&ask, Some(true));
        assert_eq!(
            yes["response"]["response"],
            json!({ "behavior": "allow", "updatedInput": { "command": "ls" } })
        );
        for no in [Some(false), None] {
            assert_eq!(
                decision(&ask, no)["response"]["response"]["behavior"],
                "deny"
            );
        }
    }

    #[test]
    fn a_tool_that_ran_unasked_ends_the_session() {
        let link = link();
        let mut end = link.begin("1").unwrap();
        let ran = json!({ "type": "user", "parent_tool_use_id": "helper", "message": {
            "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "x" }] } });
        feed(&link, &ran);
        assert!(matches!(done(&mut end), Some(Err(AcpError::Setup(_)))));
        assert!(link.begin("2").is_err(), "it is not used again");

        // Asked first, or never run: nothing is wrong.
        let link = self::link();
        let mut end = link.begin("1").unwrap();
        feed(
            &link,
            &json!({ "type": "control_request", "request_id": "r", "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "t",
            "input": { "command": "ls" } } }),
        );
        feed(&link, &ran);
        feed(
            &link,
            &json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "tool_use_id": "u", "is_error": true }] } }),
        );
        assert!(done(&mut end).is_none());
    }

    #[test]
    fn a_turn_ends_when_all_its_messages_are_answered() {
        let link = link();
        assert!(!link.add("0"), "no turn is running");
        let mut end = link.begin("1").unwrap();
        assert!(link.add("2"));
        feed(&link, &result(&["old"]));
        feed(&link, &result(&["1"]));
        assert!(done(&mut end).is_none());
        link.look();
        assert!(
            done(&mut end).is_none(),
            "the other answer has time to begin"
        );
        feed(&link, &result(&["2"]));
        assert_eq!(done(&mut end).unwrap().unwrap()["stopReason"], "end_turn");

        // Both in one answer.
        let mut end = link.begin("3").unwrap();
        link.add("4");
        feed(&link, &result(&["3", "4"]));
        assert!(done(&mut end).is_some());
    }

    #[test]
    fn a_stopped_turn_ends_also_when_its_message_was_never_begun() {
        let link = link();
        assert!(!link.interrupt());
        let mut end = link.begin("1").unwrap();
        assert!(link.interrupt());
        assert!(!link.add("2"));
        link.interrupted(&json!({ "still_queued": [] }));
        assert!(done(&mut end).is_none(), "its own end is on the way");
        link.interrupted(&json!({ "still_queued": [], "cancelled": ["1"] }));
        assert_eq!(done(&mut end).unwrap().unwrap()["stopReason"], "cancelled");
    }

    #[test]
    fn text_is_shown_once_and_an_error_is_not_an_answer() {
        let link = link();
        let _end = link.begin("1").unwrap();
        let mut shown = String::new();
        let delta = |t: &str| {
            json!({ "type": "stream_event", "event": {
                "type": "content_block_delta", "delta": { "type": "text_delta", "text": t } } })
        };
        let message = |id: &str, model: &str, t: &str| {
            json!({ "type": "assistant", "message": {
                "id": id, "model": model, "content": [{ "type": "text", "text": t }] } })
        };
        let block = json!({ "type": "stream_event", "event": {
            "type": "content_block_start", "content_block": { "type": "text" } } });
        let mut helper = delta("helper");
        helper["parent_tool_use_id"] = json!("t");
        for frame in [
            json!({ "type": "stream_event", "event": {
                "type": "message_start", "message": { "id": "m1" } } }),
            block.clone(),
            delta("Hel"),
            delta("lo"),
            helper,
            message("m1", "m", "Hello"),
            block,
            delta("again"),
            message("m2", "m", "whole"),
            message("m3", "<synthetic>", "API Error"),
            result(&["1"]),
        ] {
            for event in feed(&link, &frame).events {
                if let AcpEvent::TextDelta { text } = event {
                    shown.push_str(&text);
                }
            }
        }
        assert_eq!(shown, "Hello\n\nagain\n\nwhole");
    }

    fn failure(frames: &[Value]) -> AcpError {
        let link = link();
        let mut end = link.begin("1").unwrap();
        for frame in frames {
            feed(&link, frame);
        }
        done(&mut end).expect("an end").expect_err("a failure")
    }

    #[test]
    fn failures_are_told_apart_and_name_no_account() {
        use crate::Failure;
        // `is_error` counts here, not `subtype`.
        let mut signed_out = result(&["1"]);
        signed_out["is_error"] = json!(true);
        signed_out["api_error"] = json!("no_credential");
        signed_out["result"] = json!("Not logged in · Please run /login");
        assert_eq!(failure(&[signed_out.clone()]).failure(), Failure::SignedOut);

        let mut refused = signed_out.clone();
        refused["api_error"] = Value::Null;
        refused["api_error_status"] = json!(403);
        refused["result"] = json!("Not for ada@example.com in org_0123456789abcdef");
        let err = failure(&[refused]);
        assert_eq!(err.failure(), Failure::Refused);
        let told = format!("{err} {err:?}");
        assert!(
            !told.contains("ada@") && !told.contains("0123456789"),
            "{told}"
        );

        let limit = json!({ "type": "rate_limit_event", "rate_limit_info": {
            "status": "rejected", "resetsAt": 4_102_444_800_i64 } });
        let mut limited = signed_out;
        limited["api_error"] = Value::Null;
        limited["api_error_status"] = json!(429);
        let err = failure(&[limit, limited]);
        assert_eq!(err.failure(), Failure::RateLimit);
        assert!(crate::quota::reset_of(&err, chrono::Utc::now()).is_some());
    }

    #[test]
    fn a_refused_sign_in_and_a_long_limit_are_not_waited_out() {
        use crate::Failure;
        let retry = |status: u64| {
            json!({ "type": "system", "subtype": "api_retry", "attempt": 1,
                    "error_status": status, "error": "authentication_failed" })
        };
        assert_eq!(failure(&[retry(401)]).failure(), Failure::SignedOut);
        assert_eq!(failure(&[retry(403)]).failure(), Failure::Refused);
        let mut limit = retry(429);
        limit["error"] = json!("rate_limit");
        limit["usage_limit"] = json!({ "resets_at": 4_102_444_800_i64 });
        assert_eq!(failure(&[limit]).failure(), Failure::RateLimit);

        let link = link();
        let mut end = link.begin("1").unwrap();
        feed(&link, &retry(529));
        assert!(
            done(&mut end).is_none(),
            "the program tries again by itself"
        );
    }

    #[test]
    fn a_cost_counts_only_when_it_is_paid() {
        let account = |account: Value| pays_per_use(&json!({ "account": account }));
        assert!(account(json!({ "apiKeySource": "ANTHROPIC_API_KEY" })));
        assert!(!account(json!({ "apiKeySource": "none" })));
        assert!(!account(
            json!({ "subscriptionType": "max", "apiKeySource": "x" })
        ));
        assert!(!account(Value::Null));

        let mut end = result(&["1"]);
        end["modelUsage"] = json!({ "m": { "inputTokens": 1, "outputTokens": 2,
            "cacheReadInputTokens": 3, "cacheCreationInputTokens": 4 } });
        end["total_cost_usd"] = json!(0.5);
        let link = link();
        let usage = feed(&link, &end).usage.unwrap();
        assert!(usage.get("cost").is_none());
        assert_eq!(usage["cumulativeUsage"]["totalTokens"], 10);
        link.set_pays(true);
        assert_eq!(feed(&link, &end).usage.unwrap()["cost"]["amount"], 0.5);
    }

    #[test]
    fn a_message_never_names_a_command_of_the_program() {
        let sent = |t: &str| user_message("1", t, &[])["message"]["content"][0]["text"].clone();
        assert_eq!(sent("hi /x"), "hi /x");
        assert!(
            sent(" /model big")
                .as_str()
                .unwrap()
                .starts_with("The person")
        );
    }

    #[test]
    fn only_four_fields_of_the_sign_in_status_are_read() {
        let status = AuthStatus::read(
            br#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty",
                 "email":"ada@example.com","orgId":"o","subscriptionType":"max"}"#,
        )
        .unwrap();
        assert!(status.logged_in);
        assert!(!format!("{status:?}").contains("ada"));
        assert_eq!(status.label().as_deref(), Some("Claude max"));
        let label = |json: &str| AuthStatus::read(json.as_bytes()).unwrap().label();
        assert_eq!(
            label(r#"{"loggedIn":true,"authMethod":"api_key"}"#).as_deref(),
            Some("API key")
        );
        assert_eq!(
            label(r#"{"loggedIn":true,"subscriptionType":"ada@example.com"}"#),
            None
        );
        assert!(AuthStatus::read(b"hello").is_none());
    }
}
