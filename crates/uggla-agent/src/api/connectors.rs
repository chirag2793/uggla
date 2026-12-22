//! The connector catalogue: install, connect, grant and revoke.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_core::{Edition, EnterprisePolicyLock, LocalSurfaceSettings, Surface, may_enable};
use uggla_mcp::{
    AuthKind, ConnectorManifest, McpError, OAuthTokenBundle, grant_bot_tools, install_connector,
    revoke_bot_grant, store_oauth_tokens,
};
use uggla_mcp_first::all_builtin_manifests;
use uggla_store::{
    ConnectorGrantRecord, ConnectorInstallRecord, ConnectorInstallState, ConnectorListingRecord,
    ConnectorReviewStatus, ConnectorTrust, ConnectorVisibility, OrgScope, TrustRootRecord, audit,
};
use uggla_vault::DekScope;
use uuid::Uuid;

use super::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, append_audit, authenticate, map_vault_err,
};

/// Public listing projection for `GET /v1/connectors` (never includes Vault secret IDs or tokens).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectorListingView {
    pub id: Uuid,
    pub connector_id: String,
    /// The name the owner gave a server they added.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A server the owner added by URL.
    pub added_by_you: bool,
    pub version: String,
    pub publisher: String,
    pub review_status: ConnectorReviewStatus,
    pub visibility: ConnectorVisibility,
    pub trust: ConnectorTrust,
    pub install_state: ConnectorInstallState,
    pub permissions: Vec<String>,
    pub tools: Vec<String>,
    pub created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_id: Option<Uuid>,
    #[serde(default)]
    pub grants: Vec<ConnectorGrantRecord>,
}

/// OAuth / API-key credential payload for `POST /v1/connectors/{id}/connect`.
/// Zeroized on drop and redacted in `Debug`.
#[derive(Deserialize, zeroize::Zeroize, zeroize::ZeroizeOnDrop)]
pub struct ConnectConnectorReq {
    #[serde(default, alias = "token", alias = "api_key")]
    pub access_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    #[zeroize(skip)]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

impl std::fmt::Debug for ConnectConnectorReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectConnectorReq")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_at", &self.expires_at)
            .field("scopes", &self.scopes)
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
pub struct GrantConnectorReq {
    pub bot_id: Uuid,
    #[serde(default)]
    pub tools_allowed: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct BotGrantReq {
    #[serde(alias = "connector_id", alias = "listing_id")]
    pub install_id: Uuid,
    #[serde(default)]
    pub tools_allowed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyLockState {
    pub lock: EnterprisePolicyLock,
    pub settings: LocalSurfaceSettings,
}

pub(crate) fn map_mcp_api_err(err: McpError) -> ApiError {
    match err {
        McpError::PolicyLocked(m)
        | McpError::PolicyDenied(m)
        | McpError::SignatureVerification(m)
        | McpError::DowngradeOrReplay(m) => ApiError::forbidden(m),
        McpError::UnverifiedBlockedInHosted => {
            ApiError::forbidden("unverified connectors are blocked in hosted edition")
        }
        McpError::DigestMismatch => {
            ApiError::new(StatusCode::CONFLICT, "connector manifest digest mismatch")
        }
        McpError::InstallNotActive(s) => ApiError::new(
            StatusCode::CONFLICT,
            format!("connector install is not active: {s}"),
        ),
        McpError::InvalidManifest(m) | McpError::OAuth(m) => ApiError::bad_request(m),
        McpError::Store(e) => e.into(),
        McpError::Vault(e) => map_vault_err(e),
        other => ApiError::internal(other.to_string()),
    }
}

pub(crate) async fn seed_builtin_catalog_if_empty(
    scope: &dyn OrgScope,
) -> Result<Vec<ConnectorListingRecord>, ApiError> {
    let existing = scope.connectors_catalog().list_listings(None).await?;
    if !existing.is_empty() {
        return Ok(existing);
    }
    let now = audit::normalize_timestamp(Utc::now());
    for manifest in all_builtin_manifests() {
        let digest = manifest.manifest_digest().map_err(map_mcp_api_err)?;
        let manifest_json = serde_json::to_value(&manifest)
            .map_err(|e| ApiError::internal(format!("encode builtin manifest: {e}")))?;
        let record = ConnectorListingRecord {
            id: Uuid::new_v4(),
            connector_id: manifest.connector.id.clone(),
            version: manifest.connector.version.clone(),
            manifest_digest: digest,
            manifest: manifest_json,
            publisher: manifest.connector.publisher.clone(),
            signature: None,
            countersignature: None,
            review_status: ConnectorReviewStatus::Unreviewed,
            visibility: manifest.connector.visibility,
            created_at: now,
        };
        scope.connectors_catalog().upsert_listing(record).await?;
    }
    Ok(scope.connectors_catalog().list_listings(None).await?)
}

pub(crate) async fn resolve_connector_install(
    scope: &dyn OrgScope,
    id: Uuid,
) -> Result<ConnectorInstallRecord, ApiError> {
    if let Some(install) = scope.connector_installs().get_install(id).await? {
        return Ok(install);
    }
    if let Some(install) = scope
        .connector_installs()
        .get_install_by_listing(id)
        .await?
    {
        return Ok(install);
    }
    Err(ApiError::not_found("connector install not found"))
}

async fn merged_trust_roots(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
) -> Result<Vec<TrustRootRecord>, ApiError> {
    let mut roots = scope.connectors_catalog().list_trust_roots(false).await?;
    let extra = gov.trust_roots.lock().await.clone();
    for root in extra {
        if !roots.iter().any(|r| r.id == root.id) {
            roots.push(root);
        }
    }
    Ok(roots)
}

pub(crate) fn derive_origin_pattern(manifest: &ConnectorManifest) -> String {
    manifest
        .auth
        .token_url
        .clone()
        .or_else(|| manifest.transport.endpoint.clone())
        .or_else(|| {
            manifest
                .egress
                .domains
                .first()
                .map(|d| format!("https://{}", d.trim_start_matches("*.")))
        })
        .unwrap_or_else(|| "https://localhost".to_string())
}

pub(super) async fn list_connectors(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ConnectorListingView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let listings = seed_builtin_catalog_if_empty(&*scope).await?;
    let installs = scope.connector_installs().list_installs().await?;

    let mut views = Vec::with_capacity(listings.len());
    for listing in listings {
        let added_by_you = uggla_mcp::is_owner_added(&listing);
        let manifest: Option<ConnectorManifest> =
            serde_json::from_value(listing.manifest.clone()).ok();
        let name = manifest
            .as_ref()
            .filter(|_| added_by_you)
            .map(|m| m.connector.name.clone());
        let (permissions, tools) = match manifest {
            Some(m) => {
                let perms = if m.permissions.scopes.is_empty() {
                    m.auth.scopes.clone()
                } else {
                    m.permissions.scopes.clone()
                };
                let tool_names = m.tool.into_iter().map(|t| t.name).collect();
                (perms, tool_names)
            }
            None => (Vec::new(), Vec::new()),
        };

        let matched_install = installs.iter().find(|i| i.listing_id == listing.id);
        // A removed server, or a tool list since replaced, is not a connector to install.
        if added_by_you
            && matched_install.is_none_or(|i| i.state == ConnectorInstallState::Disabled)
        {
            continue;
        }
        let (trust, install_state, install_id, grants) = match matched_install {
            Some(inst) => {
                let grants = scope
                    .connector_grants()
                    .list_grants_for_install(inst.id)
                    .await?;
                (inst.trust, inst.state, Some(inst.id), grants)
            }
            None => {
                let trust = if listing.review_status == ConnectorReviewStatus::Verified {
                    ConnectorTrust::Verified
                } else {
                    ConnectorTrust::Unverified
                };
                (trust, ConnectorInstallState::Disabled, None, Vec::new())
            }
        };

        views.push(ConnectorListingView {
            id: listing.id,
            connector_id: listing.connector_id,
            name,
            added_by_you,
            version: listing.version,
            publisher: listing.publisher,
            review_status: listing.review_status,
            visibility: listing.visibility,
            trust,
            install_state,
            permissions,
            tools,
            created_at: listing.created_at,
            install_id,
            grants,
        });
    }

    Ok(Json(views))
}

pub(super) async fn install_connector_handler(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(listing_id): Path<Uuid>,
) -> Result<(StatusCode, Json<ConnectorInstallRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let listing = scope
        .connectors_catalog()
        .get_listing(listing_id)
        .await?
        .ok_or_else(|| ApiError::not_found("connector listing not found"))?;

    if scope
        .connector_installs()
        .get_install_by_listing(listing.id)
        .await?
        .is_some()
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "connector is already installed",
        ));
    }

    let trust_roots = merged_trust_roots(&*scope, &gov).await?;
    let policy_lock = *gov.policy_lock.lock().await;
    let install = install_connector(
        &*scope,
        state.edition,
        &policy_lock,
        &listing,
        &trust_roots,
        principal.subject_id,
        Utc::now(),
    )
    .await
    .map_err(map_mcp_api_err)?;

    Ok((StatusCode::CREATED, Json(install)))
}

pub(super) async fn connect_connector_handler(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(mut req): Json<ConnectConnectorReq>,
) -> Result<Json<ConnectorInstallRecord>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let install = resolve_connector_install(&*scope, id).await?;
    let listing = scope
        .connectors_catalog()
        .get_listing(install.listing_id)
        .await?
        .ok_or_else(|| ApiError::not_found("connector listing not found"))?;
    let manifest: ConnectorManifest = serde_json::from_value(listing.manifest.clone())
        .map_err(|e| ApiError::internal(format!("stored listing manifest invalid: {e}")))?;

    let policy_lock = *gov.policy_lock.lock().await;
    if install.trust == ConnectorTrust::Unverified
        && (may_enable(&policy_lock, Surface::UnverifiedMarketplace).is_err()
            || state.edition == Edition::Hosted)
    {
        return Err(ApiError::forbidden(
            "unverified connectors are blocked by policy or hosted edition",
        ));
    }

    let token_opt = std::mem::take(&mut req.access_token)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if token_opt.is_none() && manifest.auth.kind != AuthKind::None {
        return Err(ApiError::bad_request("access_token or api_key is required"));
    }

    let now = Utc::now();
    if let Some(access_token) = token_opt {
        let refresh_token = std::mem::take(&mut req.refresh_token)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let scopes = std::mem::take(&mut req.scopes);
        let bundle = OAuthTokenBundle {
            access_token,
            refresh_token,
            expires_at: req.expires_at,
            scope: scopes,
            app: None,
        };
        let key_scope = match req.scope.as_deref() {
            Some("subject") => DekScope::Subject(principal.subject_id),
            _ => DekScope::Org,
        };
        let origin_pattern = derive_origin_pattern(&manifest);
        let _secret_id = store_oauth_tokens(
            &gov.vault,
            &*scope,
            install.id,
            &listing.connector_id,
            &origin_pattern,
            &bundle,
            key_scope,
            principal.subject_id,
            now,
        )
        .await
        .map_err(map_mcp_api_err)?;
    } else {
        scope
            .connector_installs()
            .update_install_state(install.id, ConnectorInstallState::Connected, None)
            .await?;
        append_audit(
            &*scope,
            &principal,
            "connector.oauth.connect",
            &install.id.to_string(),
        )
        .await?;
    }

    let updated = scope
        .connector_installs()
        .get_install(install.id)
        .await?
        .ok_or_else(|| ApiError::not_found("connector install not found"))?;
    Ok(Json(updated))
}

pub(super) async fn revoke_connector_handler(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<ConnectorInstallRecord>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let install = resolve_connector_install(&*scope, id).await?;
    let now = Utc::now();

    scope
        .connector_installs()
        .update_install_state(install.id, ConnectorInstallState::Disabled, None)
        .await?;

    let grants = scope
        .connector_grants()
        .list_grants_for_install(install.id)
        .await?;
    for g in grants {
        if g.revoked_at.is_none() {
            let _ = revoke_bot_grant(&*scope, install.id, g.id, principal.subject_id, now)
                .await
                .map_err(map_mcp_api_err)?;
        }
    }

    append_audit(
        &*scope,
        &principal,
        "connector.revoke",
        &install.id.to_string(),
    )
    .await?;

    let updated = scope
        .connector_installs()
        .get_install(install.id)
        .await?
        .ok_or_else(|| ApiError::not_found("connector install not found"))?;
    Ok(Json(updated))
}

async fn create_connector_grant(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    edition: Edition,
    principal: &AuthPrincipal,
    install: &ConnectorInstallRecord,
    bot_id: Uuid,
    tools_allowed: Vec<String>,
) -> Result<ConnectorGrantRecord, ApiError> {
    if install.state == ConnectorInstallState::Disabled {
        return Err(ApiError::forbidden("connector install is disabled"));
    }
    let policy_lock = *gov.policy_lock.lock().await;
    if install.trust == ConnectorTrust::Unverified
        && (may_enable(&policy_lock, Surface::UnverifiedMarketplace).is_err()
            || edition == Edition::Hosted)
    {
        return Err(ApiError::forbidden(
            "unverified connectors cannot be granted under policy lock or hosted edition",
        ));
    }
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let cleaned_tools: Vec<String> = tools_allowed
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned_tools.is_empty() {
        return Err(ApiError::bad_request("tools_allowed must not be empty"));
    }
    let grant = grant_bot_tools(
        scope,
        install.id,
        bot_id,
        cleaned_tools,
        principal.subject_id,
        Utc::now(),
    )
    .await
    .map_err(map_mcp_api_err)?;
    Ok(grant)
}

pub(super) async fn grant_connector_handler(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<GrantConnectorReq>,
) -> Result<(StatusCode, Json<ConnectorGrantRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let install = resolve_connector_install(&*scope, id).await?;
    let grant = create_connector_grant(
        &*scope,
        &gov,
        state.edition,
        &principal,
        &install,
        req.bot_id,
        req.tools_allowed,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(grant)))
}

pub(super) async fn revoke_connector_grant_handler(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path((id, grant_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let install = resolve_connector_install(&*scope, id).await?;
    let belongs = scope
        .connector_grants()
        .list_grants_for_install(install.id)
        .await?
        .into_iter()
        .any(|g| g.id == grant_id);
    if !belongs {
        return Err(ApiError::not_found("connector grant not found"));
    }
    let revoked = revoke_bot_grant(
        &*scope,
        install.id,
        grant_id,
        principal.subject_id,
        Utc::now(),
    )
    .await
    .map_err(map_mcp_api_err)?;
    if !revoked {
        return Err(ApiError::not_found(
            "connector grant not found or already revoked",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn grant_bot_connector_handler(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<BotGrantReq>,
) -> Result<(StatusCode, Json<ConnectorGrantRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let install = resolve_connector_install(&*scope, req.install_id).await?;
    let grant = create_connector_grant(
        &*scope,
        &gov,
        state.edition,
        &principal,
        &install,
        bot_id,
        req.tools_allowed,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(grant)))
}

/// Puts a file back as it was before one of the bot's recent writes.
pub(super) async fn undo_write_handler(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path((bot_id, undo_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    // One Undo for both kinds of write: a file in the bot's own workspace, or one in a folder the
    // person shared. The id says which; the one that does not know it answers "nothing to undo".
    let in_workspace = match gov.sandboxes.as_ref() {
        Some(manager) => manager.undo_write(bot_id, undo_id).await.is_ok(),
        None => false,
    };
    if !in_workspace {
        let lock = *gov.policy_lock.lock().await;
        gov.local_files
            .restore(&*scope, bot_id, undo_id, lock)
            .await
            .map_err(|e| {
                if e == "nothing to undo" {
                    ApiError::not_found(e)
                } else {
                    ApiError::new(StatusCode::CONFLICT, e)
                }
            })?;
    }
    append_audit(&*scope, &principal, "file.undo", &bot_id.to_string()).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn get_policy_lock(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<PolicyLockState>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let lock = *gov.policy_lock.lock().await;
    // The stored org-wide switches are the ones that count; memory starts empty after a restart.
    let raw_settings = {
        let mut settings = gov.surface_settings.lock().await;
        for rec in scope
            .extra_surfaces()
            .list_surface_enablements(Some(Uuid::nil()))
            .await?
        {
            if let Some(surface) = Surface::from_db_str(&rec.surface) {
                crate::extra_surfaces_api::apply_setting(&mut settings, surface, rec.enabled);
            }
        }
        *settings
    };
    let settings = LocalSurfaceSettings {
        local_pc_enabled: raw_settings.is_enabled(Surface::LocalPc, &lock),
        chrome_ext_enabled: raw_settings.is_enabled(Surface::ChromeExt, &lock),
        cloud_stt_enabled: raw_settings.is_enabled(Surface::CloudStt, &lock),
        windows_guest_enabled: raw_settings.is_enabled(Surface::WindowsGuest, &lock),
        macos_guest_enabled: raw_settings.is_enabled(Surface::MacosGuest, &lock),
        guest_gpu_enabled: raw_settings.is_enabled(Surface::GuestGpu, &lock),
    };
    Ok(Json(PolicyLockState { lock, settings }))
}
