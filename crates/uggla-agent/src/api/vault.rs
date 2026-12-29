//! Secrets, who may use them, and erasure requests.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::Utc;
use serde::Deserialize;
use uggla_core::{ActorId, Edition, SubjectId};
use uggla_store::{SecretGrantRecord, SecretMetadataRecord};
use uggla_vault::{
    DekScope, ErasureReceipt, ErasureService, InMemoryTombstoneStore, SecretBytes, TombstoneStore,
    VaultError,
};
use uuid::Uuid;

use super::{ApiError, ApiState, GovernanceHandles, authenticate};

#[derive(Deserialize, zeroize::Zeroize, zeroize::ZeroizeOnDrop)]
pub struct PutSecretReq {
    pub handle: String,
    #[serde(default = "default_secret_kind")]
    pub kind: String,
    pub value: String,
    pub origin_pattern: String,
    #[serde(default)]
    pub scope: Option<String>,
}

fn default_secret_kind() -> String {
    "password".to_string()
}

#[derive(Debug, Deserialize)]
pub struct GrantSecretReq {
    pub bot_id: Uuid,
    /// Also into fields that show what is typed, such as a user name.
    #[serde(default)]
    pub any_field: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct RequestErasureBody {
    subject_id: Option<Uuid>,
}

pub(super) async fn request_erasure(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<RequestErasureBody>,
) -> Result<(StatusCode, Json<ErasureReceipt>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let target_subject = req
        .subject_id
        .map(SubjectId::from_uuid)
        .unwrap_or(principal.subject_id);

    let fallback_local;
    let tombstones: &dyn TombstoneStore = if let Some(ts) = gov.tombstone_store.as_deref() {
        ts
    } else if state.edition == Edition::Local {
        fallback_local = InMemoryTombstoneStore::new(principal.org_id);
        &fallback_local
    } else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "tombstone store unavailable for GDPR erasure in hosted edition",
        ));
    };

    let receipt = ErasureService::erase_subject(
        &*scope,
        tombstones,
        gov.vault.backend(),
        target_subject,
        ActorId(principal.subject_id.0),
        Utc::now(),
    )
    .await
    .map_err(|e| match e {
        VaultError::BackendUnavailable(msg) => ApiError::new(StatusCode::SERVICE_UNAVAILABLE, msg),
        other => ApiError::internal(other.to_string()),
    })?;
    scope
        .memories()
        .tombstone_by_subject(target_subject)
        .await?;
    gov.automation
        .memory
        .lock()
        .await
        .purge_subject(target_subject);
    crate::computer_api::cleanup_bot_computer(&*scope, gov.sandboxes.as_ref(), target_subject.0)
        .await;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

pub(super) fn map_vault_err(err: VaultError) -> ApiError {
    match err {
        VaultError::InvalidInput(m) => ApiError::bad_request(m),
        VaultError::GrantDenied(m) | VaultError::PolicyDenied(m) => ApiError::forbidden(m),
        VaultError::OriginMismatch { expected, actual } => ApiError::forbidden(format!(
            "origin mismatch: expected {expected}, got {actual}"
        )),
        VaultError::NotFound => ApiError::not_found("secret not found"),
        VaultError::Store(e) => e.into(),
        other => ApiError::internal(other.to_string()),
    }
}

pub(super) async fn list_secrets(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SecretMetadataRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.secrets().list().await?;
    Ok(Json(rows))
}

pub(super) async fn put_secret(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(mut req): Json<PutSecretReq>,
) -> Result<(StatusCode, Json<SecretMetadataRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let key_scope = match req.scope.as_deref() {
        Some("org") => DekScope::Org,
        _ => DekScope::Subject(principal.subject_id),
    };
    let secret = SecretBytes::from_vec(std::mem::take(&mut req.value).into_bytes());
    let meta = gov
        .vault
        .put_secret(
            &*scope,
            &req.handle,
            &req.kind,
            &secret,
            &req.origin_pattern,
            key_scope,
            principal.subject_id,
            Utc::now(),
        )
        .await
        .map_err(map_vault_err)?;
    Ok((StatusCode::CREATED, Json(meta)))
}

pub(super) async fn grant_secret(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(secret_id): Path<Uuid>,
    Json(req): Json<GrantSecretReq>,
) -> Result<(StatusCode, Json<SecretGrantRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let grant = gov
        .vault
        .grant_secret_for(
            &*scope,
            secret_id,
            req.bot_id,
            principal.subject_id,
            req.any_field,
            Utc::now(),
        )
        .await
        .map_err(map_vault_err)?;
    Ok((StatusCode::CREATED, Json(grant)))
}

pub(super) async fn revoke_secret_grant(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path((_secret_id, grant_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let revoked = gov
        .vault
        .revoke_secret(&*scope, grant_id, principal.subject_id, Utc::now())
        .await
        .map_err(map_vault_err)?;
    if !revoked {
        return Err(ApiError::not_found("grant not found or already revoked"));
    }
    Ok(StatusCode::NO_CONTENT)
}
