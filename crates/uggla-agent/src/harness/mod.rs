//! Coding agents answering chat: their settings routes, their turns, and Uggla's own tools offered
//! to them. The programs themselves are kept by [`uggla_harness`].

mod catalogue;
pub(crate) mod chat;
pub(crate) mod flight;
pub(crate) mod mcp_http;
pub(crate) mod mcp_tools;

pub use uggla_harness::*;

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use uggla_core::Edition;

use crate::api::{ApiError, ApiState, GovernanceHandles, authenticate};

#[derive(Debug, Deserialize)]
pub struct SelectHarnessReq {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct PrewarmHarnessReq {
    #[serde(default)]
    pub conversation_id: String,
}

#[derive(Debug, Serialize)]
pub struct HarnessLoginResp {
    pub ok: bool,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Where the person finishes the sign-in; it is not done yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The code to type there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// `GET /v1/settings/harnesses`
pub(crate) async fn list_harnesses(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<HarnessesView>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let shared = state.edition == Edition::Hosted;
    Ok(Json(gov.harnesses.list(shared).await))
}

/// `POST /v1/settings/harnesses/select`
pub(crate) async fn select_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<SelectHarnessReq>,
) -> Result<Json<HarnessesView>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let shared = state.edition == Edition::Hosted;
    let view = gov
        .harnesses
        .select(&req.id, shared)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(view))
}

/// `GET /v1/settings/harnesses/active`: which harness answers chat, if any. Starts nothing.
pub(crate) async fn get_active_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ActiveHarness>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    Ok(Json(gov.harnesses.active().await))
}

/// `DELETE /v1/settings/harnesses/active`: chat goes back to Uggla's own model.
pub(crate) async fn clear_active_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ActiveHarness>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    gov.harnesses.clear_active().await;
    Ok(Json(gov.harnesses.active().await))
}

/// `POST /v1/settings/harnesses/{id}/login`
pub(crate) async fn login_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<HarnessLoginResp>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let shared = state.edition == Edition::Hosted;
    let mut resp = HarnessLoginResp {
        ok: true,
        id,
        message: None,
        url: None,
        code: None,
    };
    match gov.harnesses.begin_sign_in(&resp.id, shared).await {
        Ok(SignIn::Done(account)) => {
            resp.message = Some(match account {
                Some(plan) => format!("Signed in ({plan})."),
                None => "Signed in.".to_string(),
            });
        }
        Ok(SignIn::Link(link)) => {
            resp.message = Some(match &link.code {
                Some(_) => "Open this page and enter the code to finish signing in.".into(),
                None => "Open this page to finish signing in.".into(),
            });
            resp.url = Some(link.url);
            resp.code = link.code;
        }
        Err(message) => {
            resp.ok = false;
            resp.message = Some(message);
        }
    }
    Ok(Json(resp))
}

/// `PUT /v1/settings/harnesses/{id}/model`: the model and reasoning effort it answers with. An
/// absent one goes back to the harness's own.
pub(crate) async fn choose_harness_model(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(choice): Json<acp::ModelChoice>,
) -> Result<Json<HarnessesView>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    gov.harnesses
        .choose_model(&id, choice)
        .await
        .map_err(ApiError::bad_request)?;
    let shared = state.edition == Edition::Hosted;
    Ok(Json(gov.harnesses.list(shared).await))
}

/// `POST /v1/settings/harnesses/{id}/prewarm`
pub(crate) async fn prewarm_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<PrewarmHarnessReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let conv_id = if req.conversation_id.trim().is_empty() {
        "default"
    } else {
        req.conversation_id.trim()
    };
    // A real conversation is prewarmed with its bot's system prompt, so the first turn reuses it.
    let system_prompt = match uuid::Uuid::parse_str(conv_id) {
        Ok(session_id) => {
            chat::bot_system_text(scope.as_ref(), session_id, gov.sandboxes.is_some()).await
        }
        Err(_) => None,
    };
    if let Some(adapter) = gov.harnesses.adapter(&id) {
        check_confined(adapter.as_ref(), state.edition == Edition::Hosted)
            .map_err(ApiError::bad_request)?;
    }
    let mcp_url = mcp_http::endpoint_url(state.edition);
    let OpenSession { session_id, .. } = gov
        .harnesses
        .session_for(
            conv_id,
            &id,
            None,
            system_prompt.as_ref().map(|p| p.text.as_str()),
            Some(&mcp_url),
        )
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "id": id,
        "session_id": session_id,
    })))
}
