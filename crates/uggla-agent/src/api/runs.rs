//! Starting, reading, cancelling, pausing, resuming and stopping runs.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::HeaderMap;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uggla_store::{MessageRole, OrgScope, RunRecord, RunState, SessionRecord};
use uuid::Uuid;

use super::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, RUN_LEASE_SECS, append_audit,
    authenticate, run_model, spawn_run_boxed, spawn_run_execution,
};
use crate::automation::receipts;
use crate::context::AgentEvent;
use crate::tasks;

#[derive(Debug, Deserialize)]
pub struct PostMessageReq {
    pub content: String,
    pub model: String,
    /// What "done" means for the run this message starts (spec 018).
    #[serde(default)]
    pub goal: Option<crate::loops::goal::GoalSpec>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PostMessageResp {
    pub message_id: Uuid,
    pub run_id: Uuid,
    pub seq: u64,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_session_run(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    scope: &dyn OrgScope,
    principal: &AuthPrincipal,
    session: &SessionRecord,
    content: &str,
    model: &str,
    goal: Option<&crate::loops::goal::GoalSpec>,
) -> Result<PostMessageResp, ApiError> {
    if model.trim().is_empty() {
        return Err(ApiError::bad_request(
            "explicit non-empty model is required",
        ));
    }
    let content_enc = scope
        .seal_interim(content.as_bytes())
        .map_err(|e| ApiError::internal(format!("seal message: {e}")))?;
    let msg = scope
        .messages()
        .append(
            session.id,
            principal.subject_id,
            MessageRole::User,
            content_enc,
            "interim-v1",
            false,
        )
        .await?;

    // "@Name ..." goes straight to that bot, and its reply comes back into this conversation.
    match tasks::route_mention(state, gov, principal, session, msg.id, content, model).await {
        Ok(Some(task_run)) => {
            append_audit(scope, principal, "message.mention", &task_run.to_string()).await?;
            return Ok(PostMessageResp {
                message_id: msg.id,
                run_id: task_run,
                seq: msg.seq,
            });
        }
        Ok(None) => {}
        Err(err) => tracing::warn!(%err, "could not route an @mention; the bot here answers"),
    }

    // The bot is already working: it reads this before its next step, so no second run starts.
    if let Some(active) = crate::steer::active_run(scope, &gov.harnesses, session.id).await? {
        append_audit(scope, principal, "run.steered", &active.id.to_string()).await?;
        return Ok(PostMessageResp {
            message_id: msg.id,
            run_id: active.id,
            seq: msg.seq,
        });
    }

    // What earlier runs read is still in front of the model.
    let tainted = crate::automation::run_context::session_tainted(scope, session.id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let run_id = Uuid::new_v4();
    let run = RunRecord {
        id: run_id,
        org_id: principal.org_id,
        session_id: session.id,
        bot_id: session.bot_id,
        state: RunState::Queued,
        // Claimed from the start, so no recovery loop picks it up while we execute it.
        claimed_by: Some(gov.worker_id.clone()),
        claim_expires_at: Some(Utc::now() + chrono::Duration::seconds(RUN_LEASE_SECS)),
        tainted,
        created_at: Utc::now(),
        finished_at: None,
    };
    scope.runs().create(run).await?;
    if let Some(goal) = goal {
        crate::loops::goal::save_run_goal(scope, run_id, goal)
            .await
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
    }
    append_audit(scope, principal, "run.queued", &run_id.to_string()).await?;

    spawn_run_execution(
        state.clone(),
        Arc::clone(gov),
        principal.clone(),
        session.id,
        run_id,
        model.to_string(),
    )
    .await;

    Ok(PostMessageResp {
        message_id: msg.id,
        run_id,
        seq: msg.seq,
    })
}

pub(super) async fn post_message(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
    Json(req): Json<PostMessageReq>,
) -> Result<Json<PostMessageResp>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let session = scope
        .sessions()
        .get(session_id)
        .await?
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    if let Some(goal) = &req.goal {
        goal.validate().map_err(ApiError::bad_request)?;
    }
    let resp = start_session_run(
        &state,
        &gov,
        &*scope,
        &principal,
        &session,
        &req.content,
        &req.model,
        req.goal.as_ref(),
    )
    .await?;
    Ok(Json(resp))
}

pub(super) async fn get_run(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<RunRecord>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    Ok(Json(run))
}

pub(super) async fn cancel_run(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<RunRecord>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let run = stop_run(&state, &gov, &*scope, run_id).await?;
    append_audit(&*scope, &principal, "run.cancel", &run_id.to_string()).await?;
    Ok(Json(run))
}

/// Pauses a run at its next step (spec 017). Unlike cancel, nothing is lost: resume carries on
/// from the same checkpoint. The bot's computer is released by its idle timer meanwhile.
pub(super) async fn pause_run(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    if receipts::is_finished(run.state) {
        return Err(ApiError::bad_request("the run has already finished"));
    }
    let newly = scope.run_pauses().pause(run_id, Utc::now()).await?;
    if newly {
        append_audit(&*scope, &principal, "run.pause", &run_id.to_string()).await?;
    }
    Ok(Json(
        serde_json::json!({ "run_id": run_id, "paused": true }),
    ))
}

/// Resumes a paused run from where it stopped. If it is still finishing its current step, it
/// simply does not stop.
pub(super) async fn resume_run(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    if !scope.run_pauses().resume(run_id).await? {
        return Ok(Json(
            serde_json::json!({ "run_id": run_id, "paused": false }),
        ));
    }
    append_audit(&*scope, &principal, "run.resume", &run_id.to_string()).await?;
    if crate::tasks::is_waiting(&run) {
        // Paused while it waited for a slot: back in the queue, which may start it now.
        crate::tasks::start_queued(&state, &gov, &principal, run_id).await;
        return Ok(Json(
            serde_json::json!({ "run_id": run_id, "paused": false }),
        ));
    }
    // Stopped and waiting: start it again now. This process paused it, so it can take its lease
    // straight back; otherwise the recovery loop picks it up once the old lease runs out.
    let executing = state.run_cancels.lock().await.contains_key(&run_id);
    // A paused task gave up its slot (T018); if every slot is taken now, it waits its turn.
    if run.state == RunState::Queued
        && !executing
        && crate::tasks::may_resume_now(&*scope, &gov.worker_id, &run)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?
        && scope
            .runs()
            .claim(run_id, &gov.worker_id, Utc::now(), RUN_LEASE_SECS)
            .await?
        && let Some(model) = run_model(&gov, &*scope, &run).await
    {
        let _ = state
            .ws_hub
            .publish(
                run.session_id,
                AgentEvent::RunState {
                    run_id,
                    state: RunState::Running,
                    reason: Some("resumed_by_user".into()),
                },
            )
            .await;
        spawn_run_boxed(
            state.clone(),
            Arc::clone(&gov),
            principal.clone(),
            run.session_id,
            run_id,
            model,
        )
        .await;
    }
    Ok(Json(
        serde_json::json!({ "run_id": run_id, "paused": false }),
    ))
}

pub(crate) async fn stop_run(
    state: &ApiState,
    gov: &GovernanceHandles,
    scope: &dyn OrgScope,
    run_id: Uuid,
) -> Result<RunRecord, ApiError> {
    let mut run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    // In the store first: from then on the run cannot complete, so its reply is not kept.
    let now = Utc::now();
    let stopped = scope.runs().cancel(run_id, now).await?;
    let executing = match state.run_cancels.lock().await.get(&run_id) {
        Some(token) => {
            token.cancel();
            true
        }
        None => false,
    };
    // A paused run has no executor; it is simply marked cancelled. The pause goes with it.
    let _ = scope.run_pauses().resume(run_id).await;
    if stopped {
        run.state = RunState::Cancelled;
        run.finished_at = Some(now);
        let _ = state
            .ws_hub
            .publish(
                run.session_id,
                AgentEvent::RunState {
                    run_id,
                    state: RunState::Cancelled,
                    reason: Some("cancelled_by_user".into()),
                },
            )
            .await;
    } else if let Some(ended) = scope.runs().get(run_id).await? {
        // It ended by itself first, and says how.
        run = ended;
    }
    // An executor writes the receipt itself, after its last step is recorded.
    if !executing {
        gov.run_models.lock().await.remove(&run_id);
        receipts::settle_quietly(scope, &gov.automation, run_id).await;
        tasks::report_quietly(scope, run_id).await;
    }
    Ok(run)
}
