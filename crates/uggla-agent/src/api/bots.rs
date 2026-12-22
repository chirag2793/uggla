//! Bots: list, create, read, change and delete.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use uggla_store::{BotRecord, BotState, OrgScope};
use uuid::Uuid;

use super::{ApiError, ApiState, AuthPrincipal, GovernanceHandles, append_audit, authenticate};

#[derive(Debug, Deserialize)]
pub struct CreateBotReq {
    pub name: String,
    #[serde(default)]
    pub config: serde_json::Value,
    pub model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateBotReq {
    pub name: Option<String>,
    pub config: Option<serde_json::Value>,
    pub state: Option<BotState>,
}

pub(super) async fn list_bots(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<BotRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let bots = scope.bots().list(false).await?;
    Ok(Json(bots))
}

pub(super) async fn create_bot(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<CreateBotReq>,
) -> Result<(StatusCode, Json<BotRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let bot = create_bot_for(
        &*scope,
        &principal,
        &req.name,
        req.model.as_deref(),
        req.config,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(bot)))
}

/// Make a bot owned by `principal`. Shared by the web API and by what a harness may ask for.
pub(crate) async fn create_bot_for(
    scope: &dyn OrgScope,
    principal: &AuthPrincipal,
    name: &str,
    model: Option<&str>,
    config: serde_json::Value,
) -> Result<BotRecord, ApiError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request("bot name must not be empty"));
    }
    let mut config = if config.is_null() { json!({}) } else { config };
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty())
        && let Some(obj) = config.as_object_mut()
    {
        obj.insert("model".into(), json!(model));
    }
    let now = Utc::now();
    let bot = BotRecord {
        id: Uuid::new_v4(),
        org_id: principal.org_id,
        name: name.to_string(),
        owner_subject: principal.subject_id,
        config,
        state: BotState::Active,
        created_at: now,
        updated_at: now,
    };
    scope.bots().upsert(bot.clone()).await?;
    append_audit(scope, principal, "bot.create", &bot.id.to_string()).await?;
    Ok(bot)
}

pub(super) async fn get_bot(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<Json<BotRecord>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let bot = scope
        .bots()
        .get(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    Ok(Json(bot))
}

pub(super) async fn patch_bot(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<UpdateBotReq>,
) -> Result<Json<BotRecord>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut bot = scope
        .bots()
        .get(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    if let Some(name) = req.name {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request("bot name must not be empty"));
        }
        bot.name = trimmed.to_string();
    }
    if let Some(config) = req.config {
        bot.config = config;
    }
    if let Some(next_state) = req.state {
        bot.state = next_state;
    }
    bot.updated_at = Utc::now();
    scope.bots().upsert(bot.clone()).await?;
    append_audit(&*scope, &principal, "bot.update", &bot.id.to_string()).await?;
    Ok(Json(bot))
}

pub(super) async fn delete_bot(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if !scope.bots().set_state(bot_id, BotState::Deleting).await? {
        return Err(ApiError::not_found("bot not found"));
    }
    crate::computer_api::cleanup_bot_computer(&*scope, gov.sandboxes.as_ref(), bot_id).await;
    append_audit(&*scope, &principal, "bot.delete", &bot_id.to_string()).await?;
    Ok(StatusCode::NO_CONTENT)
}
