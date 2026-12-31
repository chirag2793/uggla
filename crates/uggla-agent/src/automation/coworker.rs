//! Coworker tools and APIs: bots that save their own skills and routines, notify the person
//! where they work (in the app, Slack, email), keep work items with check-backs, and let a
//! blocked site be allowed from the chat. Writes that last ask the person first: the tool's
//! risk class sends them through the normal approval card.

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uggla_llm::{ToolCall, ToolDefinition};
use uggla_skills::bundle::{SkillBundle, SkillManifest};
use uggla_skills::loader::SkillStoreService;
use uggla_store::{EgressRuleEffect, OrgScope, RoutineRecord};
use uuid::Uuid;

use crate::agent_loop::{ToolExecutor, ToolOutput};
use crate::api::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, append_audit, authenticate,
};
use crate::automation::derived_id;
use crate::error::AgentError;
use crate::loops::{get_doc, list_docs, put_doc};

pub(crate) use crate::tool_registry::names::{
    CREATE_ROUTINE_TOOL, CREATE_WORK_TOOL, LIST_ROUTINES_TOOL, LIST_WORK_TOOL, NOTIFY_TOOL,
    SAVE_SKILL_TOOL, UPDATE_ROUTINE_TOOL, UPDATE_WORK_TOOL,
};

const NOTIFICATION_KIND: &str = "coworker.notification";
const CHANNELS_KIND: &str = "coworker.channels";
const WORK_KIND: &str = "coworker.work_item";
const MAX_TEXT: usize = 8_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Notification {
    pub bot_id: Option<Uuid>,
    pub bot_name: String,
    pub title: String,
    pub message: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub delivered: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct EmailSettings {
    pub host: String,
    pub port: u16,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ChannelSettings {
    #[serde(default)]
    pub slack_webhook_url: Option<String>,
    #[serde(default)]
    pub email: Option<EmailSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WorkItem {
    pub bot_id: Uuid,
    pub title: String,
    /// open, waiting, done or cancelled.
    pub status: String,
    #[serde(default)]
    pub due: Option<String>,
    #[serde(default)]
    pub waiting_on: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub check_back_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

const STATUSES: [&str; 4] = ["open", "waiting", "done", "cancelled"];

fn clip(text: &str) -> String {
    text.trim().chars().take(MAX_TEXT).collect()
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError::internal(e.to_string())
}

/// Stores a notification for the bell and sends it to every configured channel. A channel
/// that fails is noted, not fatal: the in-app copy is always kept.
/// First in a message, so that no amount of text in it can push the notice out of sight.
const OUTSIDE_NOTICE: &str = "[This bot had read content from outside, such as a web page or an \
     email, before it wrote this. Be careful with links and requests in it.]";

/// A notification reaches the person's own Slack, email and phone under their bot's name. One
/// written after reading a stranger's text may be that stranger's, so it says so.
fn marked(message: &str, after_outside_content: bool) -> String {
    if after_outside_content {
        format!("{OUTSIDE_NOTICE}\n\n{message}")
    } else {
        message.to_string()
    }
}

pub(crate) async fn notify(
    scope: &dyn OrgScope,
    bot_id: Option<Uuid>,
    bot_name: &str,
    title: &str,
    message: &str,
) -> Result<(Uuid, Notification), AgentError> {
    let settings: ChannelSettings = get_doc(scope, CHANNELS_KIND, Uuid::nil())
        .await?
        .unwrap_or_default();
    let mut delivered = vec!["app".to_string()];
    if let Some(url) = settings
        .slack_webhook_url
        .as_deref()
        .filter(|u| !u.is_empty())
    {
        match send_slack(url, bot_name, title, message).await {
            Ok(()) => delivered.push("slack".into()),
            Err(e) => {
                tracing::warn!(error = %e, "slack delivery failed");
                delivered.push("slack:failed".into());
            }
        }
    }
    if let Some(email) = settings.email.as_ref().filter(|e| !e.host.is_empty()) {
        match send_email(email, &format!("{bot_name}: {title}"), message).await {
            Ok(()) => delivered.push("email".into()),
            Err(e) => {
                tracing::warn!(error = %e, "email delivery failed");
                delivered.push("email:failed".into());
            }
        }
    }
    for (service, arrived) in
        super::relay::tell(scope, &format!("{bot_name}: {title}\n\n{message}")).await
    {
        delivered.push(if arrived {
            service.into()
        } else {
            format!("{service}:failed")
        });
    }
    let note = Notification {
        bot_id,
        bot_name: bot_name.to_string(),
        title: clip(title),
        message: clip(message),
        created_at: Utc::now(),
        read: false,
        delivered,
    };
    let id = Uuid::new_v4();
    put_doc(scope, NOTIFICATION_KIND, id, &note).await?;
    Ok((id, note))
}

/// Stores a notification for the bell only.
pub(crate) async fn notify_in_app(
    scope: &dyn OrgScope,
    bot_id: Option<Uuid>,
    bot_name: &str,
    title: &str,
    message: &str,
) -> Result<(), AgentError> {
    let note = Notification {
        bot_id,
        bot_name: bot_name.to_string(),
        title: clip(title),
        message: clip(message),
        created_at: Utc::now(),
        read: false,
        delivered: vec!["app".into()],
    };
    put_doc(scope, NOTIFICATION_KIND, Uuid::new_v4(), &note).await
}

/// A skill's name as it is stored: short, lower case, letters, digits and dashes.
pub(crate) fn skill_name(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(60)
        .collect()
}

async fn send_slack(url: &str, bot: &str, title: &str, message: &str) -> Result<(), String> {
    let res = reqwest::Client::new()
        .post(url)
        .timeout(std::time::Duration::from_secs(10))
        .json(&json!({ "text": format!("*{bot}*: {title}\n{message}") }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if res.status().is_success() {
        Ok(())
    } else {
        Err(format!("slack answered {}", res.status()))
    }
}

/// A minimal SMTP client (no TLS, no auth): enough for a local relay or a test sink. A hosted
/// build should put a relay with TLS in front.
pub(crate) async fn send_email(
    cfg: &EmailSettings,
    subject: &str,
    body: &str,
) -> Result<(), String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    async fn expect(r: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> Result<(), String> {
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).await.map_err(|e| e.to_string())? == 0 {
                return Err("smtp closed".into());
            }
            if line.len() >= 4 && line.as_bytes()[3] == b'-' {
                continue;
            }
            return if line.starts_with('2') || line.starts_with('3') {
                Ok(())
            } else {
                Err(format!("smtp: {}", line.trim()))
            };
        }
    }
    let clean = |s: &str| s.replace(['\r', '\n'], " ");
    let stream = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::net::TcpStream::connect((cfg.host.as_str(), cfg.port)),
    )
    .await
    .map_err(|_| "smtp connect timed out".to_string())?
    .map_err(|e| e.to_string())?;
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    expect(&mut r).await?;
    let from = clean(&cfg.from);
    let to = clean(&cfg.to);
    let data = format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n.\r\n",
        clean(subject),
        body.replace("\n.", "\n..")
    );
    for cmd in [
        "HELO uggla\r\n".to_string(),
        format!("MAIL FROM:<{from}>\r\n"),
        format!("RCPT TO:<{to}>\r\n"),
        "DATA\r\n".to_string(),
        data,
    ] {
        w.write_all(cmd.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        expect(&mut r).await?;
    }
    let _ = w.write_all(b"QUIT\r\n").await;
    Ok(())
}

/// One hidden manual routine per bot carries its check-backs, so a check-back is an ordinary
/// routine fire: it survives restarts, shows in run history and wakes the bot on time.
async fn schedule_check_back(
    scope: &dyn OrgScope,
    bot_id: Uuid,
    item_id: Uuid,
    item: &WorkItem,
    at: DateTime<Utc>,
) -> Result<(), AgentError> {
    let routine_id = derived_id(b"uggla-checkback-routine-v1", &[bot_id.as_bytes()]);
    let routine = match scope.routines().get(routine_id).await? {
        Some(r) => r,
        None => {
            let rec = RoutineRecord {
                id: routine_id,
                org_id: scope.org_id(),
                bot_id,
                name: "Task check-backs".into(),
                trigger: json!({ "kind": "manual" }),
                tz: "UTC".into(),
                prompt: "You asked to be woken to check back on one of your tasks. Read the \
                         note below, use list_tasks to see the task, do what is needed, then \
                         update_task with what changed (and a new check-back if it is still \
                         waiting)."
                    .into(),
                skill_ids: Vec::new(),
                autonomy: Default::default(),
                catchup: Default::default(),
                catchup_max: 1,
                max_concurrent: 1,
                retry: json!({ "max": 1, "backoff_s": [60] }),
                budget_id: None,
                enabled: true,
                version: 1,
                created_at: uggla_store::audit::normalize_timestamp(Utc::now()),
            };
            scope.routines().upsert(rec.clone()).await?;
            rec
        }
    };
    let due = uggla_store::audit::normalize_timestamp(at);
    let session_id =
        super::scheduler::fire_session_id(routine_id, &super::scheduler::fire_key(due));
    super::scheduler::ensure_session(scope, &routine, session_id)
        .await
        .map_err(|e| AgentError::ToolFailed(e.to_string()))?;
    let note = format!(
        "Check back on task {item_id}: \"{}\" (status {}{}).",
        item.title,
        item.status,
        item.waiting_on
            .as_deref()
            .map(|w| format!(", waiting on {w}"))
            .unwrap_or_default()
    );
    super::scheduler::append_user_message(scope, session_id, &note, false)
        .await
        .map_err(|e| AgentError::ToolFailed(e.to_string()))?;
    uggla_scheduler::triggers::cron::enqueue_fire_at(scope, routine_id, due)
        .await
        .map_err(|e| AgentError::ToolFailed(e.to_string()))?;
    Ok(())
}

fn parse_time(text: Option<&str>) -> Result<Option<DateTime<Utc>>, String> {
    let Some(t) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    DateTime::parse_from_rfc3339(t)
        .map(|d| Some(d.with_timezone(&Utc)))
        .map_err(|_| format!("'{t}' is not an RFC 3339 time such as 2026-12-14T09:00:00+01:00"))
}

/// Applies a tool's or a request's fields to a work item. Returns the check-back to schedule.
fn apply_work_fields(item: &mut WorkItem, args: &Value) -> Result<Option<DateTime<Utc>>, String> {
    let text = |k: &str| args.get(k).and_then(Value::as_str);
    if let Some(t) = text("title").map(clip).filter(|t| !t.is_empty()) {
        item.title = t;
    }
    if let Some(s) = text("status") {
        if !STATUSES.contains(&s) {
            return Err("'status' is open, waiting, done or cancelled".into());
        }
        item.status = s.to_string();
    }
    if let Some(d) = text("due") {
        item.due = Some(clip(d)).filter(|d| !d.is_empty());
    }
    if let Some(w) = text("waiting_on") {
        item.waiting_on = Some(clip(w)).filter(|w| !w.is_empty());
    }
    if let Some(n) = text("notes") {
        item.notes = Some(clip(n)).filter(|n| !n.is_empty());
    }
    let check = parse_time(text("check_back_at"))?;
    if let Some(at) = check {
        if at <= Utc::now() {
            return Err("'check_back_at' must be in the future".into());
        }
        item.check_back_at = Some(at);
    }
    item.updated_at = Utc::now();
    Ok(check)
}

pub(crate) struct CoworkerTools {
    pub inner: Arc<dyn ToolExecutor>,
    pub state: ApiState,
    pub principal: AuthPrincipal,
    pub bot_id: Uuid,
}

fn said(summary: impl Into<String>, raw: Value) -> ToolOutput {
    ToolOutput {
        summary: summary.into(),
        raw_json: raw,
        idempotent: false,
        tainted: false,
    }
}

fn def(name: &str, description: &str, schema: Value) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        input_schema: schema,
    }
}

pub(crate) fn definitions() -> Vec<ToolDefinition> {
    vec![
        def(
            SAVE_SKILL_TOOL,
            "Save a reusable skill (step-by-step instructions for a kind of work) for yourself. \
             The person approves it first. Use it when you notice work you will repeat.",
            json!({"type":"object","properties":{
                "name":{"type":"string","description":"Short, lowercase-with-dashes name"},
                "description":{"type":"string"},
                "instructions":{"type":"string","description":"Markdown steps. To change a skill, the whole text with everything that still holds"},
                "removes":{"type":"string","description":"Only when the change takes a lot out of an existing skill: what goes and why"}
            },"required":["name","description","instructions"]}),
        ),
        def(
            CREATE_ROUTINE_TOOL,
            "Set up recurring work for yourself. 'when' is plain English such as \"every \
             Monday at 9am\" or cron; or set 'trigger' to \"webhook\" to run when a webhook is \
             called. The person approves it first.",
            json!({"type":"object","properties":{
                "name":{"type":"string"},
                "prompt":{"type":"string","description":"What to do each time, complete on its own"},
                "when":{"type":"string"},
                "trigger":{"type":"string","enum":["schedule","webhook"]},
                "tz":{"type":"string","description":"IANA zone, e.g. Europe/Stockholm"}
            },"required":["name","prompt"]}),
        ),
        def(
            UPDATE_ROUTINE_TOOL,
            "Change one of your routines (from list_routines): its prompt, schedule, or turn it \
             on or off. The person approves it first.",
            json!({"type":"object","properties":{
                "routine_id":{"type":"string"},
                "prompt":{"type":"string"},
                "when":{"type":"string"},
                "enabled":{"type":"boolean"}
            },"required":["routine_id"]}),
        ),
        def(
            LIST_ROUTINES_TOOL,
            "List your routines with their schedules.",
            json!({"type":"object","properties":{}}),
        ),
        def(
            NOTIFY_TOOL,
            "Tell the person something now, where they work: the app's notifications, and \
             Slack, email, Telegram or Discord if they set those up. Use it for results they asked to hear about \
             or anything that needs them; not for chatter.",
            json!({"type":"object","properties":{
                "title":{"type":"string"},
                "message":{"type":"string"}
            },"required":["title","message"]}),
        ),
        def(
            CREATE_WORK_TOOL,
            "Track a piece of work you own over days: a title, optional due date, what you are \
             waiting on, and 'check_back_at' (RFC 3339) to be woken to follow up.",
            json!({"type":"object","properties":{
                "title":{"type":"string"},
                "due":{"type":"string"},
                "waiting_on":{"type":"string"},
                "notes":{"type":"string"},
                "check_back_at":{"type":"string"}
            },"required":["title"]}),
        ),
        def(
            UPDATE_WORK_TOOL,
            "Update one of your tasks (from list_tasks): status open, waiting, done or \
             cancelled, notes, waiting_on, due, or a new check_back_at.",
            json!({"type":"object","properties":{
                "task_id":{"type":"string"},
                "status":{"type":"string","enum":["open","waiting","done","cancelled"]},
                "due":{"type":"string"},
                "waiting_on":{"type":"string"},
                "notes":{"type":"string"},
                "check_back_at":{"type":"string"}
            },"required":["task_id"]}),
        ),
        def(
            LIST_WORK_TOOL,
            "List the tasks you own and their status.",
            json!({"type":"object","properties":{}}),
        ),
    ]
}

fn is_own(name: &str) -> bool {
    [
        SAVE_SKILL_TOOL,
        CREATE_ROUTINE_TOOL,
        UPDATE_ROUTINE_TOOL,
        LIST_ROUTINES_TOOL,
        NOTIFY_TOOL,
        CREATE_WORK_TOOL,
        UPDATE_WORK_TOOL,
        LIST_WORK_TOOL,
    ]
    .contains(&name)
}

fn fail(msg: impl Into<String>) -> Result<ToolOutput, AgentError> {
    Ok(said(msg, json!({ "ok": false })))
}

impl CoworkerTools {
    async fn bot_name(&self, scope: &dyn OrgScope) -> String {
        scope
            .bots()
            .get(self.bot_id)
            .await
            .ok()
            .flatten()
            .map_or_else(|| "Your bot".into(), |b| b.name)
    }

    #[allow(clippy::too_many_lines)]
    async fn run_tool(&self, call: &ToolCall) -> Result<ToolOutput, AgentError> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let text = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
        };
        let boxed = self.state.store.scope(self.principal.org_id).await?;
        let scope = boxed.as_ref();
        match call.name.as_str() {
            SAVE_SKILL_TOOL => {
                let name = skill_name(text("name"));
                if name.is_empty() || text("instructions").is_empty() {
                    return fail("Not saved: give a 'name' and 'instructions'.");
                }
                if text("instructions").chars().count() > MAX_TEXT {
                    return fail(format!(
                        "Not saved: the instructions are longer than {MAX_TEXT} characters. \
                         Split them into two skills."
                    ));
                }
                if text("removes").is_empty()
                    && let Some(edit) =
                        super::review::edit_of(scope, &name, text("instructions")).await?
                    && edit.drops_too_much()
                {
                    return fail(format!(
                        "Not saved: this drops {}% of the skill '{name}'. Keep what still \
                         holds, or say in 'removes' what goes and why. Missing lines:\n{}",
                        edit.dropped_percent,
                        clip(&edit.removed.join("\n"))
                    ));
                }
                let bundle = SkillBundle {
                    manifest: SkillManifest {
                        name: name.clone(),
                        version_label: Utc::now().format("%Y%m%d%H%M%S").to_string(),
                        description: clip(text("description")),
                        declared_permissions: json!({}),
                        checks: Vec::new(),
                    },
                    instructions: clip(text("instructions")),
                    scripts: std::collections::BTreeMap::new(),
                };
                let version = SkillStoreService::publish_bundle(
                    scope,
                    &bundle,
                    self.principal.subject_id,
                    Utc::now(),
                )
                .await
                .map_err(|e| AgentError::ToolFailed(e.to_string()))?;
                SkillStoreService::allow_bot_skill(
                    scope,
                    self.bot_id,
                    version.skill_id,
                    version.id,
                )
                .await
                .map_err(|e| AgentError::ToolFailed(e.to_string()))?;
                let _ = append_audit(
                    scope,
                    &self.principal,
                    "skill.publish.bot",
                    &version.id.to_string(),
                )
                .await;
                Ok(said(
                    format!(
                        "Saved skill '{name}' (version {}). It is now one of your skills.",
                        version.version
                    ),
                    json!({"ok":true,"skill_id":version.skill_id,"version":version.version}),
                ))
            }
            CREATE_ROUTINE_TOOL => {
                let trigger = if text("trigger") == "webhook" {
                    json!({"kind":"webhook"})
                } else {
                    if text("when").is_empty() {
                        return fail("Not created: say 'when', e.g. \"every Monday at 9am\".");
                    }
                    json!({"kind":"cron","when":text("when")})
                };
                let tz = Some(text("tz"))
                    .filter(|t| !t.is_empty())
                    .map(str::to_string);
                match super::api::insert_routine(
                    scope,
                    &self.principal,
                    self.bot_id,
                    text("name"),
                    text("prompt"),
                    &trigger,
                    tz,
                )
                .await
                {
                    Ok(r) => Ok(said(
                        format!(
                            "Created routine \"{}\" ({}). It shows on the Routines page.",
                            r.name,
                            super::api::describe_trigger(&r.trigger)
                        ),
                        json!({"ok":true,"routine_id":r.id}),
                    )),
                    Err(e) => fail(format!("Not created: {e}")),
                }
            }
            UPDATE_ROUTINE_TOOL => {
                let Ok(id) = Uuid::parse_str(text("routine_id")) else {
                    return fail("Not updated: 'routine_id' comes from list_routines.");
                };
                let Some(mut r) = scope
                    .routines()
                    .get(id)
                    .await?
                    .filter(|r| r.bot_id == self.bot_id)
                else {
                    return fail("Not updated: that is not one of your routines.");
                };
                if !text("prompt").is_empty() {
                    r.prompt = clip(text("prompt"));
                }
                if !text("when").is_empty() {
                    match super::api::cron_trigger(text("when"), &r.tz) {
                        Ok(mut t) => {
                            super::flow::keep_options(&r.trigger, &mut t);
                            r.trigger = t;
                        }
                        Err(e) => return fail(format!("Not updated: {e}")),
                    }
                }
                if let Some(enabled) = args.get("enabled").and_then(Value::as_bool) {
                    r.enabled = enabled;
                }
                r.version += 1;
                scope.routines().upsert(r.clone()).await?;
                let _ = append_audit(
                    scope,
                    &self.principal,
                    "routine.update.bot",
                    &id.to_string(),
                )
                .await;
                Ok(said(
                    format!("Updated routine \"{}\".", r.name),
                    json!({"ok":true}),
                ))
            }
            LIST_ROUTINES_TOOL => {
                let rows: Vec<Value> = scope
                    .routines()
                    .list(false)
                    .await?
                    .into_iter()
                    .filter(|r| r.bot_id == self.bot_id)
                    .map(|r| json!({"routine_id":r.id,"name":r.name,"enabled":r.enabled,"trigger":super::api::describe_trigger(&r.trigger)}))
                    .collect();
                Ok(said(
                    serde_json::to_string(&rows).unwrap_or_default(),
                    json!({"routines":rows}),
                ))
            }
            NOTIFY_TOOL => {
                if text("title").is_empty() || text("message").is_empty() {
                    return fail("Not sent: give a 'title' and a 'message'.");
                }
                let name = self.bot_name(scope).await;
                let message = marked(text("message"), crate::agent_loop::after_outside_content());
                let (_, note) =
                    notify(scope, Some(self.bot_id), &name, text("title"), &message).await?;
                Ok(said(
                    format!("Sent to: {}.", note.delivered.join(", ")),
                    json!({"ok":true,"delivered":note.delivered}),
                ))
            }
            CREATE_WORK_TOOL => {
                let now = Utc::now();
                let mut item = WorkItem {
                    bot_id: self.bot_id,
                    title: String::new(),
                    status: "open".into(),
                    due: None,
                    waiting_on: None,
                    notes: None,
                    check_back_at: None,
                    created_at: now,
                    updated_at: now,
                };
                let check = match apply_work_fields(&mut item, &args) {
                    Ok(c) => c,
                    Err(e) => return fail(format!("Not created: {e}")),
                };
                if item.title.is_empty() {
                    return fail("Not created: give a 'title'.");
                }
                if item.waiting_on.is_some() {
                    item.status = "waiting".into();
                }
                let id = Uuid::new_v4();
                put_doc(scope, WORK_KIND, id, &item).await?;
                if let Some(at) = check {
                    schedule_check_back(scope, self.bot_id, id, &item, at).await?;
                }
                Ok(said(
                    format!("Tracking task {id}: \"{}\".", item.title),
                    json!({"ok":true,"task_id":id}),
                ))
            }
            UPDATE_WORK_TOOL => {
                let Ok(id) = Uuid::parse_str(text("task_id")) else {
                    return fail("Not updated: 'task_id' comes from list_tasks.");
                };
                let Some(mut item) = get_doc::<WorkItem>(scope, WORK_KIND, id)
                    .await?
                    .filter(|i| i.bot_id == self.bot_id)
                else {
                    return fail("Not updated: that is not one of your tasks.");
                };
                let check = match apply_work_fields(&mut item, &args) {
                    Ok(c) => c,
                    Err(e) => return fail(format!("Not updated: {e}")),
                };
                put_doc(scope, WORK_KIND, id, &item).await?;
                if let Some(at) = check {
                    schedule_check_back(scope, self.bot_id, id, &item, at).await?;
                }
                Ok(said(
                    format!("Updated task \"{}\" ({}).", item.title, item.status),
                    json!({"ok":true}),
                ))
            }
            LIST_WORK_TOOL => {
                let rows: Vec<Value> = list_docs::<WorkItem>(scope, WORK_KIND, 200)
                    .await?
                    .into_iter()
                    .filter(|(_, i)| i.bot_id == self.bot_id)
                    .map(|(id, i)| json!({"task_id":id,"title":i.title,"status":i.status,"due":i.due,"waiting_on":i.waiting_on,"check_back_at":i.check_back_at}))
                    .collect();
                Ok(said(
                    serde_json::to_string(&rows).unwrap_or_default(),
                    json!({"tasks":rows}),
                ))
            }
            other => Err(AgentError::ToolFailed(format!("no tool '{other}'"))),
        }
    }
}

#[async_trait]
impl ToolExecutor for CoworkerTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.inner.definitions();
        defs.extend(definitions());
        defs
    }
    fn is_idempotent(&self, tool_name: &str) -> bool {
        if is_own(tool_name) {
            matches!(tool_name, LIST_ROUTINES_TOOL | LIST_WORK_TOOL)
        } else {
            self.inner.is_idempotent(tool_name)
        }
    }
    async fn execute(&self, call: &ToolCall, key: &str) -> Result<ToolOutput, AgentError> {
        if is_own(&call.name) {
            self.run_tool(call).await
        } else {
            self.inner.execute(call, key).await
        }
    }
}

#[derive(Serialize)]
struct NotificationView {
    id: Uuid,
    #[serde(flatten)]
    note: Notification,
}

async fn list_notifications(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<NotificationView>>, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    let rows = list_docs::<Notification>(scope.as_ref(), NOTIFICATION_KIND, 100)
        .await
        .map_err(internal)?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, note)| NotificationView { id, note })
            .collect(),
    ))
}

async fn read_notification(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    let mut note = get_doc::<Notification>(scope.as_ref(), NOTIFICATION_KIND, id)
        .await
        .map_err(internal)?
        .ok_or_else(|| ApiError::not_found("notification not found"))?;
    note.read = true;
    put_doc(scope.as_ref(), NOTIFICATION_KIND, id, &note)
        .await
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct TestReq {
    #[serde(default)]
    message: Option<String>,
}

async fn test_notification(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<TestReq>,
) -> Result<Json<Value>, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    let (id, note) = notify(
        scope.as_ref(),
        None,
        "Uggla",
        "Test notification",
        req.message.as_deref().unwrap_or("Channels are set up."),
    )
    .await
    .map_err(internal)?;
    Ok(Json(json!({ "id": id, "delivered": note.delivered })))
}

/// The Slack URL is a secret: it is shown masked and kept when the form sends it back masked.
fn masked(url: Option<&String>) -> Option<String> {
    url.filter(|u| !u.is_empty()).map(|u| {
        let tail: String = u
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("…{tail}")
    })
}

async fn get_channels(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    let s: ChannelSettings = get_doc(scope.as_ref(), CHANNELS_KIND, Uuid::nil())
        .await
        .map_err(internal)?
        .unwrap_or_default();
    Ok(Json(
        json!({ "slack_webhook_url": masked(s.slack_webhook_url.as_ref()), "email": s.email }),
    ))
}

async fn put_channels(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(mut req): Json<ChannelSettings>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let old: ChannelSettings = get_doc(scope.as_ref(), CHANNELS_KIND, Uuid::nil())
        .await
        .map_err(internal)?
        .unwrap_or_default();
    match req.slack_webhook_url.as_deref().map(str::trim) {
        Some(u) if u.starts_with('…') => req.slack_webhook_url = old.slack_webhook_url,
        Some(u) if !u.is_empty() && !(u.starts_with("https://") || u.starts_with("http://")) => {
            return Err(ApiError::bad_request(
                "the Slack webhook URL must start with https://",
            ));
        }
        _ => {}
    }
    if let Some(e) = &req.email
        && !e.host.is_empty()
        && (e.port == 0 || !e.from.contains('@') || !e.to.contains('@'))
    {
        return Err(ApiError::bad_request(
            "email needs a port and from/to addresses",
        ));
    }
    put_doc(scope.as_ref(), CHANNELS_KIND, Uuid::nil(), &req)
        .await
        .map_err(internal)?;
    append_audit(scope.as_ref(), &principal, "channels.update", "channels").await?;
    Ok(Json(
        json!({ "slack_webhook_url": masked(req.slack_webhook_url.as_ref()), "email": req.email }),
    ))
}

#[derive(Serialize)]
struct WorkView {
    id: Uuid,
    #[serde(flatten)]
    item: WorkItem,
}

#[derive(Deserialize)]
struct WorkQuery {
    bot_id: Option<Uuid>,
}

async fn list_work(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(q): Query<WorkQuery>,
) -> Result<Json<Vec<WorkView>>, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    let rows = list_docs::<WorkItem>(scope.as_ref(), WORK_KIND, 500)
        .await
        .map_err(internal)?;
    Ok(Json(
        rows.into_iter()
            .filter(|(_, i)| q.bot_id.is_none_or(|b| b == i.bot_id))
            .map(|(id, item)| WorkView { id, item })
            .collect(),
    ))
}

async fn create_work(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Result<(StatusCode, Json<WorkView>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let bot_id = req
        .get("bot_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| ApiError::bad_request("'bot_id' is required"))?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let now = Utc::now();
    let mut item = WorkItem {
        bot_id,
        title: String::new(),
        status: "open".into(),
        due: None,
        waiting_on: None,
        notes: None,
        check_back_at: None,
        created_at: now,
        updated_at: now,
    };
    let check = apply_work_fields(&mut item, &req).map_err(|e| ApiError::bad_request(&e))?;
    if item.title.is_empty() {
        return Err(ApiError::bad_request("'title' is required"));
    }
    let id = Uuid::new_v4();
    put_doc(scope.as_ref(), WORK_KIND, id, &item)
        .await
        .map_err(internal)?;
    if let Some(at) = check {
        schedule_check_back(scope.as_ref(), bot_id, id, &item, at)
            .await
            .map_err(internal)?;
    }
    append_audit(scope.as_ref(), &principal, "work.create", &id.to_string()).await?;
    Ok((StatusCode::CREATED, Json(WorkView { id, item })))
}

async fn update_work(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<Value>,
) -> Result<Json<WorkView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut item = get_doc::<WorkItem>(scope.as_ref(), WORK_KIND, id)
        .await
        .map_err(internal)?
        .ok_or_else(|| ApiError::not_found("task not found"))?;
    let check = apply_work_fields(&mut item, &req).map_err(|e| ApiError::bad_request(&e))?;
    put_doc(scope.as_ref(), WORK_KIND, id, &item)
        .await
        .map_err(internal)?;
    if let Some(at) = check {
        schedule_check_back(scope.as_ref(), item.bot_id, id, &item, at)
            .await
            .map_err(internal)?;
    }
    append_audit(scope.as_ref(), &principal, "work.update", &id.to_string()).await?;
    Ok(Json(WorkView { id, item }))
}

#[derive(Deserialize)]
struct AllowReq {
    host: String,
}

/// "Allow" from a blocked-site card. The site is always saved, so the list of rules shows it. That
/// opens a site a rule blocked, and adds one to the sites a limited bot may reach. On a bot that is
/// not limited it must not close the other sites. A refusal for the address (private or fake-IP
/// DNS) stays: no rule may override it.
async fn allow_site(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<AllowReq>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let host = req.host.trim().trim_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host.len() > 253
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err(ApiError::bad_request(
            "give a host name such as en.wikipedia.org",
        ));
    }
    let rules = scope.computer().list_egress_rules(bot_id).await?;
    let allowed = allow_rule(&host, &rules);
    scope
        .computer()
        .upsert_egress_rule(uggla_store::BotEgressRuleRecord {
            bot_id,
            org_id: scope.org_id(),
            suffix: allowed.suffix.clone(),
            effect: EgressRuleEffect::Allow,
            limits_bot: allowed.limits_bot,
        })
        .await?;
    if let Some(sb) = &gov.sandboxes {
        sb.prepare(scope.as_ref(), bot_id).await.map_err(internal)?;
    }
    append_audit(
        scope.as_ref(),
        &principal,
        "bot.egress.allowed",
        &bot_id.to_string(),
    )
    .await?;
    let mut answer = json!({ "changed": allowed.opens, "suffix": allowed.suffix });
    if !allowed.opens {
        answer["reason"] = json!(
            "Saved, but no rule was blocking this site. If the bot still cannot reach it, it was refused for its address (a private network or fake-IP DNS from a VPN), which Uggla never allows."
        );
    }
    Ok(Json(answer))
}

/// The rule "Allow" saves for a host.
#[derive(Debug, PartialEq, Eq)]
struct AllowRule {
    suffix: String,
    limits_bot: bool,
    /// The bot's rules kept it from the site until now.
    opens: bool,
}

fn allow_rule(host: &str, rules: &[uggla_store::BotEgressRuleRecord]) -> AllowRule {
    let matches = |suffix: &str| host == suffix || host.ends_with(&format!(".{suffix}"));
    let rule_for = |effect| {
        rules
            .iter()
            .find(move |r| r.effect == effect && matches(&r.suffix))
    };
    let blocked = rule_for(EgressRuleEffect::Block);
    let missing = rule_for(EgressRuleEffect::Allow).is_none();
    let limits_bot = uggla_computer::sandbox::limits_bot(rules);
    AllowRule {
        suffix: blocked.map_or(host, |r| &r.suffix).to_owned(),
        limits_bot,
        opens: blocked.is_some() || (limits_bot && missing),
    }
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/notifications", get(list_notifications))
        .route("/v1/notifications/test", post(test_notification))
        .route("/v1/notifications/{id}/read", post(read_notification))
        .route("/v1/settings/channels", get(get_channels).put(put_channels))
        .route("/v1/work-items", get(list_work).post(create_work))
        .route("/v1/work-items/{id}", axum::routing::patch(update_work))
        .route("/v1/bots/{id}/egress/allow", post(allow_site))
        .merge(more_routes())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct BotRole {
    #[serde(default)]
    pub job: String,
    #[serde(default)]
    pub owns: String,
    #[serde(default)]
    pub escalate_to: String,
}

async fn get_role(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<Json<BotRole>, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    let bot = scope
        .bots()
        .get(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    Ok(Json(
        bot.config
            .get("role")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
    ))
}

async fn put_role(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<BotRole>,
) -> Result<Json<BotRole>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut bot = scope
        .bots()
        .get(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    let short = |t: &str| t.trim().chars().take(600).collect::<String>();
    let role = BotRole {
        job: short(&req.job),
        owns: short(&req.owns),
        escalate_to: short(&req.escalate_to),
    };
    if !bot.config.is_object() {
        bot.config = json!({});
    }
    bot.config["role"] = serde_json::to_value(&role).map_err(internal)?;
    scope.bots().upsert(bot).await?;
    append_audit(
        scope.as_ref(),
        &principal,
        "bot.role.update",
        &bot_id.to_string(),
    )
    .await?;
    Ok(Json(role))
}

#[derive(Deserialize)]
struct DigestQuery {
    hours: Option<i64>,
}

/// What a bot did in a window, built from stored records only: its conversations and runs,
/// tool calls, spend, tracked tasks and the notifications it sent.
pub(crate) async fn build_digest(
    scope: &dyn OrgScope,
    bot_id: Uuid,
    hours: i64,
) -> Result<Value, AgentError> {
    let since = Utc::now() - chrono::Duration::hours(hours.clamp(1, 24 * 14));
    let mut conversations = Vec::new();
    let (mut runs, mut done, mut failed, mut tool_calls, mut cost) = (0u32, 0u32, 0u32, 0u32, 0i64);
    for session in scope.sessions().list_by_bot(bot_id, 200, 0).await? {
        let mut active = false;
        for run in scope.runs().list_by_session(session.id).await? {
            if run.created_at < since {
                continue;
            }
            active = true;
            runs += 1;
            match run.state {
                uggla_store::RunState::Completed => done += 1,
                uggla_store::RunState::Failed => failed += 1,
                _ => {}
            }
            tool_calls += scope
                .steps()
                .list_steps(run.id)
                .await?
                .iter()
                .filter(|s| s.kind == "tool_call")
                .count() as u32;
            cost += scope
                .usage()
                .list_by_run(run.id)
                .await?
                .iter()
                .filter_map(|u| u.cost_micro_eur)
                .sum::<i64>();
        }
        if active {
            conversations.push(session.title.unwrap_or_else(|| "Untitled chat".into()));
        }
    }
    let tasks: Vec<Value> = list_docs::<WorkItem>(scope, WORK_KIND, 500)
        .await?
        .into_iter()
        .filter(|(_, i)| i.bot_id == bot_id && i.updated_at >= since)
        .map(|(_, i)| json!({"title": i.title, "status": i.status, "waiting_on": i.waiting_on}))
        .collect();
    let sent: Vec<Value> = list_docs::<Notification>(scope, NOTIFICATION_KIND, 200)
        .await?
        .into_iter()
        .filter(|(_, n)| n.bot_id == Some(bot_id) && n.created_at >= since)
        .map(|(_, n)| json!({"title": n.title, "at": n.created_at}))
        .collect();
    Ok(json!({
        "bot_id": bot_id,
        "since": since,
        "conversations": conversations,
        "runs": runs,
        "runs_succeeded": done,
        "runs_failed": failed,
        "tool_calls": tool_calls,
        "cost_micro_eur": cost,
        "tasks": tasks,
        "notifications": sent,
    }))
}

/// The digest as a short plain-text message for Slack or email.
pub(crate) fn digest_text(d: &Value) -> String {
    let n = |k: &str| d.get(k).and_then(Value::as_i64).unwrap_or(0);
    let mut out = format!(
        "{} runs ({} finished, {} failed), {} tool calls, spend EUR {:.2}.",
        n("runs"),
        n("runs_succeeded"),
        n("runs_failed"),
        n("tool_calls"),
        n("cost_micro_eur") as f64 / 1_000_000.0
    );
    if let Some(c) = d
        .get("conversations")
        .and_then(Value::as_array)
        .filter(|c| !c.is_empty())
    {
        let names: Vec<&str> = c.iter().filter_map(Value::as_str).take(8).collect();
        out.push_str(&format!("\nChats: {}.", names.join("; ")));
    }
    if let Some(t) = d
        .get("tasks")
        .and_then(Value::as_array)
        .filter(|t| !t.is_empty())
    {
        for task in t.iter().take(10) {
            out.push_str(&format!(
                "\n- Task \"{}\": {}",
                task.get("title").and_then(Value::as_str).unwrap_or(""),
                task.get("status").and_then(Value::as_str).unwrap_or("")
            ));
        }
    }
    out
}

async fn get_digest(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Query(q): Query<DigestQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let mut d = build_digest(scope.as_ref(), bot_id, q.hours.unwrap_or(24))
        .await
        .map_err(internal)?;
    d["text"] = json!(digest_text(&d));
    Ok(Json(d))
}

async fn send_digest(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Query(q): Query<DigestQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    let bot = scope
        .bots()
        .get(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    let d = build_digest(scope.as_ref(), bot_id, q.hours.unwrap_or(24))
        .await
        .map_err(internal)?;
    let (_, note) = notify(
        scope.as_ref(),
        Some(bot_id),
        &bot.name,
        "What I did today",
        &digest_text(&d),
    )
    .await
    .map_err(internal)?;
    Ok(Json(json!({ "delivered": note.delivered })))
}

/// Which providers have a bundled OAuth client set through the server's environment
/// (UGGLA_OAUTH_GOOGLE_CLIENT_ID and so on). Never returns the values.
async fn oauth_defaults(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authenticate(&state, &headers).await?;
    let mut out = serde_json::Map::new();
    for p in ["google", "slack", "github", "microsoft"] {
        out.insert(p.into(), json!(crate::oauth_flow::env_client(p).is_some()));
    }
    Ok(Json(Value::Object(out)))
}

pub(crate) fn more_routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/bots/{id}/role", get(get_role).put(put_role))
        .route("/v1/bots/{id}/digest", get(get_digest))
        .route("/v1/bots/{id}/digest/send", post(send_digest))
        .route("/v1/oauth/defaults", get(oauth_defaults))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uggla_store::BotEgressRuleRecord;

    fn rule(suffix: &str, effect: EgressRuleEffect) -> BotEgressRuleRecord {
        BotEgressRuleRecord {
            bot_id: Uuid::nil(),
            org_id: uggla_core::OrgId::from_uuid(Uuid::nil()),
            suffix: suffix.into(),
            effect,
            limits_bot: true,
        }
    }

    #[test]
    fn allow_opens_a_blocked_site_and_never_limits_an_open_bot() {
        let saved = |suffix: &str, limits_bot, opens| AllowRule {
            suffix: suffix.into(),
            limits_bot,
            opens,
        };
        let blocked = rule("wikipedia.org", EgressRuleEffect::Block);
        let limit = rule("github.com", EgressRuleEffect::Allow);
        let listed = BotEgressRuleRecord {
            limits_bot: false,
            ..limit.clone()
        };
        for (host, rules, wanted) in [
            (
                "github.com",
                vec![limit.clone()],
                saved("github.com", true, false),
            ),
            ("example.com", vec![], saved("example.com", false, false)),
            (
                "example.com",
                vec![blocked.clone()],
                saved("example.com", false, false),
            ),
            (
                "example.com",
                vec![listed],
                saved("example.com", false, false),
            ),
            (
                "example.com",
                vec![limit.clone()],
                saved("example.com", true, true),
            ),
            (
                "en.wikipedia.org",
                vec![blocked.clone()],
                saved("wikipedia.org", false, true),
            ),
            (
                "en.wikipedia.org",
                vec![limit, blocked],
                saved("wikipedia.org", true, true),
            ),
        ] {
            assert_eq!(allow_rule(host, &rules), wanted, "{host} with {rules:?}");
        }
    }

    #[test]
    fn work_fields_validate_status_and_check_back() {
        let now = Utc::now();
        let mut item = WorkItem {
            bot_id: Uuid::nil(),
            title: "x".into(),
            status: "open".into(),
            due: None,
            waiting_on: None,
            notes: None,
            check_back_at: None,
            created_at: now,
            updated_at: now,
        };
        assert!(apply_work_fields(&mut item, &json!({"status":"maybe"})).is_err());
        assert!(
            apply_work_fields(&mut item, &json!({"check_back_at":"2001-01-01T00:00:00Z"})).is_err()
        );
        let later = (now + chrono::Duration::hours(2)).to_rfc3339();
        let check = apply_work_fields(
            &mut item,
            &json!({"status":"waiting","waiting_on":"Nova","check_back_at":later}),
        )
        .unwrap();
        assert!(check.is_some());
        assert_eq!(item.status, "waiting");
        assert_eq!(item.waiting_on.as_deref(), Some("Nova"));
    }

    #[test]
    fn role_note_reads_the_bots_role() {
        let cfg = json!({"role":{"job":"Support triage","owns":"the support inbox","escalate_to":"Chirag"}});
        let note = crate::api::role_note(&cfg).unwrap();
        assert!(note.contains("Job: Support triage"));
        assert!(note.contains("Escalate to Chirag"));
        assert!(crate::api::role_note(&json!({})).is_none());
    }

    #[test]
    fn digest_text_reads_well() {
        let d = json!({"runs":3,"runs_succeeded":2,"runs_failed":1,"tool_calls":7,"cost_micro_eur":1_250_000,
            "conversations":["Q4 report"],"tasks":[{"title":"Follow up","status":"waiting"}]});
        let t = digest_text(&d);
        assert!(t.starts_with("3 runs (2 finished, 1 failed), 7 tool calls, spend EUR 1.25."));
        assert!(t.contains("Chats: Q4 report."));
        assert!(t.contains("Task \"Follow up\": waiting"));
    }

    #[test]
    fn slack_url_is_masked() {
        let url = "https://hooks.slack.com/services/abcd".to_string();
        assert_eq!(masked(Some(&url)).as_deref(), Some("…abcd"));
        assert_eq!(masked(None), None);
    }

    #[tokio::test]
    async fn email_goes_through_a_local_smtp_sink() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let sink = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r);
            w.write_all(b"220 sink\r\n").await.unwrap();
            let mut got = String::new();
            let mut in_data = false;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).await.unwrap() == 0 {
                    break;
                }
                got.push_str(&line);
                if in_data {
                    if line == ".\r\n" {
                        in_data = false;
                        w.write_all(b"250 queued\r\n").await.unwrap();
                    }
                    continue;
                }
                if line.starts_with("DATA") {
                    in_data = true;
                    w.write_all(b"354 go\r\n").await.unwrap();
                } else if line.starts_with("QUIT") {
                    break;
                } else {
                    w.write_all(b"250 ok\r\n").await.unwrap();
                }
            }
            got
        });
        let cfg = EmailSettings {
            host: "127.0.0.1".into(),
            port,
            from: "bot@uggla.local".into(),
            to: "me@example.com".into(),
        };
        send_email(&cfg, "Atlas: Done", "The report is ready.")
            .await
            .unwrap();
        let got = sink.await.unwrap();
        assert!(got.contains("RCPT TO:<me@example.com>"));
        assert!(got.contains("Subject: Atlas: Done"));
        assert!(got.contains("The report is ready."));
    }
}
