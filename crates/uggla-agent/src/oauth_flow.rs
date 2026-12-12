//! One-click connector OAuth: the user supplies their own OAuth app (client id, optional
//! secret), the server builds a PKCE authorization URL, and the provider redirects back to
//! `/v1/oauth/callback`, where the code is exchanged and the tokens go into the vault.

use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uggla_core::SubjectId;
use uggla_mcp::{
    AuthKind, ConnectorEgressGuard, ConnectorManifest, OAuthAppRef, OAuthCallback,
    OAuthPendingAuth, build_authorization_url, exchange_authorization_code, store_oauth_tokens,
};
use uggla_store::ConnectorInstallState;
use uggla_vault::{DekScope, SecretBytes};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::api::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, append_audit, authenticate,
    derive_origin_pattern, map_mcp_api_err, resolve_connector_install,
};

/// Authorizations older than this are rejected at the callback.
const PENDING_TTL_MINUTES: i64 = 10;
const MAX_PENDING: usize = 64;

pub struct PendingOAuth {
    principal: AuthPrincipal,
    install_id: Uuid,
    client_id: String,
    client_secret: Option<Zeroizing<String>>,
    org_wide: bool,
    auth: OAuthPendingAuth,
}

#[derive(Deserialize)]
pub struct OAuthStartReq {
    /// Empty uses the server's bundled client for the provider, when one is set.
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Option<String>,
    /// Override of the callback URL; defaults to this server's `/v1/oauth/callback`.
    #[serde(default)]
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Serialize)]
pub struct OAuthStartResp {
    pub authorization_url: String,
    pub redirect_uri: String,
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/connectors/{id}/oauth/start", post(start))
        .route("/v1/oauth/callback", get(callback))
}

/// The provider an authorization URL belongs to, for picking a bundled client.
pub(crate) fn provider_of(authorization_url: &str) -> Option<&'static str> {
    let host = reqwest::Url::parse(authorization_url)
        .ok()?
        .host_str()?
        .to_ascii_lowercase();
    let is = |d: &str| host == d || host.ends_with(&format!(".{d}"));
    if is("google.com") {
        Some("google")
    } else if is("slack.com") {
        Some("slack")
    } else if is("github.com") {
        Some("github")
    } else if is("microsoftonline.com") || is("microsoft.com") {
        Some("microsoft")
    } else {
        None
    }
}

/// A bundled OAuth client from UGGLA_OAUTH_<PROVIDER>_CLIENT_ID (and _CLIENT_SECRET).
pub(crate) fn env_client(provider: &str) -> Option<(String, Option<String>)> {
    let key = provider.to_ascii_uppercase();
    let id = std::env::var(format!("UGGLA_OAUTH_{key}_CLIENT_ID"))
        .ok()
        .filter(|v| !v.trim().is_empty())?;
    let secret = std::env::var(format!("UGGLA_OAUTH_{key}_CLIENT_SECRET"))
        .ok()
        .filter(|v| !v.trim().is_empty());
    Some((id, secret))
}

fn default_redirect(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("127.0.0.1:8081");
    let local =
        host.starts_with("127.0.0.1") || host.starts_with("localhost") || host.starts_with("[::1]");
    let scheme = if local { "http" } else { "https" };
    format!("{scheme}://{host}/v1/oauth/callback")
}

async fn start(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<OAuthStartReq>,
) -> Result<Json<OAuthStartResp>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let install = resolve_connector_install(&*scope, id).await?;
    let listing = scope
        .connectors_catalog()
        .get_listing(install.listing_id)
        .await?
        .ok_or_else(|| ApiError::not_found("connector listing not found"))?;
    let manifest: ConnectorManifest = serde_json::from_value(listing.manifest.clone())
        .map_err(|e| ApiError::internal(format!("stored listing manifest invalid: {e}")))?;
    if manifest.auth.kind != AuthKind::Oauth2Pkce {
        return Err(ApiError::bad_request("connector does not use OAuth"));
    }
    let authorization_url = manifest
        .auth
        .authorization_url
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("manifest has no authorization_url"))?;
    let mut req = req;
    if req.client_id.trim().is_empty()
        && let Some((id, secret)) = provider_of(authorization_url).and_then(env_client)
    {
        req.client_id = id;
        if req
            .client_secret
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            req.client_secret = secret;
        }
    }
    let client_id = req.client_id.trim().to_string();
    if client_id.is_empty() {
        return Err(ApiError::bad_request(
            "client_id is required (no bundled client is set for this provider)",
        ));
    }
    let redirect = req
        .redirect_uri
        .clone()
        .unwrap_or_else(|| default_redirect(&headers));
    let (url, auth) = build_authorization_url(
        authorization_url,
        &client_id,
        &redirect,
        &manifest.auth.scopes,
        Utc::now(),
    )
    .map_err(map_mcp_api_err)?;

    let client_secret = req
        .client_secret
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(Zeroizing::new);
    let key = auth.state().to_string();
    {
        let mut pending = gov.oauth_pending.lock().await;
        let cutoff = Utc::now() - Duration::minutes(PENDING_TTL_MINUTES);
        pending.retain(|_, p| p.auth.created_at > cutoff);
        if pending.len() >= MAX_PENDING {
            return Err(ApiError::bad_request("too many pending authorizations"));
        }
        pending.insert(
            key,
            PendingOAuth {
                principal,
                install_id: install.id,
                client_id,
                client_secret,
                org_wide: req.scope.as_deref() != Some("subject"),
                auth,
            },
        );
    }
    Ok(Json(OAuthStartResp {
        authorization_url: url.to_string(),
        redirect_uri: redirect,
    }))
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>{title}</title>\
         <body style=\"font-family:system-ui;max-width:32rem;margin:4rem auto\">\
         <h1>{title}</h1><p>{body}</p><p>You can close this tab.</p>"
    );
    (status, Html(html)).into_response()
}

async fn callback(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let Some(key) = q.state else {
        return page(
            StatusCode::BAD_REQUEST,
            "Connection failed",
            "Missing state.",
        );
    };
    let pending = gov.oauth_pending.lock().await.remove(&key);
    let Some(pending) = pending else {
        return page(
            StatusCode::BAD_REQUEST,
            "Connection failed",
            "This authorization is unknown or already used.",
        );
    };
    if q.error.is_some() {
        return page(
            StatusCode::BAD_REQUEST,
            "Connection cancelled",
            "The provider did not grant access.",
        );
    }
    let Some(code) = q.code else {
        return page(
            StatusCode::BAD_REQUEST,
            "Connection failed",
            "Missing code.",
        );
    };
    match finish(&state, &gov, pending, code, key).await {
        Ok(()) => page(
            StatusCode::OK,
            "Connected",
            "The connector is now connected.",
        ),
        Err(_) => page(
            StatusCode::BAD_GATEWAY,
            "Connection failed",
            "The provider rejected the authorization. Check the client id and secret.",
        ),
    }
}

async fn finish(
    state: &ApiState,
    gov: &GovernanceHandles,
    pending: PendingOAuth,
    code: String,
    key: String,
) -> Result<(), ApiError> {
    let now: DateTime<Utc> = Utc::now();
    if now - pending.auth.created_at > Duration::minutes(PENDING_TTL_MINUTES) {
        return Err(ApiError::bad_request("authorization expired"));
    }
    let principal = pending.principal.clone();
    let scope = state.store.scope(principal.org_id).await?;
    let install = resolve_connector_install(&*scope, pending.install_id).await?;
    let listing = scope
        .connectors_catalog()
        .get_listing(install.listing_id)
        .await?
        .ok_or_else(|| ApiError::not_found("connector listing not found"))?;
    let manifest: ConnectorManifest = serde_json::from_value(listing.manifest.clone())
        .map_err(|e| ApiError::internal(format!("stored listing manifest invalid: {e}")))?;
    let token_url = manifest
        .auth
        .token_url
        .clone()
        .ok_or_else(|| ApiError::bad_request("manifest has no token_url"))?;
    let origin = derive_origin_pattern(&manifest);
    let actor: SubjectId = principal.subject_id;
    let key_scope = if pending.org_wide {
        DekScope::Org
    } else {
        DekScope::Subject(actor)
    };

    let secret_id = match &pending.client_secret {
        Some(secret) => {
            let meta = gov
                .vault
                .put_secret(
                    &*scope,
                    &format!("oauth-client:{}:{}", listing.connector_id, Uuid::new_v4()),
                    "oauth_client_secret",
                    &SecretBytes::from_vec(secret.as_bytes().to_vec()),
                    &origin,
                    key_scope,
                    actor,
                    now,
                )
                .await
                .map_err(|e| ApiError::internal(format!("vault: {e}")))?;
            Some(meta.id)
        }
        None => None,
    };

    let callback = OAuthCallback {
        code: Zeroizing::new(code),
        state: key,
        redirect_uri: pending.auth.redirect_uri.clone(),
    };
    let egress = ConnectorEgressGuard::from_manifest(&manifest);
    let bundle = exchange_authorization_code(
        &gov.vault,
        &*scope,
        &reqwest::Client::new(),
        &egress,
        &token_url,
        &pending.client_id,
        secret_id,
        &pending.auth,
        &callback,
        actor,
        now,
    )
    .await
    .map_err(map_mcp_api_err)?;
    let mut bundle = bundle;
    bundle.app = Some(OAuthAppRef {
        client_id: pending.client_id.clone(),
        client_secret_id: secret_id,
        org_wide: pending.org_wide,
    });

    store_oauth_tokens(
        &gov.vault,
        &*scope,
        install.id,
        &listing.connector_id,
        &origin,
        &bundle,
        key_scope,
        actor,
        now,
    )
    .await
    .map_err(map_mcp_api_err)?;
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
    Ok(())
}

#[cfg(test)]
mod provider_tests {
    #[test]
    fn providers_are_read_from_the_authorization_host() {
        assert_eq!(
            super::provider_of("https://accounts.google.com/o/oauth2/v2/auth"),
            Some("google")
        );
        assert_eq!(
            super::provider_of("https://slack.com/oauth/v2/authorize"),
            Some("slack")
        );
        assert_eq!(super::provider_of("https://evil-google.com/x"), None);
        assert_eq!(super::env_client("nonexistent-provider-x"), None);
    }
}
