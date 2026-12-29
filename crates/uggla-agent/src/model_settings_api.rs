//! The routes of the model provider and key set from the web app.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::HeaderMap;
use chrono::Utc;
use serde::Deserialize;
use uggla_core::{OrgResidency, ZdrStatus};
use uggla_llm::{LlmProvider, ProviderKind};
use uggla_store::OrgScope;
use uuid::Uuid;

use crate::api::{
    ApiError, ApiState, FailClosedProvider, GovernanceHandles, append_audit, authenticate,
};
use crate::model_settings::{
    AddKeyReq, ModelSettings, ModelSettingsView, SaveBackupReq, SaveModelReq, SaveModelResult,
    SettingsError, policy_id, stored_waiver,
};
use crate::runtime::residency_from_env;

fn settings_of(gov: &GovernanceHandles) -> Result<&Arc<ModelSettings>, ApiError> {
    gov.model_settings
        .as_ref()
        .ok_or_else(|| ApiError::not_found("model settings are set through the environment here"))
}

/// Adds the recorded residency waiver for the provider now in use.
async fn with_waiver(
    mut view: ModelSettingsView,
    scope: &dyn OrgScope,
    kind: ProviderKind,
) -> ModelSettingsView {
    if view.provider.is_some() {
        view.residency_waiver_at = stored_waiver(scope, kind).await.map(|w| w.signed_at);
    }
    if let Some(backup) = view.backup.as_mut()
        && let Ok((kind, _)) = crate::runtime::provider_kind(&backup.provider)
    {
        backup.residency_waiver_at = stored_waiver(scope, kind).await.map(|w| w.signed_at);
    }
    view
}

impl From<SettingsError> for ApiError {
    fn from(err: SettingsError) -> Self {
        match err {
            SettingsError::Invalid(why) => Self::bad_request(why),
            SettingsError::Storage => Self::internal("could not save the model settings"),
        }
    }
}

pub(crate) async fn get_model_settings(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.view().await;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

pub(crate) async fn put_model_settings(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<SaveModelReq>,
) -> Result<Json<SaveModelResult>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut result = settings_of(&gov)?.save(req).await?;
    // The list of models belonged to the old provider; the next request asks the new one.
    *gov.model_cache.lock().await = None;
    // The key is never written to the audit log, only that it changed.
    append_audit(&*scope, &principal, "settings.model.saved", "model").await?;
    result.settings = with_waiver(result.settings, &*scope, state.provider.kind()).await;
    Ok(Json(result))
}

pub(crate) async fn delete_model_settings(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?
        .clear(Arc::new(FailClosedProvider), ProviderKind::OpenAiCompat)
        .await
        .map_err(|_| ApiError::internal("could not remove the saved key"))?;
    *gov.model_cache.lock().await = None;
    append_audit(&*scope, &principal, "settings.model.cleared", "model").await?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

pub(crate) async fn post_model_key(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<AddKeyReq>,
) -> Result<Json<SaveModelResult>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut result = settings_of(&gov)?.add_key(req).await?;
    append_audit(&*scope, &principal, "settings.model.key_added", "model").await?;
    result.settings = with_waiver(result.settings, &*scope, state.provider.kind()).await;
    Ok(Json(result))
}

pub(crate) async fn delete_model_key(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.remove_key(id).await?;
    append_audit(&*scope, &principal, "settings.model.key_removed", "model").await?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

pub(crate) async fn put_model_backup(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<SaveBackupReq>,
) -> Result<Json<SaveModelResult>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut result = settings_of(&gov)?.save_backup(req).await?;
    append_audit(&*scope, &principal, "settings.model.backup_saved", "model").await?;
    result.settings = with_waiver(result.settings, &*scope, state.provider.kind()).await;
    Ok(Json(result))
}

pub(crate) async fn delete_model_backup(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.clear_backup().await?;
    append_audit(
        &*scope,
        &principal,
        "settings.model.backup_cleared",
        "model",
    )
    .await?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

/// Which provider an acceptance is about.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct WaiverFor {
    #[serde(default)]
    backup: bool,
}

/// The provider an acceptance is about: the one in use, or the backup.
async fn waiver_target(
    state: &ApiState,
    settings: &ModelSettings,
    about: &WaiverFor,
) -> Result<Arc<dyn LlmProvider>, ApiError> {
    if about.backup {
        return settings
            .backup()
            .await
            .map(|b| b.provider)
            .ok_or_else(|| ApiError::bad_request("Choose a backup provider first."));
    }
    Ok(Arc::clone(&state.provider))
}

/// An owner accepts that the provider in use has unverified data retention, so an EU
/// organisation's bots may use it. Recorded per provider type and audited as a ZDR waiver.
pub(crate) async fn put_residency_waiver(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    Query(about): Query<WaiverFor>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.view().await;
    if view.provider.is_none() {
        return Err(ApiError::bad_request("Choose a model provider first."));
    }
    if residency_from_env() != OrgResidency::Eu {
        return Err(ApiError::bad_request(
            "This server's data residency is not EU, so there is nothing to accept.",
        ));
    }
    let target = waiver_target(&state, settings_of(&gov)?, &about).await?;
    let kind = target.kind();
    let (region, zdr_status) = target.metadata().map_or_else(
        || ("unknown".to_string(), ZdrStatus::ByoKeyUnverified),
        |meta| (meta.region.as_str().to_string(), meta.zdr_status),
    );
    uggla_llm::residency::grant_zdr_waiver(
        &*scope,
        &policy_id(kind),
        &region,
        zdr_status,
        principal.subject_id,
        Utc::now(),
    )
    .await
    .map_err(|_| ApiError::internal("could not record the acceptance"))?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}

/// Withdraws the acceptance: an EU organisation's runs are blocked again for this provider.
pub(crate) async fn delete_residency_waiver(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    Query(about): Query<WaiverFor>,
    headers: HeaderMap,
) -> Result<Json<ModelSettingsView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let view = settings_of(&gov)?.view().await;
    let kind = waiver_target(&state, settings_of(&gov)?, &about)
        .await?
        .kind();
    uggla_llm::residency::revoke_zdr_waiver(
        &*scope,
        &policy_id(kind),
        principal.subject_id,
        Utc::now(),
    )
    .await
    .map_err(|_| ApiError::internal("could not withdraw the acceptance"))?;
    Ok(Json(
        with_waiver(view, &*scope, state.provider.kind()).await,
    ))
}
