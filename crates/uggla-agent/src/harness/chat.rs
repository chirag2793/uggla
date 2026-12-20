//! A chat turn answered by the active harness (for example Antigravity's `agy`).
//!
//! The harness gets the whole task: the person's message goes to it over ACP and it answers
//! with its own models and tools. Uggla never uses the harness as a bare model for its own agent
//! loop. Each tool the harness asks to run becomes an Uggla approval in the chat, and the
//! harness is told "allow once" or "reject" from the person's decision.

use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uggla_approvals::decision::{compute_request_hash, verify_decision_signature};
use uggla_approvals::queue::{ApprovalRequestInput, ApprovalService};
use uggla_core::SubjectId;
use uggla_store::{MessageRole, OrgScope, RunState};
use uuid::Uuid;

use super::acp::{AcpEvent, PermissionAsk};
use crate::api::{ApiState, AuthPrincipal, GovernanceHandles};
use crate::automation::receipts;
use crate::context::AgentEvent;
use crate::tasks;

/// How long one turn may take before Uggla gives up on it.
const TURN_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a tool request waits for a decision before it is refused.
const APPROVAL_TTL_SECS: i64 = 900;
const APPROVAL_POLL: Duration = Duration::from_millis(500);
/// Earlier messages handed to a harness that has not seen the conversation yet.
const HISTORY_CHARS: usize = 12_000;
/// How much of a file the harness wants to write is shown in the approval.
const PREVIEW_CHARS: usize = 1_500;

/// How a harness turn ended.
enum TurnEnd {
    Replied(String),
    Cancelled,
}

/// Answer `run_id` with the harness `harness_id`, in place of Uggla's own agent loop.
pub(crate) async fn spawn_turn(
    state: ApiState,
    gov: Arc<GovernanceHandles>,
    principal: AuthPrincipal,
    session_id: Uuid,
    run_id: Uuid,
    harness_id: String,
) {
    let cancel = CancellationToken::new();
    state
        .run_cancels
        .lock()
        .await
        .insert(run_id, cancel.clone());
    gov.harnesses.claim_run(run_id);
    tokio::spawn(async move {
        let (tx, mut rx) = mpsc::unbounded_channel::<AgentEvent>();
        let hub = Arc::clone(&state.ws_hub);
        let forwarder = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                let _ = hub.publish(session_id, ev).await;
            }
        });

        match state.store.scope(principal.org_id).await {
            Ok(scope) => {
                let outcome = run_turn(
                    scope.as_ref(),
                    &gov,
                    session_id,
                    run_id,
                    &harness_id,
                    &tx,
                    &cancel,
                )
                .await;
                finish(scope.as_ref(), run_id, outcome, &tx).await;
            }
            Err(err) => {
                let _ = tx.send(AgentEvent::Error {
                    run_id,
                    message: err.to_string(),
                });
            }
        }

        drop(tx);
        let _ = forwarder.await;
        gov.harnesses.release_run(run_id);
        state.run_cancels.lock().await.remove(&run_id);
        if let Ok(scope) = state.store.scope(principal.org_id).await {
            receipts::settle_quietly(scope.as_ref(), &gov.automation, run_id).await;
            tasks::report_quietly(scope.as_ref(), run_id).await;
        }
        tasks::start_queued(&state, &gov, &principal, run_id).await;
        // A message sent while the harness was busy gets its own turn now.
        let model = format!("harness:{harness_id}");
        if let Err(err) =
            crate::steer::follow_up_if_missed(&state, &gov, &principal, &model, session_id, run_id)
                .await
        {
            tracing::warn!(%run_id, %err, "could not answer a message sent at the end of a run");
        }
    });
}

/// Record how the turn ended: the reply in the conversation and the run's final state. A run
/// the person stopped is already marked cancelled and is left as it is.
async fn finish(
    scope: &dyn OrgScope,
    run_id: Uuid,
    outcome: Result<TurnEnd, String>,
    tx: &mpsc::UnboundedSender<AgentEvent>,
) {
    let run = scope.runs().get(run_id).await.ok().flatten();
    let already_over = run
        .as_ref()
        .is_some_and(|r| matches!(r.state, RunState::Cancelled | RunState::Failed));
    let tainted = run.as_ref().is_some_and(|r| r.tainted);
    let (state, reason) = match outcome {
        Ok(TurnEnd::Replied(text)) => {
            if let Some(run) = &run
                && !text.trim().is_empty()
                && let Err(err) =
                    append_reply(scope, run.session_id, run.bot_id, &text, tainted).await
            {
                tracing::warn!(%run_id, %err, "could not save the harness reply");
            }
            (RunState::Completed, None)
        }
        Ok(TurnEnd::Cancelled) => (RunState::Cancelled, Some("cancelled_by_user".to_string())),
        Err(message) => {
            tracing::warn!(%run_id, %message, "harness turn failed");
            tasks::record_failure(scope, run_id, &message).await;
            let _ = tx.send(AgentEvent::Error { run_id, message });
            (RunState::Failed, None)
        }
    };
    if already_over {
        return;
    }
    let _ = scope
        .runs()
        .update_state(run_id, state, tainted, Some(Utc::now()))
        .await;
    let _ = tx.send(AgentEvent::RunState {
        run_id,
        state,
        reason,
    });
}

async fn append_reply(
    scope: &dyn OrgScope,
    session_id: Uuid,
    bot_id: Uuid,
    text: &str,
    tainted: bool,
) -> Result<(), uggla_store::StoreError> {
    let enc = scope.seal_interim(text.as_bytes())?;
    let subject = scope
        .sessions()
        .get(session_id)
        .await?
        .map_or_else(|| SubjectId::from_uuid(bot_id), |s| s.subject_id);
    scope
        .messages()
        .append(
            session_id,
            subject,
            MessageRole::Assistant,
            enc,
            "org_interim_kek_v1",
            tainted,
        )
        .await?;
    Ok(())
}

async fn set_state(
    scope: &dyn OrgScope,
    run_id: Uuid,
    state: RunState,
    reason: Option<&str>,
    tx: &mpsc::UnboundedSender<AgentEvent>,
) {
    let tainted = scope
        .runs()
        .get(run_id)
        .await
        .ok()
        .flatten()
        .is_some_and(|r| r.tainted);
    let _ = scope
        .runs()
        .update_state(run_id, state, tainted, None)
        .await;
    let _ = tx.send(AgentEvent::RunState {
        run_id,
        state,
        reason: reason.map(str::to_string),
    });
}

#[allow(clippy::too_many_lines)]
async fn run_turn(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    session_id: Uuid,
    run_id: Uuid,
    harness_id: &str,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    cancel: &CancellationToken,
) -> Result<TurnEnd, String> {
    set_state(scope, run_id, RunState::Running, None, tx).await;
    let bot_id = scope
        .runs()
        .get(run_id)
        .await
        .map_err(|e| e.to_string())?
        .map(|r| r.bot_id)
        .ok_or("run not found")?;

    // Who the bot is goes to the harness as its system prompt, not into the person's message.
    let system_prompt = bot_system_text(scope, session_id).await;
    let (client, acp_session, fresh) = gov
        .harnesses
        .session_for(
            &session_id.to_string(),
            harness_id,
            None,
            system_prompt.as_deref(),
        )
        .await
        .map_err(|e| {
            if e.is_auth_required() {
                "Antigravity is signed out. Sign in under Settings → Harness, then try again."
                    .to_string()
            } else {
                format!("Could not start the harness: {e}")
            }
        })?;
    let preface = if fresh {
        bot_preface(scope, session_id, bot_id).await
    } else {
        None
    };
    let text = prompt_text(scope, session_id, fresh, preface.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    let workspace = super::default_workspace().ok();
    // Kinds of tool the person approved "for this run": later ones of that kind need no card.
    let mut run_allowed: std::collections::HashSet<String> = std::collections::HashSet::new();
    if text.trim().is_empty() {
        return Ok(TurnEnd::Replied(String::new()));
    }

    let mut events = client
        .take_events()
        .await
        .ok_or("the harness is already answering in this conversation")?;
    // Anything left over from an earlier turn is not part of this one.
    while events.try_recv().is_ok() {}
    let (ask_tx, mut asks) = mpsc::channel::<PermissionAsk>(8);
    client.set_permission_handler(Some(ask_tx));

    let prompt = client.prompt(&acp_session, &text, TURN_TIMEOUT);
    tokio::pin!(prompt);
    let mut reply = String::new();
    let mut step: i32 = 0;
    let mut refused: Vec<String> = Vec::new();
    // Tool calls the harness started and has not reported finished.
    let mut open_calls: Vec<(String, String)> = Vec::new();
    let mut cancelled = false;
    let result = loop {
        tokio::select! {
            res = &mut prompt => break res,
            Some(ev) = events.recv() => forward(run_id, ev, &mut reply, &mut open_calls, tx),
            Some(ask) = asks.recv() => {
                let kind = ask.kind.clone().unwrap_or_default();
                let allow = if reads_inside(&ask, workspace.as_deref())
                    || run_allowed.contains(&kind)
                {
                    true
                } else {
                    step += 1;
                    let (allow, for_run) =
                        decide(scope, gov, run_id, bot_id, step, &ask, tx, cancel).await;
                    if allow && for_run && !kind.is_empty() {
                        run_allowed.insert(kind);
                    }
                    if !cancel.is_cancelled() {
                        set_state(scope, run_id, RunState::Running, None, tx).await;
                    }
                    allow
                };
                if !allow {
                    refused.push(ask.title.trim().to_string());
                }
                let _ = ask.reply.send(allow);
            }
            () = cancel.cancelled(), if !cancelled => {
                cancelled = true;
                let _ = client.cancel(&acp_session).await;
            }
        }
    };
    client.set_permission_handler(None);
    // The agent's messages for this turn all arrive before its answer to the prompt.
    while let Ok(ev) = events.try_recv() {
        forward(run_id, ev, &mut reply, &mut open_calls, tx);
    }
    client.put_events(events).await;
    // A refused or stopped tool never reports back; close it so the chat stops showing it busy.
    for (call_id, tool) in open_calls {
        let _ = tx.send(AgentEvent::ToolResult {
            run_id,
            call_id,
            tool,
            summary_redacted: "not run".into(),
            tainted: false,
        });
    }

    let res = result.map_err(|e| format!("The harness stopped: {e}"))?;
    if cancelled || res.get("stopReason").and_then(Value::as_str) == Some("cancelled") {
        return Ok(TurnEnd::Cancelled);
    }
    // A harness may end its turn without a word after a refusal; say what happened.
    if reply.trim().is_empty() && !refused.is_empty() {
        reply = format!("Stopped: you refused {}.", refused.join(", "));
        let _ = tx.send(AgentEvent::Delta {
            run_id,
            text: reply.clone(),
        });
    }
    Ok(TurnEnd::Replied(reply))
}

fn forward(
    run_id: Uuid,
    ev: AcpEvent,
    reply: &mut String,
    open_calls: &mut Vec<(String, String)>,
    tx: &mpsc::UnboundedSender<AgentEvent>,
) {
    match ev {
        AcpEvent::TextDelta { text } => {
            reply.push_str(&text);
            let _ = tx.send(AgentEvent::Delta { run_id, text });
        }
        AcpEvent::ToolCall { id, name, input } => {
            // The chat drops a call without an id.
            let id = if id.is_empty() {
                Uuid::new_v4().to_string()
            } else {
                id
            };
            if !open_calls.iter().any(|(c, _)| *c == id) {
                open_calls.push((id.clone(), name.clone()));
            }
            let _ = tx.send(AgentEvent::ToolCall {
                run_id,
                call_id: id,
                tool: name,
                args_redacted: crate::agent_loop::redact_tool_args(&input.to_string()),
            });
        }
        AcpEvent::ToolCallDone { id, status } => {
            // The chat drops a result without the name of its tool.
            let Some(at) = open_calls.iter().position(|(c, _)| *c == id) else {
                return;
            };
            let (_, tool) = open_calls.remove(at);
            let _ = tx.send(AgentEvent::ToolResult {
                run_id,
                call_id: id,
                tool,
                summary_redacted: status,
                tainted: false,
            });
        }
        AcpEvent::PermissionDeclined { .. }
        | AcpEvent::Status { .. }
        | AcpEvent::Done { .. }
        | AcpEvent::Error { .. } => {}
    }
}

/// The harness's system prompt for this conversation's bot: who it is answering as, where it is,
/// that Uggla approves risky tools, and the bot's own instructions. Short and factual: it names
/// no tool the harness does not have. `None` when the conversation or bot cannot be found.
pub(crate) async fn bot_system_text(scope: &dyn OrgScope, session_id: Uuid) -> Option<String> {
    let session = scope.sessions().get(session_id).await.ok()??;
    let bot = scope.bots().get(session.bot_id).await.ok()??;
    let own = crate::api::bot_system_prompt(scope, session_id).await;
    Some(compose_system_text(&bot.name, own.as_deref()))
}

fn compose_system_text(bot_name: &str, instructions: Option<&str>) -> String {
    let mut text = format!(
        "You are answering as \"{bot_name}\", a bot in Uggla, a workspace where people work \
         with bots. Your working folder is Uggla's harness workspace. Uggla asks the person \
         to approve risky tools (such as writing files or running commands) before they run, \
         so if a tool is refused, carry on without it and say so."
    );
    if let Some(own) = instructions.map(str::trim).filter(|t| !t.is_empty()) {
        text.push_str("\n\nThe bot's instructions:\n");
        text.push_str(own);
    }
    text
}

/// What to send the harness: the person's messages since the last reply. A harness that has not
/// seen the conversation (a new session, for example after a restart) also gets the earlier
/// messages, so it can follow on.
/// Who the harness answers as: the bot's name and its instructions, given once per session.
async fn bot_preface(scope: &dyn OrgScope, session_id: Uuid, bot_id: Uuid) -> Option<String> {
    let name = scope
        .bots()
        .get(bot_id)
        .await
        .ok()
        .flatten()
        .map(|b| b.name)?;
    let mut out = format!(
        "You are answering as \"{name}\", a bot in Uggla, in this person's conversation with it."
    );
    if let Some(instructions) = crate::api::bot_system_prompt(scope, session_id)
        .await
        .filter(|p| !p.trim().is_empty())
    {
        out.push_str(&format!("\n\nIts instructions:\n\n{}", instructions.trim()));
    }
    Some(out)
}

/// A read or search of files that all lie inside the harness's own workspace. Uggla lets
/// these through without a card, as its own loop reads freely; anything else asks.
fn reads_inside(ask: &PermissionAsk, workspace: Option<&std::path::Path>) -> bool {
    let Some(root) = workspace.and_then(|w| w.canonicalize().ok()) else {
        return false;
    };
    if !matches!(ask.kind.as_deref(), Some("read" | "search")) {
        return false;
    }
    // Something to write means it is not only a read.
    if ask
        .tool_call
        .get("content")
        .and_then(Value::as_array)
        .is_some_and(|c| !c.is_empty())
    {
        return false;
    }
    let Some(locations) = ask.tool_call.get("locations").and_then(Value::as_array) else {
        return false;
    };
    !locations.is_empty()
        && locations.iter().all(|l| {
            l.get("path")
                .and_then(Value::as_str)
                .map(std::path::Path::new)
                .filter(|p| p.is_absolute())
                // Resolves `..` and links, so a path cannot step out of the workspace.
                .and_then(|p| p.canonicalize().ok())
                .is_some_and(|p| p.starts_with(&root))
        })
}

async fn prompt_text(
    scope: &dyn OrgScope,
    session_id: Uuid,
    fresh: bool,
    preface: Option<&str>,
) -> Result<String, uggla_store::StoreError> {
    let mut all: Vec<(MessageRole, String)> = Vec::new();
    let mut after = 0u64;
    loop {
        let page = scope
            .messages()
            .list_paginated(session_id, after, 200)
            .await?;
        let Some(last) = page.last() else { break };
        after = last.seq;
        for m in page {
            if !matches!(m.role, MessageRole::User | MessageRole::Assistant) {
                continue;
            }
            let plain = scope.unseal_interim(&m.content_enc)?;
            all.push((m.role, String::from_utf8_lossy(&plain).into_owned()));
        }
    }
    let split = all
        .iter()
        .rposition(|(role, _)| *role == MessageRole::Assistant)
        .map_or(0, |i| i + 1);
    let new: Vec<&str> = all[split..].iter().map(|(_, t)| t.as_str()).collect();
    let new = new.join("\n\n");
    let new = match preface {
        Some(p) if fresh => format!("{p}\n\n---\n\n{new}"),
        _ => new,
    };
    if !fresh || split == 0 {
        return Ok(new);
    }
    let mut earlier = String::new();
    for (role, text) in all[..split].iter().rev() {
        let who = if *role == MessageRole::User {
            "Person"
        } else {
            "You"
        };
        let line = format!("{who}: {text}\n\n");
        if earlier.len() + line.len() > HISTORY_CHARS {
            break;
        }
        earlier.insert_str(0, &line);
    }
    Ok(format!(
        "Earlier in this conversation:\n\n{earlier}---\n\nThe person's new message:\n\n{new}"
    ))
}

/// Turn the harness's tool request into an Uggla approval and wait for the person's decision.
/// Anything other than a valid, signed approval refuses the tool.
#[allow(clippy::too_many_arguments)]
async fn decide(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    run_id: Uuid,
    bot_id: Uuid,
    step: i32,
    ask: &PermissionAsk,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    cancel: &CancellationToken,
) -> (bool, bool) {
    let tool = format!("agy:{}", ask.kind.as_deref().unwrap_or("tool"));
    let args = ask.tool_call.to_string();
    let hash = compute_request_hash(run_id, step, &tool, args.as_bytes(), None, false);
    let risk = match ask.kind.as_deref() {
        Some("delete" | "execute" | "move") => "irreversible",
        _ => "external_write",
    };
    let now = Utc::now();
    let requested = ApprovalService::request_approval(
        scope,
        ApprovalRequestInput {
            run_id,
            step_no: step,
            request_hash: hash,
            summary: approval_summary(ask),
            risk_class: risk.into(),
            origin: None,
            tainted: false,
            ttl: ChronoDuration::seconds(APPROVAL_TTL_SECS),
            actor: SubjectId::from_uuid(bot_id),
            now,
        },
    )
    .await;
    if let Err(err) = requested {
        tracing::warn!(%run_id, %err, "could not ask for approval; refusing the harness tool");
        return (false, false);
    }
    set_state(
        scope,
        run_id,
        RunState::SuspendedApproval,
        Some("awaiting_approval"),
        tx,
    )
    .await;

    let key = gov.signer.verifying_key();
    loop {
        if cancel.is_cancelled() {
            return (false, false);
        }
        let found = scope
            .approvals()
            .list_by_run(run_id)
            .await
            .ok()
            .and_then(|all| {
                all.into_iter()
                    .rfind(|a| a.step_no == step && a.request_hash == hash)
            });
        match found {
            Some(a) if a.state == "approved" => {
                let signed = verify_decision_signature(&key, &a).is_ok();
                return (signed, signed && a.decision_scope.as_deref() == Some("run"));
            }
            Some(a) if a.state != "pending" || a.expires_at <= Utc::now() => return (false, false),
            None => return (false, false),
            Some(_) => {}
        }
        tokio::select! {
            () = tokio::time::sleep(APPROVAL_POLL) => {}
            () = cancel.cancelled() => return (false, false),
        }
    }
}

/// What the person sees in the approval: the harness's own description, the files it names and
/// the start of any file it would write.
fn approval_summary(ask: &PermissionAsk) -> String {
    let mut out = format!("Antigravity wants to: **{}**", ask.title.trim());
    if let Some(kind) = &ask.kind {
        out.push_str(&format!(" ({kind})"));
    }
    let mut seen = Vec::new();
    if let Some(locations) = ask.tool_call.get("locations").and_then(Value::as_array) {
        for path in locations
            .iter()
            .filter_map(|l| l.get("path").and_then(Value::as_str))
        {
            if !seen.contains(&path) {
                seen.push(path);
            }
        }
    }
    let diffs: Vec<&Value> = ask
        .tool_call
        .get("content")
        .and_then(Value::as_array)
        .map(|c| {
            c.iter()
                .filter(|i| i.get("type").and_then(Value::as_str) == Some("diff"))
                .collect()
        })
        .unwrap_or_default();
    for d in &diffs {
        if let Some(path) = d.get("path").and_then(Value::as_str)
            && !seen.contains(&path)
        {
            seen.push(path);
        }
    }
    for path in &seen {
        out.push_str(&format!("\n\n`{path}`"));
    }
    if let Some(text) = diffs
        .first()
        .and_then(|d| d.get("newText"))
        .and_then(Value::as_str)
    {
        let mut preview: String = text.chars().take(PREVIEW_CHARS).collect();
        if preview.len() < text.len() {
            preview.push_str("\n…");
        }
        let fence = if preview.contains("```") {
            "~~~~"
        } else {
            "```"
        };
        out.push_str(&format!("\n\n{fence}\n{preview}\n{fence}"));
    } else if let Some(input) = ask
        .tool_call
        .get("rawInput")
        .or_else(|| ask.tool_call.get("args"))
        .filter(|v| !v.is_null())
    {
        let shown: String = crate::agent_loop::redact_tool_args(&input.to_string())
            .chars()
            .take(PREVIEW_CHARS)
            .collect();
        out.push_str(&format!("\n\n```json\n{shown}\n```"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::sync::oneshot;

    fn ask(tool_call: Value) -> PermissionAsk {
        let (reply, _rx) = oneshot::channel();
        PermissionAsk {
            title: "Create hello.txt".into(),
            kind: Some("edit".into()),
            tool_call,
            reply,
        }
    }

    #[test]
    fn system_text_names_the_bot_and_carries_its_instructions() {
        let t = compose_system_text("Pip the Owl", Some("  End every reply with HOOT.  "));
        assert!(t.contains("\"Pip the Owl\""));
        assert!(t.contains("harness workspace"));
        assert!(t.contains("approve risky tools"));
        assert!(t.ends_with("The bot's instructions:\nEnd every reply with HOOT."));
        // No instructions, or blank ones: just the identity paragraph.
        assert!(!compose_system_text("Pip", None).contains("instructions"));
        assert!(!compose_system_text("Pip", Some("  ")).contains("instructions"));
    }

    #[test]
    fn a_renamed_bot_or_edited_instructions_change_the_system_text() {
        let a = compose_system_text("Pip", Some("Say HOOT."));
        assert_ne!(a, compose_system_text("Pop", Some("Say HOOT.")));
        assert_ne!(a, compose_system_text("Pip", Some("Say CAW.")));
    }

    #[test]
    fn approval_shows_the_file_and_what_would_be_written() {
        let s = approval_summary(&ask(json!({
            "title": "Create hello.txt",
            "content": [{ "type": "diff", "path": "/w/hello.txt", "newText": "hi there" }],
            "locations": [{ "path": "/w/hello.txt" }],
        })));
        assert!(s.contains("**Create hello.txt** (edit)"), "{s}");
        assert_eq!(s.matches("`/w/hello.txt`").count(), 1, "{s}");
        assert!(s.contains("```\nhi there\n```"), "{s}");
    }

    #[test]
    fn approval_falls_back_to_the_tool_input() {
        let s = approval_summary(&ask(json!({ "rawInput": { "command": "ls" } })));
        assert!(s.contains("\"command\":\"ls\""), "{s}");
    }

    #[test]
    fn tool_results_carry_the_tool_name_the_chat_needs() {
        let run = Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (mut reply, mut open) = (String::new(), Vec::new());
        let call = |id: &str| AcpEvent::ToolCall {
            id: id.into(),
            name: "File a.txt".into(),
            input: json!({}),
        };
        forward(run, call("c1"), &mut reply, &mut open, &tx);
        forward(run, call(""), &mut reply, &mut open, &tx);
        forward(
            run,
            AcpEvent::ToolCallDone {
                id: "c1".into(),
                status: "completed".into(),
            },
            &mut reply,
            &mut open,
            &tx,
        );
        let mut ids = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentEvent::ToolCall { call_id, .. } => ids.push(call_id),
                AgentEvent::ToolResult { call_id, tool, .. } => {
                    assert_eq!(call_id, "c1");
                    assert_eq!(tool, "File a.txt");
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(ids.len(), 2);
        assert!(!ids[1].is_empty(), "a call with no id gets one");
        // The call that never finished stays open, to be closed when the turn ends.
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].1, "File a.txt");
    }

    fn asking(kind: &str, tool_call: Value) -> PermissionAsk {
        let (reply, _rx) = oneshot::channel();
        PermissionAsk {
            title: "t".into(),
            kind: Some(kind.into()),
            tool_call,
            reply,
        }
    }

    #[test]
    fn only_reads_inside_the_workspace_go_through_without_asking() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        std::fs::write(ws.join("notes.txt"), "hi").unwrap();
        std::fs::write(root.path().join("secret.txt"), "no").unwrap();
        let at = |p: &std::path::Path| json!({ "locations": [{ "path": p.to_string_lossy() }] });
        let inside = ws.join("notes.txt");
        let outside = root.path().join("secret.txt");
        let dotdot = ws.join("..").join("secret.txt");

        assert!(reads_inside(&asking("read", at(&inside)), Some(&ws)));
        assert!(reads_inside(&asking("search", at(&ws)), Some(&ws)));
        // Everything else still asks.
        assert!(!reads_inside(&asking("read", at(&outside)), Some(&ws)));
        assert!(!reads_inside(&asking("read", at(&dotdot)), Some(&ws)));
        assert!(!reads_inside(&asking("edit", at(&inside)), Some(&ws)));
        assert!(!reads_inside(&asking("execute", json!({})), Some(&ws)));
        assert!(!reads_inside(
            &asking("read", json!({ "locations": [] })),
            Some(&ws)
        ));
        assert!(!reads_inside(
            &asking("read", json!({ "locations": [{ "path": "notes.txt" }] })),
            Some(&ws)
        ));
        let mut writes = at(&inside);
        writes["content"] =
            json!([{ "type": "diff", "path": inside.to_string_lossy(), "newText": "x" }]);
        assert!(!reads_inside(&asking("read", writes), Some(&ws)));
        assert!(!reads_inside(&asking("read", at(&inside)), None));
        #[cfg(unix)]
        {
            // A link in the workspace that points outside it is not inside.
            std::os::unix::fs::symlink(&outside, ws.join("link.txt")).unwrap();
            assert!(!reads_inside(
                &asking("read", at(&ws.join("link.txt"))),
                Some(&ws)
            ));
        }
    }
}
