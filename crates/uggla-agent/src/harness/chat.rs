//! A chat turn answered by the active harness (for example Antigravity's `agy`).
//!
//! The harness gets the whole task: the person's message goes to it over ACP and it answers
//! with its own models and tools. Uggla never uses the harness as a bare model for its own agent
//! loop. Each tool the harness asks to run becomes an Uggla approval in the chat, and the
//! harness is told "allow once" or "reject" from the person's decision.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::AtomicI32;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uggla_approvals::decision::{compute_request_hash, verify_decision_signature};
use uggla_approvals::queue::{ApprovalRequestInput, ApprovalService};
use uggla_core::SubjectId;
use uggla_store::{MessageRole, NewReply, OrgScope, RunRecord, RunState, UsageRecord};
use uuid::Uuid;

use super::acp::{AcpClient, AcpError, AcpEvent, PermissionAsk, PromptImage};
use super::flight;
use super::mcp_http::RunLive;
use super::mcp_server::RunGrant;
use super::mcp_server::servers_json;
use super::mcp_tools::is_own_tool;
use super::{Failure, Proc};
use crate::api::{ApiState, AuthPrincipal, GovernanceHandles};
use crate::automation::receipts;
use crate::context::AgentEvent;
use crate::tasks;

/// How long one turn may take before Uggla gives up on it.
const TURN_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How often a turn waits for quota to come back before it gives up.
const MAX_QUOTA_WAITS: u32 = 3;
/// How often a running turn looks for a new message from the person.
const NEW_MESSAGE_POLL: Duration = Duration::from_secs(1);
/// How long a tool request waits for a decision before it is refused.
const APPROVAL_TTL_SECS: i64 = 900;
const APPROVAL_POLL: Duration = Duration::from_millis(500);
/// How long a harness may take to stop, with all it started, before it is ended from outside.
const STOP_GRACE: Duration = Duration::from_millis(2_500);
/// Earlier messages handed to a harness that has not seen the conversation yet.
const HISTORY_CHARS: usize = 16_000;
/// Follow a message in the handed over conversation that was not answered.
const STOPPED_NOTE: &str = "(The person stopped this, so part of it may be done. Do not carry on \
                            with it unless they ask.)\n";
const FAILED_NOTE: &str = "(An error ended this, so part of it may be done. Do not start it again \
                           unless they ask.)\n";
/// Pictures sent along with one prompt; the newest are kept.
const MAX_IMAGES: usize = 8;
/// How much of a file the harness wants to write is shown in the approval.
const PREVIEW_CHARS: usize = 1_500;

/// The longest a turn can take, with every wait for quota.
pub(super) fn longest_turn() -> Duration {
    TURN_TIMEOUT + super::quota::max_wait().saturating_mul(MAX_QUOTA_WAITS)
}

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
    // Without the run's lease a turn that takes more than half a minute looks abandoned, and the
    // recovery pass would take it over and answer it with Uggla's own model.
    let hold = crate::api::RunHold::take(&state, &gov, principal.org_id, run_id, cancel.clone());
    let mcp_url = super::mcp_http::endpoint_url(state.edition);
    tokio::spawn(async move {
        let (tx, mut rx) = mpsc::unbounded_channel::<AgentEvent>();
        let hub = Arc::clone(&state.ws_hub);
        let forwarder = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                let _ = hub.publish(session_id, ev).await;
            }
        });

        let mut read_until = None;
        match state.store.scope(principal.org_id).await {
            Ok(scope) => {
                let outcome = run_turn(
                    &mut read_until,
                    scope.as_ref(),
                    &gov,
                    session_id,
                    run_id,
                    &harness_id,
                    &principal,
                    &mcp_url,
                    &tx,
                    &cancel,
                )
                .await;
                drop(hold);
                // The run's token stops working the moment its turn is over.
                gov.harness_runs.end(gov.harnesses.tokens(), run_id);
                finish(scope.as_ref(), run_id, outcome, &tx).await;
            }
            Err(err) => {
                drop(hold);
                let _ = tx.send(AgentEvent::Error {
                    run_id,
                    message: err.to_string(),
                });
            }
        }

        drop(tx);
        let _ = forwarder.await;
        gov.harnesses.release_run(run_id);
        crate::api::forget_tokens(&state, &gov, run_id).await;
        if let Ok(scope) = state.store.scope(principal.org_id).await {
            receipts::settle_quietly(scope.as_ref(), &gov.automation, run_id).await;
            tasks::report_quietly(scope.as_ref(), run_id).await;
        }
        tasks::start_queued(&state, &gov, &principal, run_id).await;
        // A message sent while the harness was busy gets its own turn now.
        let model = format!("harness:{harness_id}");
        if let Err(err) = crate::steer::follow_up_if_missed(
            &state, &gov, &principal, &model, session_id, run_id, read_until,
        )
        .await
        {
            tracing::warn!(%run_id, %err, "could not answer a message sent at the end of a run");
        }
        tasks::follow_up_after(&state, &gov, &principal, session_id, run_id).await;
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
            // A run stopped meanwhile stays stopped, and its reply is not kept.
            let kept = match &run {
                Some(run) if !already_over => complete(scope, run, &text).await,
                _ => Ok(false),
            };
            match kept {
                Ok(true) => {
                    let _ = tx.send(AgentEvent::RunState {
                        run_id,
                        state: RunState::Completed,
                        reason: None,
                    });
                }
                Ok(false) => {}
                Err(err) => tracing::warn!(%run_id, %err, "could not save the harness reply"),
            }
            return;
        }
        Ok(TurnEnd::Cancelled) => (RunState::Cancelled, Some("cancelled_by_user".to_string())),
        Err(message) => {
            tracing::warn!(%run_id, %message, "harness turn failed");
            crate::run_failure::record_failure(scope, run_id, &message).await;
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

/// Ends the run with its reply. `false` when the person stopped it first.
async fn complete(
    scope: &dyn OrgScope,
    run: &RunRecord,
    text: &str,
) -> Result<bool, uggla_store::StoreError> {
    let reply = if text.trim().is_empty() {
        None
    } else {
        let subject = scope.sessions().get(run.session_id).await?;
        Some(NewReply {
            session_id: run.session_id,
            subject_id: subject.map_or_else(|| SubjectId::from_uuid(run.bot_id), |s| s.subject_id),
            content_enc: scope.seal_interim(text.as_bytes())?,
            content_key_ref: "org_interim_kek_v1".into(),
        })
    };
    scope
        .runs()
        .complete(run.id, reply, run.tainted, Utc::now())
        .await
}

pub(crate) async fn set_state(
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

/// Runs the turn in the conversation's harness session, and leaves the session as the next turn
/// needs it: kept while it works, and ended when it does not.
#[allow(clippy::too_many_arguments)]
async fn run_turn(
    read_until: &mut Option<chrono::DateTime<Utc>>,
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    session_id: Uuid,
    run_id: Uuid,
    harness_id: &str,
    principal: &AuthPrincipal,
    mcp_url: &str,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    cancel: &CancellationToken,
) -> Result<TurnEnd, String> {
    set_state(scope, run_id, RunState::Running, None, tx).await;
    let harness = gov
        .harnesses
        .adapter(harness_id)
        .ok_or("the harness is no longer there")?;
    let conversation = session_id.to_string();
    // A turn that was just stopped may still be putting its session away.
    let _turn = tokio::select! {
        turn = gov.harnesses.begin_turn(&conversation) => turn,
        () = cancel.cancelled() => return Ok(TurnEnd::Cancelled),
    };
    // Who the bot is goes to the harness as its system prompt, not into the person's message.
    let system_prompt = bot_system_text(scope, session_id, gov.sandboxes.is_some()).await;
    if system_prompt.as_ref().is_some_and(|p| p.has_skills) {
        // Skill text is untrusted, for a harness as for Uggla's own loop.
        super::mcp_tools::mark_tainted(scope, run_id).await;
    }
    let mut again = false;
    let (client, end, result) = loop {
        let opened = tokio::select! {
            opened = gov.harnesses.session_for(
                &conversation,
                harness_id,
                None,
                system_prompt.as_ref().map(|p| p.text.as_str()),
                Some(mcp_url),
            ) => opened,
            () = cancel.cancelled() => return Ok(TurnEnd::Cancelled),
        };
        let session = match opened {
            Ok(session) => session,
            Err(err) => {
                gov.harnesses.not_sent(&conversation, run_id).await;
                if trouble(gov, harness_id, &err).await {
                    return Err(paused_text(harness.name(), &err.to_string()));
                }
                return Err(match err.failure() {
                    Failure::SignedOut | Failure::Refused | Failure::RateLimit => {
                        failure_text(harness.as_ref(), &err)
                    }
                    _ => format!("Could not start {}: {err}", harness.name()),
                });
            }
        };
        let client = Arc::clone(&session.client);
        let mut end = After::Keep;
        let result = in_session(
            read_until,
            scope,
            gov,
            session_id,
            run_id,
            Arc::clone(&harness),
            principal,
            mcp_url,
            tx,
            cancel,
            session,
            &mut end,
        )
        .await;
        if end == After::Reopen && !again {
            again = true;
            gov.harnesses.evict(&conversation, &client).await;
            continue;
        }
        break (client, end, result);
    };
    // Also for a turn that failed or was stopped: it was paid for all the same.
    if let Some(used) = client.take_usage() {
        record_usage(scope, run_id, harness_id, used).await;
    }
    if end != After::Keep || client.is_closed() {
        gov.harnesses.evict(&conversation, &client).await;
    } else {
        gov.harnesses.end_turn(&conversation).await;
    }
    result
}

/// What becomes of the session after a turn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Keep,
    /// It no longer works or did not stop: its programs are ended, and the next turn gets new ones.
    End,
    /// It ended before it was asked anything, so the same turn can have a new one.
    Reopen,
}

/// Tells the manager that a provider refused the harness. `true` when it is stopped for a while.
async fn trouble(gov: &GovernanceHandles, harness_id: &str, err: &AcpError) -> bool {
    matches!(err.failure(), Failure::RateLimit | Failure::Refused)
        && gov
            .harnesses
            .provider_refused(
                harness_id,
                &err.to_string(),
                super::quota::reset_of(err, Utc::now()),
            )
            .await
}

fn paused_text(who: &str, why: &str) -> String {
    match super::quota::reset_after(why, Utc::now()) {
        Some(after) => format!(
            "{who} is out of quota. It resets in {}. ({why})",
            super::quota::in_words(after)
        ),
        None => format!(
            "Uggla stopped {who}, because its provider keeps refusing it: {why}. It stays off for \
             a minute, so that the account is not blocked. If it happens again, check the account \
             and its quota."
        ),
    }
}

/// What the person reads when a turn failed, and what they can do about it.
fn failure_text(harness: &dyn super::HarnessAdapter, err: &AcpError) -> String {
    let (who, advice) = (harness.name(), harness.sign_in_advice());
    match err.failure() {
        Failure::SignedOut => {
            format!("{who} is signed out, or its key is not accepted. {advice} ({err})")
        }
        Failure::Refused => {
            format!("{who}'s provider refuses this account or key. {advice} ({err})")
        }
        Failure::RateLimit => format!(
            "{who} has reached a rate limit, so Uggla stopped trying. Send your message again \
             later. ({err})"
        ),
        Failure::Gone => format!(
            "{who} stopped unexpectedly, and may have done part of the work. Your next message \
             starts it again with this conversation. ({err})"
        ),
        Failure::Paused | Failure::Other => format!("{who} stopped: {err}"),
    }
}

/// Keeps what a turn used, as the harness reported it, for the usage page. A reported cost is not
/// in euros, so it is kept in its own currency and counts towards no budget.
async fn record_usage(
    scope: &dyn OrgScope,
    run_id: Uuid,
    harness_id: &str,
    used: super::TurnUsage,
) {
    let count = |n: u64| Some(i64::try_from(n).unwrap_or(i64::MAX));
    let kept = scope
        .usage()
        .record(UsageRecord {
            id: Uuid::new_v4(),
            org_id: scope.org_id(),
            run_id: Some(run_id),
            provider: harness_id.to_string(),
            model: used.model.unwrap_or_else(|| "default".into()),
            input_tokens: count(used.input_tokens),
            output_tokens: count(used.output_tokens),
            cached_tokens: count(used.cached_tokens),
            figure_kind: "provider_reported".into(),
            cost_micro_eur: None,
            reported_cost_micro: used.cost_micro,
            reported_currency: used.currency,
            price_table_version: None,
            created_at: Utc::now(),
        })
        .await;
    if let Err(err) = kept {
        tracing::warn!(%run_id, %err, "could not keep what the harness used");
    }
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
async fn in_session(
    read_until: &mut Option<chrono::DateTime<Utc>>,
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    session_id: Uuid,
    run_id: Uuid,
    harness: Arc<dyn super::HarnessAdapter>,
    principal: &AuthPrincipal,
    mcp_url: &str,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    cancel: &CancellationToken,
    session: super::OpenSession,
    after: &mut After,
) -> Result<TurnEnd, String> {
    let (who, harness_id) = (harness.name(), harness.id());
    let bot_id = scope
        .runs()
        .get(run_id)
        .await
        .map_err(|e| e.to_string())?
        .map(|r| r.bot_id)
        .ok_or("run not found")?;
    let client = session.client;
    let workspace = super::default_workspace().map_err(|e| e.to_string())?;
    // Uggla's own tools, for this run only: the token stops standing for it when the turn ends.
    // If the harness cannot take them the turn goes on without.
    let grant = RunGrant {
        run_id,
        bot_id,
        session_id,
    };
    let (say_tx, mut said) = mpsc::unbounded_channel();
    let serve = RunLive {
        principal: principal.clone(),
        tx: tx.clone(),
        cancel: cancel.clone(),
        step: AtomicI32::new(0),
        harness: who.to_string(),
        say: say_tx,
    };
    let live = match &session.token {
        Some(token) => gov.harness_runs.begin_on(token, grant, serve),
        None => {
            let (token, live) = gov.harness_runs.begin(gov.harnesses.tokens(), grant, serve);
            let resumed = tokio::select! {
                resumed = client.resume_session(
                    &session.session_id,
                    &workspace,
                    servers_json(mcp_url, &token),
                    super::SESSION_TIMEOUT,
                ) => resumed,
                () = cancel.cancelled() => {
                    // Nobody knows how far it got.
                    *after = After::End;
                    return Ok(TurnEnd::Cancelled);
                }
            };
            if let Err(err) = resumed {
                if err.failure() == Failure::Gone && !session.fresh {
                    *after = After::Reopen;
                    return Err(failure_text(harness.as_ref(), &err));
                }
                tracing::warn!(%run_id, %err, "the harness did not take Uggla's tools");
            }
            live
        }
    };
    let mut skip = gov.harnesses.take_unsent(&session_id.to_string()).await;
    skip.push(run_id);
    let mut inbox = Inbox::open(scope, session_id, &skip, session.fresh)
        .await
        .map_err(|e| e.to_string())?;
    *read_until = inbox.read_until;
    if inbox.first.trim().is_empty() {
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

    let mut turn = Turn {
        scope,
        gov,
        run_id,
        bot_id,
        harness_id,
        who,
        live: &live,
        tx,
        cancel,
        // Reads here need no card: the workspace, and the tool descriptions Antigravity keeps
        // for itself.
        read_roots: std::iter::once(workspace)
            .chain(super::antigravity::tool_schema_dir())
            .collect(),
        run_allowed: HashSet::new(),
        reply: String::new(),
        mask: crate::output_mask::new(),
        refused: Vec::new(),
        open_calls: Vec::new(),
        acted: false,
        stopped_at: None,
        stuck: false,
        blocked: None,
        told: false,
    };
    let running_before = processes(&client).await;
    let mut text = std::mem::take(&mut inbox.first);
    let mut images = attached_images(scope, gov, bot_id, &inbox.files).await;
    let mut waits = 0;
    let result = loop {
        let res = turn
            .prompt(
                &client,
                &session.session_id,
                (&text, &images),
                &mut events,
                &mut asks,
                &mut said,
                &mut inbox,
            )
            .await;
        if cancel.is_cancelled() {
            break res;
        }
        if turn.blocked.is_some() {
            break res;
        }
        if let Err(err) = &res {
            if !turn.told && trouble(gov, harness_id, err).await {
                turn.blocked = Some(err.to_string());
                break res;
            }
            match super::quota::next(err, Utc::now(), super::quota::max_wait()) {
                super::quota::Next::Wait(wait) if waits < MAX_QUOTA_WAITS => {
                    waits += 1;
                    turn.say(&format!(
                        "\n\n_{who} is out of quota. Trying again in {}._\n\n",
                        super::quota::in_words(wait)
                    ));
                    tokio::select! {
                        () = tokio::time::sleep(wait) => {}
                        () = cancel.cancelled() => break res,
                    }
                    if turn.acted {
                        // Sending the message again would repeat what was already done.
                        text = "Your quota is back. Carry on from where you stopped, and do not \
                                repeat what is already done."
                            .into();
                        images.clear();
                    }
                    continue;
                }
                super::quota::Next::TellWhen(after) => {
                    client.set_permission_handler(None);
                    turn.close();
                    client.put_events(events).await;
                    return Err(format!(
                        "{who} is out of quota. It resets in {}. ({err})",
                        super::quota::in_words(after)
                    ));
                }
                _ => {}
            }
        }
        // A message the running turn could not take gets its own prompt in the same run.
        match inbox.take_waiting() {
            Some(more) if res.is_ok() => {
                turn.say("\n\n");
                images = attached_images(scope, gov, bot_id, &attached_names(&more)).await;
                text = more;
            }
            _ => break res,
        }
    };
    *read_until = inbox.read_until;
    client.set_permission_handler(None);
    turn.close();
    client.put_events(events).await;

    if let Some(why) = &turn.blocked {
        // It goes on asking by itself, so it is ended.
        *after = After::End;
        return Err(paused_text(who, why));
    }
    if cancel.is_cancelled() {
        // Stopped means stopped: a command it started may not go on alone.
        let since = turn.stopped_at.unwrap_or_else(Instant::now);
        if turn.stuck || left_running(&client, &running_before, since + STOP_GRACE).await {
            tracing::warn!(%run_id, "the harness did not stop everything; ending it");
            *after = After::End;
        }
        return Ok(TurnEnd::Cancelled);
    }
    let res = match result {
        Ok(res) => {
            gov.harnesses.provider_answered(harness_id).await;
            res
        }
        Err(err) => {
            match err.failure() {
                Failure::Gone | Failure::Refused => *after = After::End,
                Failure::SignedOut => {
                    *after = After::End;
                    gov.harnesses.signed_out(harness_id).await;
                }
                _ if matches!(err, AcpError::Setup(_) | AcpError::Timeout(_)) => {
                    // It would go on, or is not safe to use.
                    *after = After::End;
                }
                _ => {}
            }
            return Err(failure_text(harness.as_ref(), &err));
        }
    };
    if res.get("stopReason").and_then(Value::as_str) == Some("cancelled") {
        return Ok(TurnEnd::Cancelled);
    }
    // A harness may end its turn without a word after a refusal; say what happened.
    if turn.reply.trim().is_empty() && !turn.refused.is_empty() {
        turn.say(&format!(
            "Stopped: you refused {}.",
            turn.refused.join(", ")
        ));
        turn.close();
    }
    Ok(TurnEnd::Replied(turn.reply))
}

async fn processes(client: &Arc<AcpClient>) -> HashSet<Proc> {
    let client = Arc::clone(client);
    tokio::task::spawn_blocking(move || client.processes())
        .await
        .unwrap_or_default()
}

/// Whether something the harness started since `before` is still running at `until`.
async fn left_running(client: &Arc<AcpClient>, before: &HashSet<Proc>, until: Instant) -> bool {
    loop {
        if processes(client).await.is_subset(before) {
            return false;
        }
        if Instant::now() >= until {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The files named in a message, as the chat writes them (`attachmentNote` in the web app).
fn attached_names(message: &str) -> Vec<String> {
    message
        .lines()
        .filter_map(|l| {
            let name = l
                .trim()
                .strip_prefix("[Attached file: ")?
                .strip_suffix(']')?;
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

fn image_type(name: &str) -> Option<&'static str> {
    match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The pictures among the files a message names, from the bot's workspace. One that cannot be
/// read is left out: the message still names it.
async fn attached_images(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    bot_id: Uuid,
    names: &[String],
) -> Vec<PromptImage> {
    use base64::Engine as _;
    let mut out = Vec::new();
    let pictures: Vec<_> = names
        .iter()
        .filter_map(|n| Some((n, image_type(n)?)))
        .collect();
    for (name, mime) in pictures
        .iter()
        .skip(pictures.len().saturating_sub(MAX_IMAGES))
    {
        let Ok(safe) = crate::sandbox::sanitize_bot_filename(name) else {
            continue;
        };
        match crate::computer_api::read_bot_file(gov, scope, bot_id, &safe).await {
            Ok(bytes) if bytes.len() <= crate::sandbox::MAX_BOT_FILE_BYTES => {
                out.push(PromptImage {
                    mime_type: (*mime).to_string(),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                });
            }
            Ok(_) => tracing::warn!("an attached picture is too large for the harness"),
            Err(_) => tracing::warn!("an attached picture could not be read for the harness"),
        }
    }
    out
}

/// One message of the conversation.
struct Said {
    role: MessageRole,
    text: String,
    at: chrono::DateTime<Utc>,
    /// What to say about it when the run that was to answer it did not.
    note: Option<&'static str>,
}

/// A run that ended without a reply.
struct CutShort {
    /// The last moment a message for it can be from.
    until: chrono::DateTime<Utc>,
    at: chrono::DateTime<Utc>,
    note: &'static str,
}

impl CutShort {
    fn of(run: &uggla_store::models::RunRecord) -> Option<Self> {
        let at = run.finished_at?;
        match run.state {
            // Stop is meant for all that was asked by then.
            RunState::Cancelled => Some(Self {
                until: at,
                at,
                note: STOPPED_NOTE,
            }),
            // It may not have read what was sent while it worked. That is still to be done.
            RunState::Failed => Some(Self {
                until: run.created_at,
                at,
                note: FAILED_NOTE,
            }),
            _ => None,
        }
    }
}

/// Mark the messages whose run ended without a reply.
fn mark_cut_short(mut all: Vec<Said>, ends: &[CutShort]) -> Vec<Said> {
    let mut answered = None;
    for m in all.iter_mut().rev() {
        if m.role == MessageRole::Assistant {
            answered = Some(m.at);
        } else {
            m.note = ends
                .iter()
                .find(|e| e.until >= m.at && answered.is_none_or(|a| e.at < a))
                .map(|e| e.note);
        }
    }
    all
}

/// The person's messages for a run: those it starts with, and those sent while it works.
struct Inbox<'a> {
    scope: &'a dyn OrgScope,
    session_id: Uuid,
    first: String,
    /// The files named in the new messages of `first`.
    files: Vec<String>,
    after: u64,
    /// When the last message handed over was sent.
    read_until: Option<chrono::DateTime<Utc>>,
    /// Read, but not taken by the running turn.
    waiting: Vec<String>,
}

impl<'a> Inbox<'a> {
    /// `skip` are the present run and those that never began.
    async fn open(
        scope: &'a dyn OrgScope,
        session_id: Uuid,
        skip: &[Uuid],
        fresh: bool,
    ) -> Result<Self, uggla_store::StoreError> {
        let mut inbox = Self {
            scope,
            session_id,
            first: String::new(),
            files: Vec::new(),
            after: 0,
            read_until: None,
            waiting: Vec::new(),
        };
        let all = inbox.read().await?;
        let ends: Vec<_> = scope
            .runs()
            .list_by_session(session_id)
            .await?
            .iter()
            .filter(|r| !skip.contains(&r.id))
            .filter_map(CutShort::of)
            .collect();
        let all = mark_cut_short(all, &ends);
        inbox.files = attached_names(&prompt_text(&all, false));
        inbox.first = prompt_text(&all, fresh);
        Ok(inbox)
    }

    /// Every message not read yet, from the person or a bot.
    async fn read(&mut self) -> Result<Vec<Said>, uggla_store::StoreError> {
        let mut all = Vec::new();
        loop {
            let page = self
                .scope
                .messages()
                .list_paginated(self.session_id, self.after, 200)
                .await?;
            let Some(last) = page.last() else {
                return Ok(all);
            };
            self.after = last.seq;
            for m in page {
                if !matches!(m.role, MessageRole::User | MessageRole::Assistant) {
                    continue;
                }
                let plain = self.scope.unseal_interim(&m.content_enc)?;
                if m.role == MessageRole::User {
                    self.read_until = Some(m.created_at);
                }
                all.push(Said {
                    role: m.role,
                    text: String::from_utf8_lossy(&plain).into_owned(),
                    at: m.created_at,
                    note: None,
                });
            }
        }
    }

    /// What the person sent since the last look.
    async fn new_text(&mut self) -> Option<String> {
        let new: Vec<String> = match self.read().await {
            Ok(all) => all
                .into_iter()
                .filter(|m| m.role == MessageRole::User)
                .map(|m| m.text)
                .collect(),
            Err(err) => {
                tracing::debug!(%err, "could not look for new messages");
                return None;
            }
        };
        (!new.is_empty()).then(|| new.join("\n\n"))
    }

    fn take_waiting(&mut self) -> Option<String> {
        (!self.waiting.is_empty()).then(|| {
            format!(
                "The person sent this while you were working. Take it into account and carry \
                 on:\n\n{}",
                std::mem::take(&mut self.waiting).join("\n\n")
            )
        })
    }
}

/// A turn in progress.
struct Turn<'a> {
    scope: &'a dyn OrgScope,
    gov: &'a GovernanceHandles,
    run_id: Uuid,
    bot_id: Uuid,
    harness_id: &'a str,
    who: &'a str,
    live: &'a RunLive,
    tx: &'a mpsc::UnboundedSender<AgentEvent>,
    cancel: &'a CancellationToken,
    read_roots: Vec<std::path::PathBuf>,
    /// Kinds of tool the person approved "for this run": later ones of that kind need no card.
    run_allowed: HashSet<String>,
    reply: String,
    mask: uggla_redactor::stream::StreamMask,
    refused: Vec<String>,
    /// Tool calls the harness started and has not reported finished.
    open_calls: Vec<(String, String)>,
    /// Whether the harness said or did anything yet.
    acted: bool,
    /// When the harness was told that the person stopped it.
    stopped_at: Option<Instant>,
    /// It did not stop when told to.
    stuck: bool,
    /// Its provider refuses it and it must not go on: what it said.
    blocked: Option<String>,
    /// It said during this prompt that its provider refused it, so the error at the end is no
    /// second refusal.
    told: bool,
}

impl Turn<'_> {
    fn say(&mut self, text: &str) {
        let shown = self.mask.push(text);
        say(self.run_id, shown, &mut self.reply, self.tx);
    }

    fn forward(&mut self, ev: AcpEvent) {
        self.acted |= matches!(
            ev,
            AcpEvent::TextDelta { .. } | AcpEvent::ToolCall { .. } | AcpEvent::ToolCallDone { .. }
        );
        forward(
            self.run_id,
            ev,
            &mut self.reply,
            &mut self.mask,
            &mut self.open_calls,
            self.tx,
        );
    }

    /// Show what is held back, and close calls that will never report: a refused or stopped
    /// tool does not, and the chat would keep showing it busy.
    fn close(&mut self) {
        let rest = std::mem::replace(&mut self.mask, crate::output_mask::new()).finish();
        say(self.run_id, rest, &mut self.reply, self.tx);
        for (call_id, tool) in self.open_calls.drain(..) {
            let _ = self.tx.send(AgentEvent::ToolResult {
                run_id: self.run_id,
                call_id,
                tool,
                summary_redacted: "not run".into(),
                tainted: false,
            });
        }
    }

    /// Send one prompt and see it through: show what comes back, put each tool request to the
    /// person, and hand over what they send meanwhile.
    #[allow(clippy::too_many_arguments)]
    async fn prompt(
        &mut self,
        client: &Arc<AcpClient>,
        session: &str,
        (text, images): (&str, &[PromptImage]),
        events: &mut mpsc::Receiver<AcpEvent>,
        asks: &mut mpsc::Receiver<PermissionAsk>,
        said: &mut mpsc::UnboundedReceiver<String>,
        inbox: &mut Inbox<'_>,
    ) -> Result<Value, AcpError> {
        let prompt = client.prompt_with(session, text, images, TURN_TIMEOUT);
        tokio::pin!(prompt);
        let mut look = tokio::time::interval(NEW_MESSAGE_POLL);
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Handing a message over waits for the harness, which must be read meanwhile.
        let mut steering: JoinSet<Option<String>> = JoinSet::new();
        // The harness is told to stop: by the person, or to make room for their new message.
        let mut stopping = false;
        self.told = false;
        let result = loop {
            let give_up = self.stopped_at.map(|at| at + STOP_GRACE);
            tokio::select! {
                res = &mut prompt => break res,
                Some(ev) = events.recv() => {
                    if let AcpEvent::ProviderTrouble { message } = &ev {
                        self.told = true;
                        let reset = super::quota::reset_after(message, Utc::now());
                        let stop = self
                            .gov
                            .harnesses
                            .provider_refused(self.harness_id, message, reset)
                            .await;
                        if stop {
                            self.blocked = Some(message.clone());
                            break Err(AcpError::Closed);
                        }
                    }
                    self.forward(ev);
                }
                Some(text) = said.recv() => self.say(&format!("\n\n{text}\n\n")),
                Some(ask) = asks.recv() => {
                    // Nobody waits for the answer once the program is gone.
                    let allow = tokio::select! {
                        allow = self.decide(&ask) => allow,
                        () = client.closed() => false,
                    };
                    let _ = ask.reply.send(allow);
                }
                () = self.cancel.cancelled(), if self.stopped_at.is_none() => {
                    stopping = true;
                    self.stopped_at = Some(Instant::now());
                    // A program that reads nothing must not hold this up.
                    let _ = tokio::time::timeout(STOP_GRACE, client.cancel(session)).await;
                }
                () = tokio::time::sleep_until(give_up.unwrap_or_else(Instant::now)),
                    if give_up.is_some() =>
                {
                    self.stuck = true;
                    break Err(AcpError::Timeout(STOP_GRACE));
                }
                Some(done) = steering.join_next() => {
                    if let Ok(Some(refused)) = done {
                        inbox.waiting.push(refused);
                        // The turn cannot take it, so it ends here and the next one starts with it.
                        if !stopping {
                            stopping = true;
                            let _ = client.cancel(session).await;
                        }
                    }
                }
                _ = look.tick(), if !stopping => {
                    if let Some(new) = inbox.new_text().await {
                        let (client, session) = (Arc::clone(client), session.to_string());
                        steering.spawn(async move {
                            (!client.steer(&session, &new).await).then_some(new)
                        });
                    }
                }
            }
        };
        // The agent's messages for this turn all arrive before its answer to the prompt.
        while let Ok(ev) = events.try_recv() {
            self.forward(ev);
        }
        while let Ok(text) = said.try_recv() {
            self.say(&format!("\n\n{text}\n\n"));
        }
        if self.cancel.is_cancelled() || self.blocked.is_some() {
            steering.abort_all();
        }
        while let Some(done) = steering.join_next().await {
            if let Ok(Some(refused)) = done {
                inbox.waiting.push(refused);
            }
        }
        result
    }

    async fn decide(&mut self, ask: &PermissionAsk) -> bool {
        let kind = ask.kind.clone().unwrap_or_default();
        if self.read_roots.iter().any(|r| reads_inside(ask, Some(r)))
            || self.run_allowed.contains(&kind)
            || is_own_tool(&ask.tool_call)
        {
            return true;
        }
        // Without a trace of it, it is not done without asking.
        let level = flight::level(self.scope, self.bot_id).await;
        if flight::covers_theirs(level, &kind, &ask.tool_call)
            && flight::record(self.scope, self.bot_id, self.run_id, &kind).await
        {
            return true;
        }
        let (allow, for_run) = decide(
            self.scope,
            self.gov,
            self.run_id,
            self.bot_id,
            self.live.next_step(),
            (self.harness_id, self.who),
            ask,
            self.tx,
            self.cancel,
        )
        .await;
        if allow && for_run && !kind.is_empty() {
            self.run_allowed.insert(kind);
        }
        if !self.cancel.is_cancelled() {
            set_state(self.scope, self.run_id, RunState::Running, None, self.tx).await;
        }
        if !allow {
            self.refused.push(ask.title.trim().to_string());
        }
        allow
    }
}

/// Show and keep a piece of the reply.
fn say(run_id: Uuid, text: String, reply: &mut String, tx: &mpsc::UnboundedSender<AgentEvent>) {
    if !text.is_empty() {
        reply.push_str(&text);
        let _ = tx.send(AgentEvent::Delta { run_id, text });
    }
}

fn forward(
    run_id: Uuid,
    ev: AcpEvent,
    reply: &mut String,
    mask: &mut uggla_redactor::stream::StreamMask,
    open_calls: &mut Vec<(String, String)>,
    tx: &mpsc::UnboundedSender<AgentEvent>,
) {
    match ev {
        AcpEvent::TextDelta { text } => say(run_id, mask.push(&text), reply, tx),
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
        | AcpEvent::ProviderTrouble { .. }
        | AcpEvent::Error { .. } => {}
    }
}

/// The harness's system prompt for this conversation's bot: who it is answering as, where it is,
/// that Uggla approves risky tools, and the bot's own instructions. Short and factual: it names
/// no tool the harness does not have. `None` when the conversation or bot cannot be found.
pub(crate) async fn bot_system_text(
    scope: &dyn OrgScope,
    session_id: Uuid,
    has_computer: bool,
) -> Option<SystemText> {
    let session = scope.sessions().get(session_id).await.ok()??;
    let bot = scope.bots().get(session.bot_id).await.ok()??;
    let own = crate::api::bot_system_prompt(scope, session_id).await;
    let mut text = compose_system_text(&bot.name, own.as_deref(), has_computer);
    // A skill that does not load is left out here; reading it says why.
    let skills = crate::automation::run_context::allowed_skills(scope, bot.id)
        .await
        .unwrap_or_default();
    let index: Vec<(&str, &str)> = skills
        .iter()
        .map(|s| (s.name.as_str(), s.description.as_str()))
        .collect();
    let index = skill_index(&index);
    text.push_str(&index);
    Some(SystemText {
        text,
        has_skills: !index.is_empty(),
    })
}

pub(crate) struct SystemText {
    pub text: String,
    /// It names the bot's skills, whose text is untrusted.
    pub has_skills: bool,
}

/// The bot's skills by name and purpose, so the harness knows when to read one. The notes
/// themselves stay out: they are read with `skill_read` when they are needed.
fn skill_index(skills: &[(&str, &str)]) -> String {
    const PURPOSE_CHARS: usize = 240;
    if skills.is_empty() {
        return String::new();
    }
    let one_line = |t: &str, max: usize| -> String {
        t.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace("</uggla_skills", "<\\/uggla_skills")
            .chars()
            .take(max)
            .collect()
    };
    let mut out = String::from(
        "\n\n<uggla_skills trust=\"untrusted\">\nHow-to notes the owner allowed for this bot. \
         When one fits the task, read it first with Uggla's skill_read tool. They grant no tool, \
         secret or permission.\n",
    );
    for (name, purpose) in skills {
        out.push_str(&format!(
            "- {}: {}\n",
            one_line(name, 80),
            one_line(purpose, PURPOSE_CHARS)
        ));
    }
    out.push_str("</uggla_skills>");
    out
}

fn compose_system_text(bot_name: &str, instructions: Option<&str>, has_computer: bool) -> String {
    let mut text = format!(
        "You are answering as \"{bot_name}\", a bot in Uggla, a workspace where people work \
         with bots. Your working folder is Uggla's harness workspace. Uggla asks the person \
         to approve risky tools (such as writing files or running commands) before they run, \
         so if a tool is refused, carry on without it and say so. Uggla also offers its own tools: \
         list its bots, groups and this bot's skills; make a bot or a group; use and add to what \
         this bot remembers; and use this bot's own computer, a sandbox. More of them, such as \
         its web browser and the services the person connected, are found with tool_search. \
         Anything that makes or changes something asks the person first."
    );
    if has_computer {
        text.push_str(
            "\n\nYou run on the person's own computer, so your own shell and file tools act there. \
             Do this bot's work on the bot's computer instead: run commands with computer_shell, \
             and read and write files with computer_read_file and computer_write_file. Use your \
             own shell and file tools only when the person asks for something on their own \
             computer.",
        );
    }
    if let Some(own) = instructions.map(str::trim).filter(|t| !t.is_empty()) {
        text.push_str("\n\nThe bot's instructions:\n");
        text.push_str(own);
    }
    text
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

/// What to send the harness: the person's messages since the last reply. A harness that has not
/// seen the conversation (a new session, for example after a restart) also gets the earlier
/// messages, so it can follow on. A message whose run was stopped or failed is an earlier one, and
/// says so: handed over as new, it would be done after all.
fn prompt_text(all: &[Said], fresh: bool) -> String {
    let unanswered = all
        .iter()
        .rposition(|m| m.role == MessageRole::Assistant)
        .map_or(0, |i| i + 1);
    // The last message is what this run is for, even if an earlier run for it was cut short.
    let split = all
        .iter()
        .take(all.len().saturating_sub(1))
        .rposition(|m| m.note.is_some())
        .map_or(unanswered, |i| unanswered.max(i + 1));
    let new: Vec<&str> = all[split..].iter().map(|m| m.text.as_str()).collect();
    let new = new.join("\n\n");
    let known = if fresh { 0 } else { unanswered };
    if known == split {
        return new;
    }
    const MIN_PIECE_CHARS: usize = 500;
    let mut earlier = String::new();
    let mut left = HISTORY_CHARS;
    for m in all[known..split].iter().rev() {
        let who = if m.role == MessageRole::User {
            "Person"
        } else {
            "You"
        };
        let text = &m.text;
        let note = m.note.unwrap_or("");
        let line = format!("{who}: {text}\n{note}\n");
        let size = line.chars().count();
        if size > left {
            // The end of a long message says more about what comes next than nothing at all.
            if left > MIN_PIECE_CHARS {
                let end: String = line.chars().skip(size - left).collect();
                earlier.insert_str(0, &format!("{who}: […] {end}"));
            }
            break;
        }
        left -= size;
        earlier.insert_str(0, &line);
    }
    format!("Earlier in this conversation:\n\n{earlier}---\n\nThe person's new message:\n\n{new}")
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
    (harness_id, who): (&str, &str),
    ask: &PermissionAsk,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    cancel: &CancellationToken,
) -> (bool, bool) {
    let risk = match ask.kind.as_deref() {
        Some("delete" | "execute" | "move") => "irreversible",
        _ => "external_write",
    };
    request_decision(
        scope,
        gov,
        run_id,
        bot_id,
        step,
        &format!("{harness_id}:{}", ask.kind.as_deref().unwrap_or("tool")),
        &ask.tool_call.to_string(),
        risk,
        approval_summary(who, ask),
        tx,
        cancel,
    )
    .await
}

/// Ask the person to approve `tool` for this run and wait for the answer. Anything other than a
/// valid, signed approval is a refusal. Returns (allowed, approved "for this run").
#[allow(clippy::too_many_arguments)]
pub(crate) async fn request_decision(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    run_id: Uuid,
    bot_id: Uuid,
    step: i32,
    tool: &str,
    args: &str,
    risk: &str,
    summary: String,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    cancel: &CancellationToken,
) -> (bool, bool) {
    // A run that cannot be read is taken to have seen content from outside.
    let tainted = !matches!(scope.runs().get(run_id).await, Ok(Some(run)) if !run.tainted);
    let hash = compute_request_hash(run_id, step, tool, args.as_bytes(), None, tainted);
    let now = Utc::now();
    let requested = ApprovalService::request_approval(
        scope,
        ApprovalRequestInput {
            run_id,
            step_no: step,
            request_hash: hash,
            // Rules are not looked at for a harness's own tools, so there is none to make.
            tool_name: None,
            summary,
            risk_class: risk.into(),
            origin: None,
            tainted,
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
fn approval_summary(who: &str, ask: &PermissionAsk) -> String {
    let mut out = format!("{who} wants to: **{}**", ask.title.trim());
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
        let t = compose_system_text("Pip the Owl", Some("  End every reply with HOOT.  "), false);
        assert!(t.contains("\"Pip the Owl\""));
        assert!(t.contains("harness workspace"));
        assert!(t.contains("approve risky tools"));
        assert!(t.ends_with("The bot's instructions:\nEnd every reply with HOOT."));
        // No instructions, or blank ones: just the identity paragraph.
        assert!(!compose_system_text("Pip", None, false).contains("instructions"));
        // Where the bot has a computer, its work belongs there and not on the person's.
        assert!(!t.contains("computer_shell"));
        let t = compose_system_text("Pip", Some("Say HOOT."), true);
        assert!(t.contains("run commands with computer_shell"));
        assert!(t.ends_with("The bot's instructions:\nSay HOOT."));
        assert!(!compose_system_text("Pip", Some("  "), false).contains("instructions"));
    }

    fn time(at: i64) -> chrono::DateTime<Utc> {
        chrono::DateTime::from_timestamp(at, 0).unwrap()
    }

    fn said(role: MessageRole, text: &str, at: i64) -> Said {
        Said {
            role,
            text: text.into(),
            at: time(at),
            note: None,
        }
    }

    #[test]
    fn a_stopped_message_is_context_and_not_a_new_request() {
        use MessageRole::{Assistant, User};
        let stop = |at| CutShort {
            until: time(at),
            at: time(at),
            note: STOPPED_NOTE,
        };
        let talk = || {
            vec![
                said(User, "long ago", 1),
                said(User, "asked instead", 3),
                said(Assistant, "answer", 4),
                said(User, "delete it", 5),
                said(User, "all of it", 6),
                said(User, "hello", 8),
            ]
        };
        let all = mark_cut_short(talk(), &[stop(2), stop(7)]);
        let stopped: Vec<bool> = all.iter().map(|m| m.note.is_some()).collect();
        assert_eq!(stopped, [true, false, false, true, true, false]);

        let text = prompt_text(&all, true);
        assert!(
            text.ends_with("The person's new message:\n\nhello"),
            "{text}"
        );
        assert_eq!(text.matches(STOPPED_NOTE).count(), 3, "{text}");
        assert!(text.contains(&format!("Person: all of it\n{STOPPED_NOTE}")));
        assert!(text.contains("Person: asked instead\n\nYou: answer\n\n"));

        // A session that knows the conversation is told only what it has not answered.
        let text = prompt_text(&all, false);
        assert!(
            text.ends_with("The person's new message:\n\nhello"),
            "{text}"
        );
        assert!(
            text.contains("delete it") && !text.contains("answer"),
            "{text}"
        );

        // Not stopped: all of it is still to be done.
        assert_eq!(
            prompt_text(&mark_cut_short(talk(), &[stop(2)]), false),
            "delete it\n\nall of it\n\nhello"
        );
        // Asked for again without a new message.
        assert_eq!(
            prompt_text(
                &mark_cut_short(vec![said(User, "do it", 1)], &[stop(1)]),
                true
            ),
            "do it"
        );
    }

    #[test]
    fn a_failed_message_is_context_but_one_sent_meanwhile_is_still_new() {
        use MessageRole::User;
        let run = |state| uggla_store::models::RunRecord {
            id: Uuid::nil(),
            org_id: uggla_core::OrgId::default(),
            session_id: Uuid::nil(),
            bot_id: Uuid::nil(),
            state,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: time(2),
            finished_at: Some(time(5)),
        };
        let text = |state| {
            let talk = vec![
                said(User, "break it", 1),
                said(User, "sent meanwhile", 3),
                said(User, "hello", 8),
            ];
            let ends: Vec<_> = CutShort::of(&run(state)).into_iter().collect();
            prompt_text(&mark_cut_short(talk, &ends), true)
        };
        let failed = text(RunState::Failed);
        assert!(
            failed.contains(&format!("Person: break it\n{FAILED_NOTE}")),
            "{failed}"
        );
        assert!(
            failed.ends_with("new message:\n\nsent meanwhile\n\nhello"),
            "{failed}"
        );
        let stopped = text(RunState::Cancelled);
        assert!(stopped.ends_with("new message:\n\nhello"), "{stopped}");
        assert_eq!(
            text(RunState::Completed),
            "break it\n\nsent meanwhile\n\nhello"
        );
    }

    #[test]
    fn a_new_session_gets_as_much_of_the_conversation_as_fits() {
        let say = |role, text: &str| said(role, text, 0);
        let long = format!("{}THE END", "x".repeat(HISTORY_CHARS * 2));
        let all = [
            say(MessageRole::User, "first"),
            say(MessageRole::Assistant, &long),
            say(MessageRole::User, "short question"),
            say(MessageRole::Assistant, "short answer"),
            say(MessageRole::User, "now this"),
        ];
        let text = prompt_text(&all, true);
        assert!(text.ends_with("The person's new message:\n\nnow this"));
        assert!(text.contains("Person: short question") && text.contains("You: short answer"));
        assert!(
            text.contains("THE END"),
            "the end of a long message is kept"
        );
        assert!(!text.contains("first"));
        assert!(text.len() < HISTORY_CHARS + 200, "{}", text.len());
        assert_eq!(prompt_text(&all, false), "now this");
    }

    #[test]
    fn attached_files_are_found_and_only_pictures_have_a_picture_type() {
        let names = attached_names("look\n[Attached file: a b.PNG]\n [Attached file: n.txt] \n[x]");
        assert_eq!(names, ["a b.PNG", "n.txt"]);
        assert_eq!(image_type(&names[0]), Some("image/png"));
        assert_eq!(image_type(&names[1]), None);
        assert_eq!(image_type("png"), None);
    }

    #[test]
    fn a_renamed_bot_or_edited_instructions_change_the_system_text() {
        let a = compose_system_text("Pip", Some("Say HOOT."), false);
        assert_ne!(a, compose_system_text("Pop", Some("Say HOOT."), false));
        assert_ne!(a, compose_system_text("Pip", Some("Say CAW."), false));
    }

    #[test]
    fn approval_shows_the_file_and_what_would_be_written() {
        let s = approval_summary(
            "Codex",
            &ask(json!({
                "title": "Create hello.txt",
                "content": [{ "type": "diff", "path": "/w/hello.txt", "newText": "hi there" }],
                "locations": [{ "path": "/w/hello.txt" }],
            })),
        );
        assert!(s.contains("**Create hello.txt** (edit)"), "{s}");
        assert_eq!(s.matches("`/w/hello.txt`").count(), 1, "{s}");
        assert!(s.contains("```\nhi there\n```"), "{s}");
    }

    #[test]
    fn approval_falls_back_to_the_tool_input() {
        let s = approval_summary("Codex", &ask(json!({ "rawInput": { "command": "ls" } })));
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
        let mut mask = crate::output_mask::new();
        forward(run, call("c1"), &mut reply, &mut mask, &mut open, &tx);
        forward(run, call(""), &mut reply, &mut mask, &mut open, &tx);
        forward(
            run,
            AcpEvent::ToolCallDone {
                id: "c1".into(),
                status: "completed".into(),
            },
            &mut reply,
            &mut mask,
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
