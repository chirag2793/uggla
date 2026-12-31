//! 004 US11: work a bot hands off to a background task, and the activity of any run.
//!
//! A task is an ordinary run in a session of its own, so policy, approvals, budgets,
//! cancellation and receipts apply to it unchanged.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use uggla_llm::{ToolCall, ToolDefinition};
use uggla_store::{
    BackgroundTaskRecord, BotRecord, BotState, MessageRole, OrgScope, RunRecord, RunState,
    SessionRecord,
};
use uuid::Uuid;

use crate::agent_loop::{ToolExecutor, ToolOutput, redact_tool_args};
use crate::api::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, RUN_LEASE_SECS, append_audit,
    authenticate, spawn_run_boxed,
};
use crate::automation::{derived_id, receipts, run_context};
use crate::checkpoint::{StepIntent, StepKind, StepResult};
use crate::error::AgentError;
use crate::run_failure::FAILURE_PREFIX;
use crate::shared_computer::{SHARED_TITLE_SUFFIX, wants_shared_computer};

pub(crate) use crate::tool_registry::names::{
    CREATE_BOT_TOOL, CREATE_BOTS_TOOL, DELEGATE_TOOL, DELETE_BOT_TOOL, LIST_BOTS_TOOL,
    MESSAGE_TOOL, START_TASK_TOOL,
};
/// The tool's replies are fixed text, so they never carry anything untrusted.
pub(crate) const STARTED: &str = "Started in the background. The result will be posted in this \
                                  conversation when it finishes.";
pub(crate) const TOO_MANY: &str = "Not started: three background tasks are already running in \
                                   this conversation and the waiting list is full.";
pub(crate) const QUEUED: &str = "Queued. It will start as soon as a slot or that bot is free, and \
                                 the result will be posted in this conversation.";
pub(crate) const BAD_REQUEST: &str = "Not started: give a short `title` and `instructions` of at \
                                      most 8000 characters.";
/// Replies from other bots that may start a turn here in a row, before a person has to step in.
const MAX_AUTO_TURNS: usize = 3;
/// Opens a message that was not typed by a person but is a bot's reply arriving.
pub(crate) const AUTO_TURN_MARKER: &str = "[Automatic: reply from ";
/// Loop document kind: a finished task whose asking bot has not had its turn yet, by run id. It
/// is stored so that a long approval or a restart in between does not lose the turn.
const FOLLOW_UP_KIND: &str = "task_follow_up";
/// Most waiting follow-ups looked at in one pass.
const MAX_FOLLOW_UPS: u32 = 1_000;
/// Longest results handed to the asking bot in one turn, shared between the bots that answered.
/// Each full reply is in the conversation as well.
const MAX_FOLLOW_UP_CHARS: usize = 18_000;
const MAX_REPLY_CHARS: usize = 6_000;
/// Held while a task is reported, so nobody sees it reported before its follow-up is stored.
static REPORTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Held while a follow-up turn is started, so results arriving together start one turn, not two.
static FOLLOWING_UP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Most bots one organisation may hold before a bot is refused more.
const MAX_BOTS: usize = 200;
/// Most bots one `create_bots` call may make, so one approval cannot flood the workspace.
pub(crate) const MAX_BOTS_PER_CALL: usize = 100;
const MAX_BOT_NAME_CHARS: usize = 80;
const MAX_BOT_PROMPT_CHARS: usize = 8_000;
/// How much of a bot's prompt `list_bots` shows, so the manager can tell what each one is for.
const ROLE_SNIPPET_CHARS: usize = 140;

const MAX_ACTIVE: usize = 3;
/// How many handoffs may wait for a free slot, per conversation.
const MAX_QUEUED: usize = 5;
/// A waiting handoff holds its lease this long, which stops the recovery loop from starting it
/// early. It is also how long it may wait before recovery would start it anyway.
const QUEUE_LEASE_SECS: i64 = 86_400;

/// True for a run that was accepted but is waiting for a free slot.
pub(crate) fn is_waiting(run: &RunRecord) -> bool {
    run.state == RunState::Queued
        && run
            .claim_expires_at
            .is_some_and(|t| t > Utc::now() + chrono::Duration::seconds(RUN_LEASE_SECS * 2))
}

/// True for a run the person paused that has stopped at a step and is waiting to be resumed.
/// It gives up its slot so other tasks can start (T018); resuming queues it again if needed.
async fn stopped_by_pause(scope: &dyn OrgScope, run: &RunRecord) -> Result<bool, AgentError> {
    Ok(run.state == RunState::Queued
        && !is_waiting(run)
        && scope.run_pauses().is_paused(run.id).await?)
}

/// Called on resume. For a background task whose conversation already has every slot taken,
/// puts the run in the waiting list and returns `false`; it then starts when a slot frees up.
/// Returns `true` when the run may start now (or is not a background task).
pub(crate) async fn may_resume_now(
    scope: &dyn OrgScope,
    worker_id: &str,
    run: &RunRecord,
) -> Result<bool, AgentError> {
    let Some(task) = scope.background_tasks().get(run.id).await? else {
        return Ok(true);
    };
    let mut active = 0;
    for other in scope
        .background_tasks()
        .list_by_parent(task.parent_session_id)
        .await?
    {
        if other.run_id == run.id {
            continue;
        }
        let Some(r) = scope.runs().get(other.run_id).await? else {
            continue;
        };
        if receipts::is_finished(r.state) || is_waiting(&r) || stopped_by_pause(scope, &r).await? {
            continue;
        }
        active += 1;
    }
    if active < MAX_ACTIVE {
        return Ok(true);
    }
    scope
        .runs()
        .claim(run.id, worker_id, Utc::now(), QUEUE_LEASE_SECS)
        .await?;
    Ok(false)
}
const MAX_TITLE_CHARS: usize = 120;
const MAX_INSTRUCTION_CHARS: usize = 8_000;

/// Adds `start_background_task` to a conversation's tools. Never given to a task itself.
pub(crate) struct TaskTools {
    pub inner: Arc<dyn ToolExecutor>,
    pub state: ApiState,
    pub gov: Arc<GovernanceHandles>,
    pub principal: AuthPrincipal,
    pub session: SessionRecord,
    pub run_id: Uuid,
    pub model: String,
    /// The request was typed by a person (an `@mention`), not written by a model that may have
    /// read untrusted content, so only the conversation's own taint carries over.
    pub from_person: bool,
}

/// No tools of its own: used where only the task launcher is needed.
struct NoTools;

#[async_trait]
impl ToolExecutor for NoTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _tool_name: &str) -> bool {
        true
    }
    async fn execute(&self, call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Err(AgentError::ToolFailed(format!("no tool `{}`", call.name)))
    }
}

/// A bot named at the start of a message, and what was said to it. The longest matching name
/// wins, so "@Research Bot hi" reaches "Research Bot" even if a bot called "Research" exists.
pub(crate) fn match_mention<'a>(
    bots: &'a [BotRecord],
    own_bot: Uuid,
    text: &str,
) -> Option<(&'a BotRecord, String)> {
    let rest = text.trim_start().strip_prefix('@')?;
    let mut best: Option<(&BotRecord, usize)> = None;
    for bot in bots.iter().filter(|b| b.id != own_bot) {
        let name = bot.name.trim();
        if name.is_empty() || rest.chars().count() < name.chars().count() {
            continue;
        }
        let head: String = rest.chars().take(name.chars().count()).collect();
        if !head.eq_ignore_ascii_case(name) {
            continue;
        }
        let after = &rest[head.len()..];
        // The name must end there: whitespace, punctuation or the end of the message.
        if after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        if best.is_none_or(|(_, len)| head.len() > len) {
            best = Some((bot, head.len()));
        }
    }
    let (bot, len) = best?;
    let said = rest[len..]
        .trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == ',')
        .trim();
    (!said.is_empty()).then(|| (bot, said.to_string()))
}

/// Sends a person's `@mention` straight to the bot it names, in a standing conversation with it.
/// The reply is posted in `session`. Returns the task run, or `None` when the message is not a
/// mention or the bot could not take it now, in which case the conversation's own bot answers.
pub(crate) async fn route_mention(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: &AuthPrincipal,
    session: &SessionRecord,
    message_id: Uuid,
    text: &str,
    model: &str,
) -> Result<Option<Uuid>, AgentError> {
    if !text.trim_start().starts_with('@') {
        return Ok(None);
    }
    let scope = state.store.scope(principal.org_id).await?;
    let mut bots: Vec<BotRecord> = scope
        .bots()
        .list(false)
        .await?
        .into_iter()
        .filter(|b| b.state == BotState::Active)
        .collect();
    crate::groups::restrict_to_group(scope.as_ref(), session.id, &mut bots).await;
    let Some((target, said)) = match_mention(&bots, session.bot_id, text) else {
        return Ok(None);
    };
    let launcher = TaskTools {
        inner: Arc::new(NoTools),
        state: state.clone(),
        gov: Arc::clone(gov),
        principal: principal.clone(),
        session: session.clone(),
        run_id: message_id,
        model: model.to_string(),
        from_person: true,
    };
    let title = format!("{}: {}", target.name, one_line(&said, 60));
    let out = launcher
        .launch(
            &format!("mention:{message_id}"),
            &title,
            &said,
            target.id,
            bot_model(target).unwrap_or_else(|| model.to_string()),
            true,
            false,
            None,
        )
        .await?;
    Ok(out
        .raw_json
        .get("task_run_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok()))
}

/// The optional `goal` a bot gives work it hands off (spec 018): what "done" means, checked
/// before the task may finish.
fn goal_arg(args: &Value) -> Result<Option<crate::loops::goal::GoalSpec>, String> {
    let Some(text) = args.get("goal").and_then(Value::as_str).map(str::trim) else {
        return Ok(None);
    };
    if text.is_empty() {
        return Ok(None);
    }
    let goal = crate::loops::goal::GoalSpec::from_text(text);
    goal.validate().map_err(|e| format!("Not started: {e}."))?;
    Ok(Some(goal))
}

fn fixed(summary: &str, raw_json: Value) -> ToolOutput {
    ToolOutput {
        summary: summary.into(),
        raw_json,
        idempotent: true,
        tainted: false,
    }
}

fn one_line(text: &str, max: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

impl TaskTools {
    async fn start(&self, call: &ToolCall, key: &str) -> Result<ToolOutput, AgentError> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let title = one_line(
            args.get("title").and_then(Value::as_str).unwrap_or(""),
            MAX_TITLE_CHARS,
        );
        let instructions = args
            .get("instructions")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if title.is_empty()
            || instructions.is_empty()
            || instructions.chars().count() > MAX_INSTRUCTION_CHARS
        {
            return Ok(fixed(BAD_REQUEST, json!({})));
        }
        let goal = match goal_arg(&args) {
            Ok(goal) => goal,
            Err(message) => return Ok(fixed(&message, json!({}))),
        };

        self.launch(
            key,
            &title,
            instructions,
            self.session.bot_id,
            self.model.clone(),
            false,
            false,
            goal,
        )
        .await
    }

    /// Starts `instructions` as a task run by `bot_id`, which may be another bot. The task is
    /// an ordinary run of that bot, so its own tools, sandbox and policy apply to it.
    #[allow(clippy::too_many_arguments)]
    async fn launch(
        &self,
        key: &str,
        title: &str,
        instructions: &str,
        bot_id: Uuid,
        model: String,
        thread: bool,
        shared: bool,
        goal: Option<crate::loops::goal::GoalSpec>,
    ) -> Result<ToolOutput, AgentError> {
        let title = title.to_string();
        let scope = self.state.store.scope(self.principal.org_id).await?;
        // Derived from the step, so repeating an interrupted step finds the same task.
        let run_id = derived_id(b"uggla-task-run", &[key.as_bytes()]);
        if scope.background_tasks().get(run_id).await?.is_some() {
            return Ok(fixed(STARTED, json!({ "task_run_id": run_id })));
        }
        let mut active = 0;
        let mut waiting = 0;
        let mut partner_busy = false;
        for task in scope
            .background_tasks()
            .list_by_parent(self.session.id)
            .await?
        {
            if let Some(run) = scope.runs().get(task.run_id).await?
                && !receipts::is_finished(run.state)
                && !stopped_by_pause(scope.as_ref(), &run).await?
            {
                if is_waiting(&run) {
                    waiting += 1;
                } else {
                    active += 1;
                }
                // One message at a time per bot, so the replies stay in order.
                if thread && thread_partner_id(scope.as_ref(), &task).await? == Some(bot_id) {
                    partner_busy = true;
                }
            }
        }
        let queue = active >= MAX_ACTIVE || partner_busy;
        if queue && waiting >= MAX_QUEUED {
            return Ok(fixed(TOO_MANY, json!({})));
        }

        // The instructions were written by a model that may have read untrusted content.
        let tainted = if self.from_person {
            run_context::session_tainted(scope.as_ref(), self.session.id).await?
        } else {
            run_context::conversation_tainted(scope.as_ref(), self.run_id).await?
        };
        let now = Utc::now();
        let session_id = derived_id(b"uggla-task-session", &[key.as_bytes()]);
        let seeded = if thread {
            thread_instructions(scope.as_ref(), self.session.id, bot_id, instructions).await?
        } else {
            instructions.to_string()
        };
        let mut session_title = if thread {
            format!("{THREAD_TITLE_PREFIX}{title}")
        } else if bot_id != self.session.bot_id {
            format!("{DELEGATED_TITLE_PREFIX}{title}")
        } else {
            title.clone()
        };
        if shared {
            session_title.push_str(SHARED_TITLE_SUFFIX);
        }
        if scope.sessions().get(session_id).await?.is_none() {
            scope
                .sessions()
                .create(SessionRecord {
                    id: session_id,
                    org_id: self.principal.org_id,
                    bot_id,
                    subject_id: self.session.subject_id,
                    title: Some(session_title),
                    created_at: now,
                })
                .await?;
            scope
                .messages()
                .append(
                    session_id,
                    self.session.subject_id,
                    MessageRole::User,
                    scope.seal_interim(seeded.as_bytes())?,
                    "interim-v1",
                    tainted,
                )
                .await?;
        }
        scope
            .runs()
            .create(RunRecord {
                id: run_id,
                org_id: self.principal.org_id,
                session_id,
                bot_id,
                state: RunState::Queued,
                claimed_by: Some(self.gov.worker_id.clone()),
                claim_expires_at: Some(
                    now + chrono::Duration::seconds(if queue {
                        QUEUE_LEASE_SECS
                    } else {
                        RUN_LEASE_SECS
                    }),
                ),
                tainted,
                // After the seeded message above, which the store stamps itself, so the run's
                // reply is listed below the instructions it answers.
                created_at: Utc::now(),
                finished_at: None,
            })
            .await?;
        if let Some(goal) = &goal {
            crate::loops::goal::save_run_goal(scope.as_ref(), run_id, goal).await?;
        }
        scope
            .background_tasks()
            .insert(BackgroundTaskRecord {
                run_id,
                org_id: self.principal.org_id,
                parent_session_id: self.session.id,
                parent_run_id: self.run_id,
                task_session_id: session_id,
                title_enc: scope.seal_interim(title.as_bytes())?,
                created_at: now,
                reported_at: None,
            })
            .await?;
        append_audit(
            scope.as_ref(),
            &self.principal,
            "task.start",
            &run_id.to_string(),
        )
        .await
        .map_err(|_| AgentError::ToolFailed("could not record the task".into()))?;

        if queue {
            // Remembered so the run can be started later without asking the model again.
            self.gov.run_models.lock().await.insert(run_id, model);
            return Ok(fixed(QUEUED, json!({ "task_run_id": run_id })));
        }
        spawn_run_boxed(
            self.state.clone(),
            Arc::clone(&self.gov),
            self.principal.clone(),
            session_id,
            run_id,
            model,
        )
        .await;
        Ok(fixed(STARTED, json!({ "task_run_id": run_id })))
    }
}

/// Marks a task's session as one message in a conversation with another bot.
pub(crate) const THREAD_TITLE_PREFIX: &str = "Thread: ";
/// Starts the session title of work one bot handed to another, so it is listed under the bot
/// that did it instead of being hidden like a bot's own background task.
pub(crate) const DELEGATED_TITLE_PREFIX: &str = "Delegated: ";
/// How many earlier exchanges with a bot are replayed to it, and how much of each.
const THREAD_HISTORY_EXCHANGES: usize = 6;
const THREAD_HISTORY_CHARS: usize = 1_500;

async fn thread_partner_id(
    scope: &dyn OrgScope,
    task: &BackgroundTaskRecord,
) -> Result<Option<Uuid>, AgentError> {
    Ok(scope
        .sessions()
        .get(task.task_session_id)
        .await?
        .filter(|s| {
            s.title
                .as_deref()
                .is_some_and(|t| t.starts_with(THREAD_TITLE_PREFIX))
        })
        .map(|s| s.bot_id))
}

/// What a bot is told when it is messaged: the recent exchanges between it and this
/// conversation, then the new message. Each message runs as its own task, so the history is
/// carried here instead of in a shared session.
async fn thread_instructions(
    scope: &dyn OrgScope,
    parent_session: Uuid,
    bot_id: Uuid,
    message: &str,
) -> Result<String, AgentError> {
    let mut tasks = scope
        .background_tasks()
        .list_by_parent(parent_session)
        .await?;
    tasks.sort_by_key(|t| t.created_at);
    let mut exchanges = Vec::new();
    for task in tasks {
        if thread_partner_id(scope, &task).await? != Some(bot_id) {
            continue;
        }
        let Some(run) = scope.runs().get(task.run_id).await? else {
            continue;
        };
        if run.state != RunState::Completed {
            continue;
        }
        let asked = scope
            .messages()
            .list_paginated(task.task_session_id, 0, 1)
            .await?;
        let Some(first) = asked.first() else { continue };
        let asked = unseal_text(scope, &first.content_enc)?;
        let said = final_reply(scope, task.task_session_id).await?;
        exchanges.push((asked, said));
    }
    let skip = exchanges.len().saturating_sub(THREAD_HISTORY_EXCHANGES);
    let mut out = String::new();
    if exchanges.len() > skip {
        out.push_str("Your conversation with them so far:\n");
        for (asked, said) in &exchanges[skip..] {
            // Earlier messages were already seeded with their own history; keep only the new part.
            let asked = asked
                .rsplit("\n\nTheir new message:\n")
                .next()
                .unwrap_or(asked);
            let clip = |t: &str| t.chars().take(THREAD_HISTORY_CHARS).collect::<String>();
            out.push_str(&format!("They: {}\nYou: {}\n", clip(asked), clip(said)));
        }
        out.push_str("\nTheir new message:\n");
    }
    out.push_str(message);
    Ok(out)
}

/// The bot a model means by `which`: an id, or a name matched without regard to case.
fn resolve_bot<'a>(bots: &'a [BotRecord], which: &str) -> Result<&'a BotRecord, String> {
    let which = which.trim();
    if let Ok(id) = Uuid::parse_str(which)
        && let Some(bot) = bots.iter().find(|b| b.id == id)
    {
        return Ok(bot);
    }
    let mut named = bots.iter().filter(|b| b.name.eq_ignore_ascii_case(which));
    match (named.next(), named.next()) {
        (Some(bot), None) => Ok(bot),
        (Some(_), Some(_)) => Err(format!(
            "More than one bot is called \"{which}\"; use its id from list_bots."
        )),
        _ => Err(format!(
            "No bot called \"{which}\". Call list_bots to see the available bots."
        )),
    }
}

fn role_snippet(bot: &BotRecord) -> String {
    one_line(
        bot.config
            .get("system_prompt")
            .and_then(Value::as_str)
            .unwrap_or(""),
        ROLE_SNIPPET_CHARS,
    )
}

fn bot_model(bot: &BotRecord) -> Option<String> {
    bot.config
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
}

impl TaskTools {
    /// Every active bot in the workspace, whatever group this conversation belongs to: what
    /// names and the size limit are checked against.
    async fn workspace_bots(&self) -> Result<Vec<BotRecord>, AgentError> {
        let scope = self.state.store.scope(self.principal.org_id).await?;
        Ok(scope
            .bots()
            .list(false)
            .await?
            .into_iter()
            .filter(|b| b.state == BotState::Active)
            .collect())
    }

    async fn active_bots(&self) -> Result<Vec<BotRecord>, AgentError> {
        let scope = self.state.store.scope(self.principal.org_id).await?;
        let mut bots: Vec<BotRecord> = scope
            .bots()
            .list(false)
            .await?
            .into_iter()
            .filter(|b| b.state == BotState::Active)
            .collect();
        crate::groups::restrict_to_group(scope.as_ref(), self.session.id, &mut bots).await;
        Ok(bots)
    }

    async fn list_bots(&self) -> Result<ToolOutput, AgentError> {
        let bots = self.active_bots().await?;
        let rows: Vec<Value> = bots
            .iter()
            .map(|b| {
                json!({
                    "id": b.id,
                    "name": b.name,
                    "model": bot_model(b),
                    "role": role_snippet(b),
                    "is_you": b.id == self.session.bot_id,
                })
            })
            .collect();
        let mut text = String::from("Bots in this workspace:\n");
        for b in &bots {
            let you = if b.id == self.session.bot_id {
                " (you)"
            } else {
                ""
            };
            text.push_str(&format!(
                "- {}{you} [{}]: {}\n",
                b.name,
                b.id,
                role_snippet(b)
            ));
        }
        Ok(fixed(&text, json!({ "bots": rows })))
    }

    /// Makes every bot in the list, or none: the whole batch is checked first, so one bad entry
    /// or a full workspace never leaves a half-made army behind.
    async fn create_bots(&self, call: &ToolCall, key: &str) -> Result<ToolOutput, AgentError> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let entries = args
            .get("bots")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if entries.is_empty() || entries.len() > MAX_BOTS_PER_CALL {
            return Ok(fixed(
                &format!(
                    "Not created: give between 1 and {MAX_BOTS_PER_CALL} bots in `bots`, each with a `name` and a `system_prompt`."
                ),
                json!({}),
            ));
        }
        let mut wanted: Vec<(String, String, Option<String>)> = Vec::new();
        for entry in &entries {
            let name = one_line(
                entry.get("name").and_then(Value::as_str).unwrap_or(""),
                MAX_BOT_NAME_CHARS,
            );
            let prompt = entry
                .get("system_prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() || prompt.is_empty() || prompt.chars().count() > MAX_BOT_PROMPT_CHARS
            {
                return Ok(fixed(
                    "Not created: every bot needs a short `name` and a `system_prompt` of at most 8000 characters. None were made.",
                    json!({}),
                ));
            }
            let model = entry
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string);
            wanted.push((name, prompt, model));
        }
        for (i, (name, ..)) in wanted.iter().enumerate() {
            if wanted[..i]
                .iter()
                .any(|(n, ..)| n.eq_ignore_ascii_case(name))
            {
                return Ok(fixed(
                    &format!("Not created: \"{name}\" appears twice in the list. None were made."),
                    json!({}),
                ));
            }
        }
        let scope = self.state.store.scope(self.principal.org_id).await?;
        let existing = self.workspace_bots().await?;
        // Ids come from the step and the position, so repeating an interrupted step is harmless.
        let ids: Vec<Uuid> = (0..wanted.len())
            .map(|i| {
                derived_id(
                    b"uggla-fleet-bots",
                    &[key.as_bytes(), i.to_string().as_bytes()],
                )
            })
            .collect();
        let mut made: Vec<Value> = Vec::new();
        let mut fresh = 0usize;
        for ((name, ..), id) in wanted.iter().zip(&ids) {
            if scope.bots().get(*id).await?.is_some() {
                made.push(json!({ "name": name, "bot_id": id }));
            } else {
                if existing.iter().any(|b| b.name.eq_ignore_ascii_case(name)) {
                    return Ok(fixed(
                        &format!(
                            "Not created: a bot called \"{name}\" already exists. None were made."
                        ),
                        json!({}),
                    ));
                }
                fresh += 1;
            }
        }
        if existing.len() + fresh > MAX_BOTS {
            return Ok(fixed(
                "Not created: that would go over the most bots this workspace allows. None were made.",
                json!({}),
            ));
        }
        let now = Utc::now();
        for ((name, prompt, model), id) in wanted.iter().zip(&ids) {
            if made.iter().any(|m| m["bot_id"] == json!(id)) {
                continue;
            }
            let config = json!({
                "system_prompt": prompt,
                "model": model.clone().unwrap_or_else(|| self.model.clone()),
            });
            scope
                .bots()
                .upsert(BotRecord {
                    id: *id,
                    org_id: self.principal.org_id,
                    name: name.clone(),
                    owner_subject: self.principal.subject_id,
                    config,
                    state: BotState::Active,
                    created_at: now,
                    updated_at: now,
                })
                .await?;
            append_audit(
                scope.as_ref(),
                &self.principal,
                "bot.create",
                &id.to_string(),
            )
            .await
            .map_err(|_| AgentError::ToolFailed("could not record the new bot".into()))?;
            made.push(json!({ "name": name, "bot_id": id }));
        }
        let names: Vec<String> = wanted.iter().map(|(n, ..)| n.clone()).collect();
        Ok(fixed(
            &format!(
                "Created {} bots: {}. Use delegate_to_bot to give them work.",
                names.len(),
                names.join(", ")
            ),
            json!({ "bots": made }),
        ))
    }

    async fn delete_bot(&self, call: &ToolCall) -> Result<ToolOutput, AgentError> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let which = args.get("bot").and_then(Value::as_str).unwrap_or("");
        let bots = self.active_bots().await?;
        let bot = match resolve_bot(&bots, which) {
            Ok(bot) => bot,
            Err(message) => return Ok(fixed(&format!("Not deleted: {message}"), json!({}))),
        };
        if bot.id == self.session.bot_id {
            return Ok(fixed(
                "Not deleted: a bot cannot delete itself. Ask the person to do it from the bot's settings.",
                json!({}),
            ));
        }
        let (bot_id, name) = (bot.id, bot.name.clone());
        let scope = self.state.store.scope(self.principal.org_id).await?;
        if !scope.bots().set_state(bot_id, BotState::Deleting).await? {
            return Ok(fixed("Not deleted: that bot no longer exists.", json!({})));
        }
        crate::computer_api::cleanup_bot_computer(
            scope.as_ref(),
            self.gov.sandboxes.as_ref(),
            bot_id,
        )
        .await;
        append_audit(
            scope.as_ref(),
            &self.principal,
            "bot.delete",
            &bot_id.to_string(),
        )
        .await
        .map_err(|_| AgentError::ToolFailed("could not record the deletion".into()))?;
        Ok(fixed(
            &format!("Deleted bot \"{name}\" [{bot_id}]."),
            json!({ "bot_id": bot_id }),
        ))
    }

    async fn create_bot(&self, call: &ToolCall, key: &str) -> Result<ToolOutput, AgentError> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let name = one_line(
            args.get("name").and_then(Value::as_str).unwrap_or(""),
            MAX_BOT_NAME_CHARS,
        );
        let prompt = args
            .get("system_prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if name.is_empty() || prompt.is_empty() || prompt.chars().count() > MAX_BOT_PROMPT_CHARS {
            return Ok(fixed(
                "Not created: give a short `name` and a `system_prompt` of at most 8000 characters.",
                json!({}),
            ));
        }
        let scope = self.state.store.scope(self.principal.org_id).await?;
        // Derived from the step, so repeating an interrupted step finds the same bot.
        let bot_id = derived_id(b"uggla-fleet-bot", &[key.as_bytes()]);
        if scope.bots().get(bot_id).await?.is_some() {
            return Ok(fixed(
                &format!("Created bot \"{name}\" [{bot_id}]."),
                json!({ "bot_id": bot_id }),
            ));
        }
        let existing = self.workspace_bots().await?;
        if existing.len() >= MAX_BOTS {
            return Ok(fixed(
                "Not created: this workspace already has the most bots it allows.",
                json!({}),
            ));
        }
        if existing.iter().any(|b| b.name.eq_ignore_ascii_case(&name)) {
            return Ok(fixed(
                &format!(
                    "Not created: a bot called \"{name}\" already exists; pick another name or delegate to it."
                ),
                json!({}),
            ));
        }
        let mut config = json!({ "system_prompt": prompt });
        let model = args
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.model.clone());
        config["model"] = json!(model);
        let now = Utc::now();
        scope
            .bots()
            .upsert(BotRecord {
                id: bot_id,
                org_id: self.principal.org_id,
                name: name.clone(),
                owner_subject: self.principal.subject_id,
                config,
                state: BotState::Active,
                created_at: now,
                updated_at: now,
            })
            .await?;
        append_audit(
            scope.as_ref(),
            &self.principal,
            "bot.create",
            &bot_id.to_string(),
        )
        .await
        .map_err(|_| AgentError::ToolFailed("could not record the new bot".into()))?;
        Ok(fixed(
            &format!("Created bot \"{name}\" [{bot_id}]. Use delegate_to_bot to give it work."),
            json!({ "bot_id": bot_id }),
        ))
    }

    async fn delegate(&self, call: &ToolCall, key: &str) -> Result<ToolOutput, AgentError> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let which = args.get("bot").and_then(Value::as_str).unwrap_or("");
        let title = one_line(
            args.get("title").and_then(Value::as_str).unwrap_or(""),
            MAX_TITLE_CHARS,
        );
        let instructions = args
            .get("instructions")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if which.trim().is_empty()
            || title.is_empty()
            || instructions.is_empty()
            || instructions.chars().count() > MAX_INSTRUCTION_CHARS
        {
            return Ok(fixed(
                "Not started: give the `bot`, a short `title` and `instructions` of at most 8000 characters.",
                json!({}),
            ));
        }
        let bots = self.active_bots().await?;
        let target = match resolve_bot(&bots, which) {
            Ok(bot) => bot,
            Err(message) => return Ok(fixed(&message, json!({}))),
        };
        if target.id == self.session.bot_id {
            return Ok(fixed(
                "That is you. Use start_background_task to hand work to yourself.",
                json!({}),
            ));
        }
        let goal = match goal_arg(&args) {
            Ok(goal) => goal,
            Err(message) => return Ok(fixed(&message, json!({}))),
        };
        let model = bot_model(target).unwrap_or_else(|| self.model.clone());
        let shown = format!("{}: {title}", target.name);
        let out = self
            .launch(
                key,
                &shown,
                instructions,
                target.id,
                model,
                false,
                wants_shared_computer(&args),
                goal,
            )
            .await?;
        if out.summary == STARTED {
            return Ok(fixed(
                &format!(
                    "Handed to {}. Its result will be posted in this conversation when it \
                     finishes; say that you delegated it and do not wait.",
                    target.name
                ),
                out.raw_json,
            ));
        }
        Ok(out)
    }

    /// Sends a message to another bot in a standing conversation with it. The bot sees what was
    /// said before in this thread, and its reply is posted here.
    async fn message(&self, call: &ToolCall, key: &str) -> Result<ToolOutput, AgentError> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let which = args.get("bot").and_then(Value::as_str).unwrap_or("");
        let message = args
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if which.trim().is_empty()
            || message.is_empty()
            || message.chars().count() > MAX_INSTRUCTION_CHARS
        {
            return Ok(fixed(
                "Not sent: give the `bot` and a `message` of at most 8000 characters.",
                json!({}),
            ));
        }
        let bots = self.active_bots().await?;
        let target = match resolve_bot(&bots, which) {
            Ok(bot) => bot,
            Err(message) => return Ok(fixed(&message, json!({}))),
        };
        if target.id == self.session.bot_id {
            return Ok(fixed("That is you.", json!({})));
        }
        let model = bot_model(target).unwrap_or_else(|| self.model.clone());
        let title = format!("{}: {}", target.name, one_line(message, 60));
        let out = self
            .launch(
                key,
                &title,
                message,
                target.id,
                model,
                true,
                wants_shared_computer(&args),
                None,
            )
            .await?;
        if out.summary == STARTED {
            return Ok(fixed(
                &format!(
                    "Sent to {}. Its reply will arrive in this conversation; say that you \
                     asked and do not wait.",
                    target.name
                ),
                out.raw_json,
            ));
        }
        Ok(out)
    }
}

#[async_trait]
impl ToolExecutor for TaskTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.inner.definitions();
        defs.push(ToolDefinition {
            name: START_TASK_TOOL.into(),
            description: "Hand a longer piece of work to a background task so the conversation \
                          stays free. The task cannot see this conversation, so give complete \
                          instructions. Say that you started it; do not wait for the result."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "instructions": { "type": "string" },
                    "goal": {
                        "type": "string",
                        "description": "Optional. What done looks like, checked before the work may finish; it is sent back to work until it is met."
                    }
                },
                "required": ["title", "instructions"]
            }),
        });
        defs.push(ToolDefinition {
            name: LIST_BOTS_TOOL.into(),
            description: "List the other bots in this workspace with what each is for, so you \
                          can pick one to delegate to."
                .into(),
            input_schema: json!({ "type": "object", "properties": {} }),
        });
        defs.push(ToolDefinition {
            name: DELEGATE_TOOL.into(),
            description: "Give a piece of work to another bot, by name or id. It runs in the \
                          background with its own computer, tools and permissions, and cannot \
                          see this conversation, so give complete instructions. Its result is \
                          posted in this conversation when it finishes. Delegate independent \
                          pieces to different bots so they work at the same time."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "Name or id from list_bots." },
                    "title": { "type": "string" },
                    "instructions": { "type": "string" },
                    "goal": {
                        "type": "string",
                        "description": "Optional. What done looks like, checked before the work may finish; it is sent back to work until it is met."
                    },
                    "share_computer": {
                        "type": "boolean",
                        "description": "Let that bot work on YOUR computer (your files, browser and logins) instead of its own. The person is asked to approve it."
                    }
                },
                "required": ["bot", "title", "instructions"]
            }),
        });
        defs.push(ToolDefinition {
            name: MESSAGE_TOOL.into(),
            description: "Talk to another bot in a standing conversation. Unlike \
                          delegate_to_bot, the bot remembers what you said to it before in \
                          this thread, so use it for follow-ups, questions and back-and-forth. \
                          Its reply arrives in this conversation and you get a turn to answer it."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "Name or id from list_bots." },
                    "message": { "type": "string" },
                    "share_computer": {
                        "type": "boolean",
                        "description": "Let that bot work on YOUR computer for this message. The person is asked to approve it."
                    }
                },
                "required": ["bot", "message"]
            }),
        });
        defs.push(ToolDefinition {
            name: CREATE_BOT_TOOL.into(),
            description: "Create a new bot for a recurring kind of work. Give it a clear name \
                          and a system prompt describing its role. The user is asked to approve \
                          this first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "system_prompt": { "type": "string" },
                    "model": { "type": "string", "description": "Optional; defaults to your model." }
                },
                "required": ["name", "system_prompt"]
            }),
        });
        defs.push(ToolDefinition {
            name: CREATE_BOTS_TOOL.into(),
            description: "Create several bots at once, up to 100 in one call. Prefer this to \
                          calling create_bot repeatedly: the user approves the whole batch \
                          once. Give each a clear name and a system prompt for its role."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bots": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "system_prompt": { "type": "string" },
                                "model": { "type": "string", "description": "Optional; defaults to your model." }
                            },
                            "required": ["name", "system_prompt"]
                        }
                    }
                },
                "required": ["bots"]
            }),
        });
        defs.push(ToolDefinition {
            name: DELETE_BOT_TOOL.into(),
            description: "Delete a bot, with its computer and files. Use list_bots to find it. \
                          You cannot delete yourself. The user is asked to approve this first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot's name or id." }
                },
                "required": ["bot"]
            }),
        });
        defs
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        matches!(
            tool_name,
            START_TASK_TOOL
                | LIST_BOTS_TOOL
                | DELEGATE_TOOL
                | MESSAGE_TOOL
                | CREATE_BOT_TOOL
                | CREATE_BOTS_TOOL
                | DELETE_BOT_TOOL
        ) || self.inner.is_idempotent(tool_name)
    }

    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError> {
        match call.name.as_str() {
            START_TASK_TOOL => self.start(call, idempotency_key).await,
            LIST_BOTS_TOOL => self.list_bots().await,
            CREATE_BOT_TOOL => self.create_bot(call, idempotency_key).await,
            CREATE_BOTS_TOOL => self.create_bots(call, idempotency_key).await,
            DELETE_BOT_TOOL => self.delete_bot(call).await,
            DELEGATE_TOOL => self.delegate(call, idempotency_key).await,
            MESSAGE_TOOL => self.message(call, idempotency_key).await,
            _ => self.inner.execute(call, idempotency_key).await,
        }
    }
}

fn unseal_text(scope: &dyn OrgScope, sealed: &[u8]) -> Result<String, AgentError> {
    Ok(String::from_utf8_lossy(&scope.unseal_interim(sealed)?).into_owned())
}

async fn final_reply(scope: &dyn OrgScope, session_id: Uuid) -> Result<String, AgentError> {
    let mut after = 0u64;
    let mut reply = String::new();
    loop {
        let page = scope
            .messages()
            .list_paginated(session_id, after, 200)
            .await?;
        let Some(last) = page.last() else {
            return Ok(reply);
        };
        after = last.seq;
        if let Some(found) = page.iter().rfind(|m| m.role == MessageRole::Assistant) {
            reply = unseal_text(scope, &found.content_enc)?;
        }
    }
}

/// Why a failed task stopped, when it was recorded.
async fn failure_reason(
    scope: &dyn OrgScope,
    session_id: Uuid,
) -> Result<Option<String>, AgentError> {
    Ok(final_reply(scope, session_id)
        .await?
        .strip_prefix(FAILURE_PREFIX)
        .map(str::to_string))
}

/// Starts waiting handoffs that have a free slot, in every conversation. Normally a finishing
/// task starts the next one; this covers the case where that moment was lost, such as a
/// restart between a task finishing and the next one starting, so a waiting handoff does not
/// sit until its 24-hour hold runs out. Runs at start-up and every few minutes.
pub(crate) async fn start_waiting_everywhere(state: &ApiState, gov: &Arc<GovernanceHandles>) {
    let Ok(orgs) = state.store.list_org_ids().await else {
        return;
    };
    for org_id in orgs {
        let Ok(scope) = state.store.scope(org_id).await else {
            continue;
        };
        let Ok(task_sessions) = scope.background_tasks().task_session_ids().await else {
            continue;
        };
        // One waiting run per conversation is enough: starting the queue fills every free slot.
        let mut parents: HashMap<Uuid, Uuid> = HashMap::new();
        for session_id in task_sessions {
            let Ok(runs) = scope.runs().list_by_session(session_id).await else {
                continue;
            };
            for run in runs.into_iter().filter(is_waiting) {
                if let Ok(Some(task)) = scope.background_tasks().get(run.id).await {
                    parents.entry(task.parent_session_id).or_insert(run.id);
                }
            }
        }
        let principal = AuthPrincipal {
            org_id,
            subject_id: crate::api::owner_subject(org_id),
            residency: crate::runtime::residency_from_env(),
        };
        for waiting_run in parents.into_values() {
            start_queued(state, gov, &principal, waiting_run).await;
        }
    }
}

/// Starts waiting handoffs for the conversation that `finished_run` belonged to, while there
/// are free slots and the target bot is not already busy with an earlier message.
pub(crate) async fn start_queued(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: &AuthPrincipal,
    finished_run: Uuid,
) {
    if let Err(err) = start_queued_inner(state, gov, principal, finished_run).await {
        tracing::warn!(%finished_run, %err, "could not start a waiting task");
    }
}

async fn start_queued_inner(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: &AuthPrincipal,
    finished_run: Uuid,
) -> Result<(), AgentError> {
    let scope = state.store.scope(principal.org_id).await?;
    let Some(finished) = scope.background_tasks().get(finished_run).await? else {
        return Ok(());
    };
    let mut active = 0;
    let mut busy_bots: Vec<Uuid> = Vec::new();
    let mut waiting = Vec::new();
    for task in scope
        .background_tasks()
        .list_by_parent(finished.parent_session_id)
        .await?
    {
        let Some(run) = scope.runs().get(task.run_id).await? else {
            continue;
        };
        if receipts::is_finished(run.state) || stopped_by_pause(scope.as_ref(), &run).await? {
            continue;
        }
        if is_waiting(&run) {
            // A waiting task the person paused stays where it is until resumed.
            if !scope.run_pauses().is_paused(run.id).await? {
                waiting.push((task, run));
            }
            continue;
        }
        active += 1;
        if let Some(bot) = thread_partner_id(scope.as_ref(), &task).await? {
            busy_bots.push(bot);
        }
    }
    waiting.sort_by_key(|(_, run)| run.created_at);
    for (task, run) in waiting {
        if active >= MAX_ACTIVE {
            break;
        }
        let partner = thread_partner_id(scope.as_ref(), &task).await?;
        if partner.is_some_and(|bot| busy_bots.contains(&bot)) {
            continue;
        }
        // Takes the run out of the waiting list before it starts, so it starts once.
        if !scope
            .runs()
            .claim(run.id, &gov.worker_id, Utc::now(), RUN_LEASE_SECS)
            .await?
        {
            continue;
        }
        let Some(model) = crate::api::run_model(gov, scope.as_ref(), &run).await else {
            tracing::warn!(run_id = %run.id, "cannot start a waiting task with no known model");
            continue;
        };
        active += 1;
        if let Some(bot) = partner {
            busy_bots.push(bot);
        }
        spawn_run_boxed(
            state.clone(),
            Arc::clone(gov),
            principal.clone(),
            task.task_session_id,
            run.id,
            model,
        )
        .await;
    }
    Ok(())
}

/// Posts a finished task's outcome into the conversation that asked for it, once.
pub(crate) async fn report_finished(scope: &dyn OrgScope, run_id: Uuid) -> Result<(), AgentError> {
    // Most runs are not tasks and need not wait for each other.
    if scope.background_tasks().get(run_id).await?.is_none() {
        return Ok(());
    }
    let _one_at_a_time = REPORTING.lock().await;
    let Some(task) = scope.background_tasks().get(run_id).await? else {
        return Ok(());
    };
    if task.reported_at.is_some() {
        return Ok(());
    }
    let Some(run) = scope.runs().get(run_id).await? else {
        return Ok(());
    };
    if !receipts::is_finished(run.state) {
        return Ok(());
    }
    let Some(parent) = scope.sessions().get(task.parent_session_id).await? else {
        return Ok(());
    };
    if !scope
        .background_tasks()
        .mark_reported(run_id, Utc::now())
        .await?
    {
        return Ok(());
    }
    if wants_follow_up(scope, &task, run.state).await? {
        crate::loops::put_doc(scope, FOLLOW_UP_KIND, run_id, &parent.id).await?;
    }
    let title = unseal_text(scope, &task.title_enc)?;
    let (heading, body) = match run.state {
        RunState::Completed => ("finished", final_reply(scope, task.task_session_id).await?),
        RunState::Cancelled => (
            "cancelled",
            "It was stopped before it finished.".to_string(),
        ),
        _ => (
            "failed",
            match failure_reason(scope, task.task_session_id).await? {
                Some(reason) => format!("It stopped: {reason}"),
                None => "It did not finish. Open the task to see what it did.".to_string(),
            },
        ),
    };
    let text = match thread_partner(scope, &task).await? {
        Some(name) if run.state == RunState::Completed => {
            format!("**Reply from {name}**\n\n{body}")
        }
        Some(name) => format!("**{name} did not reply: {heading}**\n\n{body}"),
        None => format!("**Background task {heading}: {title}**\n\n{body}"),
    };
    scope
        .messages()
        .append(
            parent.id,
            parent.subject_id,
            MessageRole::Assistant,
            scope.seal_interim(text.as_bytes())?,
            "interim-v1",
            run.tainted,
        )
        .await?;
    Ok(())
}

/// The bot at the other end, if this task is one message in a standing conversation.
async fn thread_partner(
    scope: &dyn OrgScope,
    task: &BackgroundTaskRecord,
) -> Result<Option<String>, AgentError> {
    let Some(bot_id) = thread_partner_id(scope, task).await? else {
        return Ok(None);
    };
    Ok(scope.bots().get(bot_id).await?.map(|b| b.name))
}

/// Whether this task is work that one bot handed to another with `delegate_to_bot`.
async fn is_delegated(
    scope: &dyn OrgScope,
    task: &BackgroundTaskRecord,
) -> Result<bool, AgentError> {
    Ok(scope
        .sessions()
        .get(task.task_session_id)
        .await?
        .and_then(|s| s.title)
        .is_some_and(|t| t.starts_with(DELEGATED_TITLE_PREFIX)))
}

/// Whether a bot is owed a turn to react once this task has ended as `state`: it messaged the
/// other bot and got an answer, or it handed over work that is done or has failed. Not when a
/// person asked the other bot directly (an `@mention`), nor when a person stopped the work.
async fn wants_follow_up(
    scope: &dyn OrgScope,
    task: &BackgroundTaskRecord,
    state: RunState,
) -> Result<bool, AgentError> {
    let wanted = match state {
        RunState::Completed => {
            thread_partner_id(scope, task).await?.is_some() || is_delegated(scope, task).await?
        }
        RunState::Failed => is_delegated(scope, task).await?,
        _ => false,
    };
    Ok(wanted && scope.runs().get(task.parent_run_id).await?.is_some())
}

/// Whether other bots are still working for a bot in this conversation, so that more results are
/// on their way. Work that a person paused does not count.
async fn more_results_coming(
    scope: &dyn OrgScope,
    parent_session: Uuid,
) -> Result<bool, AgentError> {
    for task in scope
        .background_tasks()
        .list_by_parent(parent_session)
        .await?
    {
        if let Some(run) = scope.runs().get(task.run_id).await?
            && !receipts::is_finished(run.state)
            && !scope.run_pauses().is_paused(run.id).await?
            && wants_follow_up(scope, &task, RunState::Completed).await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// How many turns in a row other bots' replies started since a person last wrote.
async fn automatic_turns(scope: &dyn OrgScope, session_id: Uuid) -> Result<usize, AgentError> {
    let mut after = 0u64;
    let mut automatic = 0;
    loop {
        let page = scope
            .messages()
            .list_paginated(session_id, after, 200)
            .await?;
        let Some(last) = page.last() else {
            return Ok(automatic);
        };
        after = last.seq;
        for m in page.iter().filter(|m| m.role == MessageRole::User) {
            automatic = if unseal_text(scope, &m.content_enc)?.starts_with(AUTO_TURN_MARKER) {
                automatic + 1
            } else {
                0
            };
        }
    }
}

/// After any run ends: gives the bot that asked for it a turn to react, and gives this
/// conversation's own bot the turn that had to wait while it was busy.
pub(crate) async fn follow_up_after(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: &AuthPrincipal,
    session_id: Uuid,
    run_id: Uuid,
) {
    let result = async {
        let scope = state.store.scope(principal.org_id).await?;
        if let Some(task) = scope.background_tasks().get(run_id).await? {
            follow_up(
                state,
                gov,
                principal,
                scope.as_ref(),
                task.parent_session_id,
            )
            .await?;
        }
        follow_up(state, gov, principal, scope.as_ref(), session_id).await
    }
    .await;
    if let Err(err) = result {
        tracing::warn!(%run_id, %err, "could not give the asking bot a turn");
    }
}

/// Starts the follow-up turns nobody else started, such as after a restart or when the asking
/// bot's run ended without an executor.
pub(crate) async fn follow_up_everywhere(state: &ApiState, gov: &Arc<GovernanceHandles>) {
    let Ok(orgs) = state.store.list_org_ids().await else {
        return;
    };
    for org_id in orgs {
        let Ok(scope) = state.store.scope(org_id).await else {
            continue;
        };
        let Ok(waiting) =
            crate::loops::list_docs::<Uuid>(scope.as_ref(), FOLLOW_UP_KIND, MAX_FOLLOW_UPS).await
        else {
            continue;
        };
        let principal = AuthPrincipal {
            org_id,
            subject_id: crate::api::owner_subject(org_id),
            residency: crate::runtime::residency_from_env(),
        };
        let parents: std::collections::BTreeSet<Uuid> =
            waiting.into_iter().map(|(_, parent)| parent).collect();
        for parent in parents {
            if let Err(err) = follow_up(state, gov, &principal, scope.as_ref(), parent).await {
                tracing::warn!(session_id = %parent, %err, "could not give the asking bot a turn");
            }
        }
    }
}

/// Hands everything other bots have answered in `parent_session` to its bot, in one new turn.
///
/// While that bot is still working, or waits for an approval, the results stay stored; the end
/// of that run calls this again. At most `MAX_AUTO_TURNS` such turns run without a person. The
/// last of them waits for the results still to come, so none is left out.
async fn follow_up(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: &AuthPrincipal,
    scope: &dyn OrgScope,
    parent_session: Uuid,
) -> Result<(), AgentError> {
    let _one_at_a_time = FOLLOWING_UP.lock().await;
    let mut tasks = Vec::new();
    for (run_id, parent) in
        crate::loops::list_docs::<Uuid>(scope, FOLLOW_UP_KIND, MAX_FOLLOW_UPS).await?
    {
        if parent != parent_session {
            continue;
        }
        let task = scope.background_tasks().get(run_id).await?;
        let run = scope.runs().get(run_id).await?;
        match (task, run) {
            (Some(task), Some(run)) => tasks.push((task, run)),
            _ => {
                scope.loop_docs().delete(FOLLOW_UP_KIND, run_id).await?;
            }
        }
    }
    if tasks.is_empty() {
        return Ok(());
    }
    tasks.sort_by_key(|(task, run)| (run.finished_at, task.created_at));

    let parent = scope.sessions().get(parent_session).await?;
    let automatic = automatic_turns(scope, parent_session).await?;
    let Some(parent) = parent.filter(|_| automatic < MAX_AUTO_TURNS) else {
        // The conversation is gone, or a person has to step in first. The results are posted in
        // the conversation, where the bot reads them when the person writes.
        for (task, _) in &tasks {
            scope
                .loop_docs()
                .delete(FOLLOW_UP_KIND, task.run_id)
                .await?;
        }
        return Ok(());
    };
    let busy = scope
        .runs()
        .list_by_session(parent.id)
        .await?
        .iter()
        .any(|r| !receipts::is_finished(r.state));
    if busy || (automatic + 1 == MAX_AUTO_TURNS && more_results_coming(scope, parent.id).await?) {
        return Ok(());
    }

    let tainted = tasks.iter().any(|(_, run)| run.tainted);
    let text = follow_up_text(scope, &tasks).await?;
    let mut model = None;
    for run_id in [tasks[0].0.parent_run_id, tasks[0].0.run_id] {
        if model.is_none()
            && let Some(run) = scope.runs().get(run_id).await?
        {
            model = crate::api::run_model(gov, scope, &run).await;
        }
    }
    let model =
        model.ok_or_else(|| AgentError::ToolFailed("the bot's model is not known".into()))?;
    scope
        .messages()
        .append(
            parent.id,
            parent.subject_id,
            MessageRole::User,
            scope.seal_interim(text.as_bytes())?,
            "interim-v1",
            tainted,
        )
        .await?;
    let new_run = Uuid::new_v4();
    let now = Utc::now();
    scope
        .runs()
        .create(RunRecord {
            id: new_run,
            org_id: principal.org_id,
            session_id: parent.id,
            bot_id: parent.bot_id,
            state: RunState::Queued,
            claimed_by: Some(gov.worker_id.clone()),
            claim_expires_at: Some(now + chrono::Duration::seconds(RUN_LEASE_SECS)),
            tainted,
            created_at: now,
            finished_at: None,
        })
        .await?;
    for (task, _) in &tasks {
        scope
            .loop_docs()
            .delete(FOLLOW_UP_KIND, task.run_id)
            .await?;
    }
    append_audit(scope, principal, "run.queued", &new_run.to_string())
        .await
        .map_err(|_| AgentError::ToolFailed("could not record the follow-up turn".into()))?;
    spawn_run_boxed(
        state.clone(),
        Arc::clone(gov),
        principal.clone(),
        parent.id,
        new_run,
        model,
    )
    .await;
    Ok(())
}

/// The message that opens a follow-up turn: who answered, what each said, and what to do next.
async fn follow_up_text(
    scope: &dyn OrgScope,
    tasks: &[(BackgroundTaskRecord, RunRecord)],
) -> Result<String, AgentError> {
    let limit = MAX_REPLY_CHARS.min(MAX_FOLLOW_UP_CHARS / tasks.len().max(1));
    let mut names: Vec<String> = Vec::new();
    let mut parts = Vec::new();
    let mut delegated = false;
    for (task, run) in tasks {
        delegated |= is_delegated(scope, task).await?;
        let name = match scope.sessions().get(task.task_session_id).await? {
            Some(session) => scope.bots().get(session.bot_id).await?.map(|b| b.name),
            None => None,
        }
        .unwrap_or_else(|| "a deleted bot".to_string());
        let body = if run.state == RunState::Failed {
            let reason = failure_reason(scope, task.task_session_id)
                .await?
                .unwrap_or_else(|| "no reason was recorded".to_string());
            format!("This work failed and has no result: {reason}")
        } else {
            final_reply(scope, task.task_session_id).await?
        };
        let body: String = body.chars().take(limit).collect();
        parts.push(if tasks.len() == 1 {
            body
        } else {
            format!(
                "## {name}: {}\n{body}",
                unseal_text(scope, &task.title_enc)?
            )
        });
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let next = if delegated {
        "Continue: use this result to finish what the person asked, or delegate again if more work \
         is needed."
    } else {
        "Continue: answer them with message_bot if you need more from them, or give the person \
         the result."
    };
    Ok(format!(
        "{AUTO_TURN_MARKER}{}]\n{}\n\n{next}",
        names.join(", "),
        parts.join("\n\n")
    ))
}

pub(crate) async fn report_quietly(scope: &dyn OrgScope, run_id: Uuid) {
    if let Err(err) = report_finished(scope, run_id).await {
        tracing::warn!(%run_id, %err, "could not report a background task");
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ActivityStep {
    /// Something the bot said between tool calls.
    Note { text: String },
    Tool {
        call_id: String,
        tool: String,
        args_redacted: String,
        summary_redacted: Option<String>,
        tainted: bool,
        status: &'static str,
        started_at: DateTime<Utc>,
        finished_at: Option<DateTime<Utc>>,
    },
}

#[derive(Debug, Serialize)]
struct RunActivityView {
    run_id: Uuid,
    state: RunState,
    tainted: bool,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    steps: Vec<ActivityStep>,
    /// The closing reply, also stored as a message.
    reply: Option<String>,
    /// Why it stopped, when it failed and the reason was recorded.
    failure: Option<String>,
    /// The model that wrote the reply (the latest step, while there is none), when the one asked
    /// could not.
    answered_by: Option<String>,
    /// Files it wrote and pages it published (spec 017 results).
    outputs: Vec<crate::long_running::JobOutput>,
    /// Web links in its closing reply.
    links: Vec<String>,
}

/// True when a finished tool call did not do what was asked. Tools report failure back to the
/// model as text rather than ending the run, in one of three server-written shapes: `ok: false`
/// in the result, an `error: ` prefix, or a command's non-zero `exit code` on the first line.
pub(crate) fn tool_failed(out: &crate::agent_loop::ToolOutput) -> bool {
    if out.raw_json.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
        return true;
    }
    if out.summary.starts_with("error: ") {
        return true;
    }
    out.summary
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("exit code "))
        .and_then(|code| code.trim().parse::<i64>().ok())
        .is_some_and(|code| code != 0)
}

/// Rebuilds what a run did from its stored steps. Arguments come from what the model asked
/// for, never from the executed step, which may have private values put back into it.
async fn activity(scope: &dyn OrgScope, run: RunRecord) -> Result<RunActivityView, AgentError> {
    let mut steps = Vec::new();
    let mut reply = None;
    let mut failure = None;
    let mut answered_by = None;
    let mut requested: HashMap<String, String> = HashMap::new();
    let mut outputs: Vec<crate::long_running::JobOutput> = Vec::new();
    for step in scope.steps().list_steps(run.id).await? {
        let intent: StepIntent =
            serde_json::from_slice(&scope.unseal_interim(&step.intent_enc)?)
                .map_err(|e| AgentError::ToolFailed(format!("stored step is unreadable: {e}")))?;
        let result: Option<StepResult> = match &step.result_enc {
            Some(sealed) => serde_json::from_slice(&scope.unseal_interim(sealed)?).ok(),
            None => None,
        };
        if intent.kind == StepKind::Failed {
            failure = result.and_then(|r| r.tool_output).map(|o| o.summary);
        } else if intent.kind == StepKind::ToolCall {
            let Some(call) = intent.tool_call else {
                continue;
            };
            let output = result.and_then(|r| r.tool_output);
            if let Some(made) = requested
                .get(&call.id)
                .and_then(|args| crate::long_running::output_of(&call.name, args))
                && !outputs.contains(&made)
            {
                outputs.push(made);
            }
            let status = match (&output, step.finished_at) {
                (Some(o), Some(_)) if tool_failed(o) => "failed",
                (_, Some(_)) => "completed",
                // The run ended before this step did: it was stopped, not still running.
                (_, None) if receipts::is_finished(run.state) => "stopped",
                (_, None) => "pending",
            };
            steps.push(ActivityStep::Tool {
                args_redacted: requested.get(&call.id).cloned().unwrap_or_default(),
                call_id: call.id,
                tool: call.name,
                tainted: output.as_ref().is_some_and(|o| o.tainted),
                summary_redacted: output.map(|o| redact_tool_args(&o.summary)),
                status,
                started_at: step.started_at,
                finished_at: step.finished_at,
            });
        } else if let Some(result) = result {
            for call in &result.tool_calls {
                requested.insert(call.id.clone(), redact_tool_args(&call.arguments_json));
            }
            answered_by = result.answered_by;
            if !result.assistant_text.is_empty() {
                if result.tool_calls.is_empty() {
                    reply = Some(result.assistant_text);
                } else {
                    steps.push(ActivityStep::Note {
                        text: result.assistant_text,
                    });
                }
            }
        }
    }
    Ok(RunActivityView {
        run_id: run.id,
        state: run.state,
        tainted: run.tainted,
        created_at: run.created_at,
        finished_at: run.finished_at,
        steps,
        links: reply
            .as_deref()
            .map(crate::long_running::links_in)
            .unwrap_or_default(),
        reply,
        failure,
        answered_by,
        outputs,
    })
}

#[derive(Debug, Serialize)]
struct TaskView {
    run_id: Uuid,
    /// The bot doing the work.
    bot_id: Uuid,
    bot_name: String,
    /// `thread` for a message in a conversation with a bot, `task` for anything else.
    kind: &'static str,
    /// What it answered, once it has finished.
    reply: Option<String>,
    /// Why it stopped, when it failed and the reason was recorded.
    failure: Option<String>,
    /// The task's own conversation, which the panel opens.
    task_session_id: Uuid,
    /// Accepted, but waiting for a free slot.
    waiting: bool,
    /// Paused by the user; resume carries on from the same point (spec 017).
    paused: bool,
    /// Running, but nothing has happened for a while (spec 017).
    stalled: bool,
    last_progress_at: DateTime<Utc>,
    /// What it has cost so far.
    cost_micro_eur: i64,
    title: String,
    instructions: String,
    state: RunState,
    tainted: bool,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

fn internal(err: &AgentError) -> ApiError {
    ApiError::internal(err.to_string())
}

async fn require_session(scope: &dyn OrgScope, session_id: Uuid) -> Result<(), ApiError> {
    scope
        .sessions()
        .get(session_id)
        .await?
        .map(|_| ())
        .ok_or_else(|| ApiError::not_found("session not found"))
}

async fn list_tasks(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<Json<Vec<TaskView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    require_session(scope.as_ref(), session_id).await?;
    let mut out = Vec::new();
    for task in scope.background_tasks().list_by_parent(session_id).await? {
        let Some(run) = scope.runs().get(task.run_id).await? else {
            continue;
        };
        // Catches tasks finished by a recovery worker or stopped while idle.
        report_quietly(scope.as_ref(), run.id).await;
        let first = scope
            .messages()
            .list_paginated(task.task_session_id, 0, 1)
            .await?;
        let instructions = match first.first() {
            Some(m) => unseal_text(scope.as_ref(), &m.content_enc).map_err(|e| internal(&e))?,
            None => String::new(),
        };
        let task_bot = scope
            .sessions()
            .get(task.task_session_id)
            .await?
            .map(|s| s.bot_id);
        let bot_name = match task_bot {
            Some(id) => scope.bots().get(id).await?.map(|b| b.name),
            None => None,
        }
        .unwrap_or_default();
        let reply = if run.state == RunState::Completed {
            let text = final_reply(scope.as_ref(), task.task_session_id)
                .await
                .map_err(|e| internal(&e))?;
            Some(text.chars().take(4_000).collect())
        } else {
            None
        };
        let failure = if run.state == RunState::Failed {
            failure_reason(scope.as_ref(), task.task_session_id)
                .await
                .map_err(|e| internal(&e))?
        } else {
            None
        };
        let is_thread = thread_partner_id(scope.as_ref(), &task)
            .await
            .map_err(|e| internal(&e))?
            .is_some();
        let progress = crate::long_running::run_progress(scope.as_ref(), &run, Utc::now()).await?;
        out.push(TaskView {
            paused: progress.paused,
            stalled: progress.stalled,
            last_progress_at: progress.last_progress_at,
            cost_micro_eur: progress.cost_micro_eur,
            run_id: run.id,
            bot_id: task_bot.unwrap_or_default(),
            bot_name,
            kind: if is_thread { "thread" } else { "task" },
            reply,
            failure,
            task_session_id: task.task_session_id,
            waiting: is_waiting(&run),
            title: unseal_text(scope.as_ref(), &task.title_enc).map_err(|e| internal(&e))?,
            instructions,
            state: run.state,
            tainted: run.tainted,
            created_at: task.created_at,
            finished_at: run.finished_at,
        });
    }
    Ok(Json(out))
}

async fn run_activity(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<RunActivityView>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    let view = activity(scope.as_ref(), run)
        .await
        .map_err(|e| internal(&e))?;
    Ok(Json(view))
}

async fn session_runs(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<Json<Vec<RunActivityView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    require_session(scope.as_ref(), session_id).await?;
    let mut runs = scope.runs().list_by_session(session_id).await?;
    runs.sort_by_key(|r| r.created_at);
    // The most recent are the ones a reader scrolls to.
    let skip = runs.len().saturating_sub(100);
    let mut out = Vec::new();
    for run in runs.into_iter().skip(skip) {
        out.push(
            activity(scope.as_ref(), run)
                .await
                .map_err(|e| internal(&e))?,
        );
    }
    Ok(Json(out))
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/sessions/{id}/tasks", get(list_tasks))
        .route("/v1/sessions/{id}/runs", get(session_runs))
        .route("/v1/runs/{id}/activity", get(run_activity))
}

#[cfg(test)]
mod fleet_tests {
    use super::*;

    fn bot(name: &str) -> BotRecord {
        BotRecord {
            id: Uuid::new_v4(),
            org_id: uggla_core::OrgId::new(),
            name: name.into(),
            owner_subject: uggla_core::SubjectId::new(),
            config: json!({"system_prompt": "  Does   research. ", "model": " m1 "}),
            state: BotState::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn a_bot_is_found_by_name_ignoring_case_or_by_id() {
        let bots = vec![bot("Researcher"), bot("Scribe")];
        assert_eq!(
            resolve_bot(&bots, " researcher ").unwrap().name,
            "Researcher"
        );
        assert_eq!(
            resolve_bot(&bots, &bots[1].id.to_string()).unwrap().name,
            "Scribe"
        );
    }

    #[test]
    fn unknown_and_ambiguous_names_say_what_to_do() {
        let bots = vec![bot("Twin"), bot("twin")];
        assert!(
            resolve_bot(&bots, "twin")
                .unwrap_err()
                .contains("use its id")
        );
        assert!(
            resolve_bot(&bots, "ghost")
                .unwrap_err()
                .contains("list_bots")
        );
    }

    #[test]
    fn the_role_and_model_are_tidied() {
        let b = bot("x");
        assert_eq!(role_snippet(&b), "Does research.");
        assert_eq!(bot_model(&b).as_deref(), Some("m1"));
    }

    fn named(name: &str) -> BotRecord {
        let mut b = bot(name);
        b.name = name.into();
        b
    }

    #[test]
    fn a_mention_reaches_the_longest_matching_bot_name() {
        let bots = vec![named("Research"), named("Research Bot"), named("Scribe")];
        let own = Uuid::new_v4();
        let (found, said) = match_mention(&bots, own, "@Research Bot: find x").unwrap();
        assert_eq!(
            (found.name.as_str(), said.as_str()),
            ("Research Bot", "find x")
        );
        let (found, said) = match_mention(&bots, own, "  @research, hello").unwrap();
        assert_eq!((found.name.as_str(), said.as_str()), ("Research", "hello"));
    }

    #[test]
    fn something_that_is_not_a_clean_mention_is_left_to_the_bot_here() {
        let bots = vec![named("Scribe")];
        let own = Uuid::new_v4();
        assert!(match_mention(&bots, own, "hello @Scribe").is_none());
        assert!(match_mention(&bots, own, "@Scribes please").is_none());
        assert!(
            match_mention(&bots, own, "@Scribe").is_none(),
            "nothing was said to it"
        );
        assert!(match_mention(&bots, own, "@Nobody hi").is_none());
        // Naming the bot you are already talking to is just a normal message.
        assert!(match_mention(&bots, bots[0].id, "@Scribe hi").is_none());
    }

    #[test]
    fn lending_the_computer_is_noticed() {
        assert!(wants_shared_computer(
            &json!({"bot": "x", "share_computer": true})
        ));
        assert!(!wants_shared_computer(
            &json!({"bot": "x", "share_computer": false})
        ));
        assert!(!wants_shared_computer(&json!({"bot": "x"})));
    }
}

#[cfg(test)]
mod step_outcome_tests {
    use super::tool_failed;
    use crate::agent_loop::ToolOutput;
    use serde_json::{Value, json};

    fn out(summary: &str, raw: Value) -> ToolOutput {
        ToolOutput {
            summary: summary.into(),
            raw_json: raw,
            idempotent: false,
            tainted: true,
        }
    }

    #[test]
    fn a_step_failed_only_when_the_tool_said_so() {
        assert!(!tool_failed(&out("exit code 0\nhello", Value::Null)));
        assert!(tool_failed(&out(
            "exit code 127\nsh: yt-dlp: not found",
            Value::Null
        )));
        assert!(tool_failed(&out(
            "error: the page could not be opened",
            Value::Null
        )));
        assert!(tool_failed(&out(
            "That path is refused.",
            json!({"ok": false})
        )));
        assert!(!tool_failed(&out("3 files", json!({"ok": true}))));
        // Words in the output are not a failure: only the server-written shapes count.
        assert!(!tool_failed(&out("the log says error: none", Value::Null)));
    }
}
