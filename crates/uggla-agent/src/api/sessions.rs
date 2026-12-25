//! Conversations and their messages.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_store::{BotState, MessageRole, RunState, SessionRecord};
use uuid::Uuid;

use super::{ApiError, ApiState, append_audit, authenticate};
use crate::tasks;

#[derive(Debug, Deserialize)]
pub struct CreateSessionReq {
    pub title: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MessageView {
    pub id: Uuid,
    pub seq: u64,
    pub role: MessageRole,
    pub content: String,
    pub tainted: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub(super) struct MessageQuery {
    #[serde(default)]
    after_seq: u64,
    #[serde(default = "default_page_limit")]
    limit: u32,
}

const fn default_page_limit() -> u32 {
    50
}

pub(super) async fn list_sessions(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<Json<Vec<SessionRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    // A background task's session is not a conversation of its own, but a thread another bot
    // opened with this one is: it is what the bot is being asked, and what it answered.
    let task_sessions = scope.background_tasks().task_session_ids().await?;
    let mut sessions = scope.sessions().list_by_bot(bot_id, 200, 0).await?;
    sessions.retain(|s| {
        !s.title
            .as_deref()
            .is_some_and(|t| t.starts_with(crate::loops::experiments::EVAL_TITLE_PREFIX))
    });
    // A routine run that had nothing to say is in the routine's history, not in the way here.
    let quiet = crate::automation::flow::quiet_sessions(scope.as_ref())
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    sessions.retain(|s| !quiet.contains(&s.id));
    sessions.retain(|s| {
        !task_sessions.contains(&s.id)
            || s.title.as_deref().is_some_and(|t| {
                t.starts_with(tasks::THREAD_TITLE_PREFIX)
                    || t.starts_with(tasks::DELEGATED_TITLE_PREFIX)
            })
    });
    Ok(Json(sessions))
}

pub(super) async fn create_session(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<CreateSessionReq>,
) -> Result<(StatusCode, Json<SessionRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let bot = scope
        .bots()
        .get(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    if bot.state == BotState::Deleting {
        return Err(ApiError::bad_request(
            "cannot create session on deleting bot",
        ));
    }
    let session = SessionRecord {
        id: Uuid::new_v4(),
        org_id: principal.org_id,
        bot_id,
        subject_id: principal.subject_id,
        title: req.title,
        created_at: Utc::now(),
    };
    scope.sessions().create(session.clone()).await?;
    append_audit(
        &*scope,
        &principal,
        "session.create",
        &session.id.to_string(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(session)))
}

pub(super) async fn delete_session(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if scope.sessions().get(session_id).await?.is_none() {
        return Err(ApiError::not_found("session not found"));
    }
    // A group's conversation goes with the group.
    if crate::groups::group_of_session(&*scope, session_id)
        .await
        .is_some()
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "this chat belongs to a group; delete the group instead",
        ));
    }
    let unfinished = scope
        .runs()
        .list_by_session(session_id)
        .await?
        .iter()
        .any(|run| {
            !matches!(
                run.state,
                RunState::Completed | RunState::Failed | RunState::Cancelled
            )
        });
    if unfinished {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "a run in this chat has not finished; stop it first",
        ));
    }
    if !scope.sessions().delete(session_id).await? {
        return Err(ApiError::not_found("session not found"));
    }
    append_audit(
        &*scope,
        &principal,
        "session.delete",
        &session_id.to_string(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn list_messages(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
    Query(query): Query<MessageQuery>,
) -> Result<Json<Vec<MessageView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    if scope.sessions().get(session_id).await?.is_none() {
        return Err(ApiError::not_found("session not found"));
    }
    let rows = scope
        .messages()
        .list_paginated(session_id, query.after_seq, query.limit.clamp(1, 200))
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for m in rows {
        let plain = scope
            .unseal_interim(&m.content_enc)
            .map_err(|e| ApiError::internal(format!("decrypt message: {e}")))?;
        out.push(MessageView {
            id: m.id,
            seq: m.seq,
            role: m.role,
            content: String::from_utf8_lossy(&plain).into_owned(),
            tainted: m.tainted,
            created_at: m.created_at,
        });
    }
    Ok(Json(out))
}
