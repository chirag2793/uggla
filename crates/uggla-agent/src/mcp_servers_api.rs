//! Adding MCP servers by URL (spec 015 US2): add one, or refresh it to accept changed tools.
//! Grants and removal use the ordinary connector routes. Local edition only.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Extension, Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uggla_core::{Edition, Surface, may_enable};
use uggla_mcp::custom::{self, CUSTOM_ID_PREFIX, CUSTOM_PUBLISHER};
use uggla_mcp::manifest::ManifestTool;
use uggla_mcp::{ConnectorManifest, McpError, OAuthTokenBundle, store_oauth_tokens};
use uggla_store::{
    ConnectorInstallRecord, ConnectorInstallState, ConnectorListingRecord, ConnectorReviewStatus,
    ConnectorTrust, ConnectorVisibility, OrgScope,
};
use uggla_vault::DekScope;
use uuid::Uuid;

use crate::api::{
    ApiError, ApiState, GovernanceHandles, append_audit, authenticate, map_mcp_api_err,
    seed_builtin_catalog_if_empty,
};
use crate::connector_dispatch::ConnectorDispatchContext;

const MAX_NAME_CHARS: usize = 40;
const MAX_SLUG_CHARS: usize = 12;
const LOGGED_ERROR_CHARS: usize = 300;

#[derive(Deserialize)]
struct AddServerReq {
    name: String,
    url: String,
    #[serde(default)]
    token: Option<String>,
}

#[derive(Serialize)]
struct ServerTool {
    name: String,
    description: String,
    /// The server says the tool only reads, so it runs without asking.
    read_only: bool,
}

#[derive(Serialize)]
struct ServerView {
    install_id: Uuid,
    listing_id: Uuid,
    connector_id: String,
    tools: Vec<ServerTool>,
    /// Tools added or changed by this refresh.
    changed: Vec<String>,
}

fn view(
    install_id: Uuid,
    listing: &ConnectorListingRecord,
    tools: &[ManifestTool],
    changed: Vec<String>,
) -> ServerView {
    ServerView {
        install_id,
        listing_id: listing.id,
        connector_id: listing.connector_id.clone(),
        tools: tools
            .iter()
            .map(|t| ServerTool {
                name: t.name.clone(),
                description: t.description.clone(),
                read_only: t.risk_class == "read",
            })
            .collect(),
        changed,
    }
}

fn dispatch(
    state: &ApiState,
    gov: &GovernanceHandles,
) -> Result<Arc<ConnectorDispatchContext>, ApiError> {
    if state.edition != Edition::Local {
        return Err(ApiError::forbidden(
            "adding your own server is available only when you host Uggla yourself",
        ));
    }
    gov.connector_dispatch
        .clone()
        .ok_or_else(|| ApiError::internal("connectors are not set up on this server"))
}

/// What to tell the person when the server cannot be used. The raw error can hold a whole
/// web page, so it goes to the log, shortened and without the token.
fn unreachable(detail: &str, token: Option<&str>) -> ApiError {
    let mut logged = match token {
        Some(token) => detail.replace(token, "[token]"),
        None => detail.to_string(),
    };
    logged = logged.chars().take(LOGGED_ERROR_CHARS).collect();
    tracing::warn!(error = %logged, "could not add or refresh an MCP server");
    ApiError::bad_request(if detail.contains("401") || detail.contains("403") {
        "the server refused the request; check the access token"
    } else if detail.contains("did not answer in time") {
        "the server did not answer in time"
    } else {
        "this URL did not answer as an MCP server; check the address (it often ends in /mcp)"
    })
}

fn server_error(err: McpError) -> ApiError {
    match err {
        McpError::EgressDenied(m) => ApiError::bad_request(format!(
            "this address is not allowed ({m}); use an https:// URL with a public address"
        )),
        McpError::Transport(m) => unreachable(&m, None),
        other => map_mcp_api_err(other),
    }
}

async fn tools_of(
    dispatch: &ConnectorDispatchContext,
    id: &str,
    url: &str,
    token: Option<&str>,
) -> Result<Vec<ManifestTool>, ApiError> {
    let egress = dispatch.server_egress(url).map_err(server_error)?;
    let tools = custom::discover(id, url, &egress, token)
        .await
        .map_err(|e| match e {
            McpError::Transport(m) => unreachable(&m, token),
            other => server_error(other),
        })?;
    if tools.is_empty() {
        return Err(ApiError::bad_request("the server offers no usable tools"));
    }
    Ok(tools)
}

fn listing_for(manifest: &ConnectorManifest) -> Result<ConnectorListingRecord, ApiError> {
    Ok(ConnectorListingRecord {
        id: Uuid::new_v4(),
        connector_id: manifest.connector.id.clone(),
        version: manifest.connector.version.clone(),
        manifest_digest: custom::digest(manifest).map_err(map_mcp_api_err)?,
        manifest: serde_json::to_value(manifest).map_err(|e| ApiError::internal(e.to_string()))?,
        publisher: CUSTOM_PUBLISHER.into(),
        signature: None,
        countersignature: None,
        review_status: ConnectorReviewStatus::Unreviewed,
        visibility: ConnectorVisibility::Org,
        created_at: Utc::now(),
    })
}

/// `custom-<name>-<random>`, short enough to leave room for tool names.
fn connector_id(name: &str) -> String {
    let slug: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(MAX_SLUG_CHARS)
        .collect::<String>()
        .to_ascii_lowercase();
    let random = Uuid::new_v4().simple().to_string();
    format!("{CUSTOM_ID_PREFIX}{slug}-{}", &random[..4])
}

async fn add_server(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<AddServerReq>,
) -> Result<(StatusCode, Json<ServerView>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let dispatch = dispatch(&state, &gov)?;
    let policy_lock = *gov.policy_lock.lock().await;
    if may_enable(&policy_lock, Surface::UnverifiedMarketplace).is_err() {
        return Err(ApiError::forbidden(
            "your organization allows only verified connectors",
        ));
    }
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return Err(ApiError::bad_request(
            "give the server a name of 1 to 40 characters",
        ));
    }
    let url = req.url.trim();
    let token = req
        .token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let id = connector_id(name);
    let tools = tools_of(&dispatch, &id, url, token).await?;

    // The built-in catalog is only filled while there are no listings at all.
    seed_builtin_catalog_if_empty(&*scope).await?;
    let manifest =
        custom::manifest(&id, name, url, 1, token.is_some(), tools).map_err(server_error)?;
    let listing = listing_for(&manifest)?;
    scope
        .connectors_catalog()
        .upsert_listing(listing.clone())
        .await?;
    let install = ConnectorInstallRecord {
        id: Uuid::new_v4(),
        org_id: principal.org_id,
        listing_id: listing.id,
        pinned_digest: listing.manifest_digest,
        trust: ConnectorTrust::Unverified,
        state: ConnectorInstallState::Installed,
        oauth_app_ref: None,
        token_secret_id: None,
        installed_by: principal.subject_id,
        created_at: Utc::now(),
    };
    scope.connector_installs().install(install.clone()).await?;
    if let Some(token) = token {
        let bundle = OAuthTokenBundle {
            access_token: token.to_string(),
            refresh_token: None,
            expires_at: None,
            scope: Vec::new(),
            app: None,
        };
        store_oauth_tokens(
            &gov.vault,
            &*scope,
            install.id,
            &listing.connector_id,
            url,
            &bundle,
            DekScope::Org,
            principal.subject_id,
            Utc::now(),
        )
        .await
        .map_err(map_mcp_api_err)?;
    }
    append_audit(
        &*scope,
        &principal,
        "mcp.server.add",
        &install.id.to_string(),
    )
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(view(install.id, &listing, &manifest.tool, Vec::new())),
    ))
}

async fn pinned(
    scope: &dyn OrgScope,
    install_id: Uuid,
) -> Result<
    (
        ConnectorInstallRecord,
        ConnectorListingRecord,
        ConnectorManifest,
    ),
    ApiError,
> {
    let not_found = || ApiError::not_found("server not found");
    let install = scope
        .connector_installs()
        .get_install(install_id)
        .await?
        .filter(|i| i.state != ConnectorInstallState::Disabled)
        .ok_or_else(not_found)?;
    let listing = scope
        .connectors_catalog()
        .get_listing(install.listing_id)
        .await?
        .filter(custom::is_owner_added)
        .ok_or_else(not_found)?;
    let manifest = serde_json::from_value(listing.manifest.clone())
        .map_err(|e| ApiError::internal(format!("stored server is invalid: {e}")))?;
    Ok((install, listing, manifest))
}

/// Reads the tool list again and accepts it.
async fn refresh_server(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(install_id): Path<Uuid>,
) -> Result<Json<ServerView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let dispatch = dispatch(&state, &gov)?;
    let (install, listing, old) = pinned(&*scope, install_id).await?;
    let url = old
        .transport
        .endpoint
        .clone()
        .ok_or_else(|| ApiError::internal("stored server has no URL"))?;
    let token = match install.token_secret_id {
        Some(_) => Some(
            uggla_mcp::load_oauth_tokens(
                &gov.vault,
                &*scope,
                &install,
                principal.subject_id,
                Utc::now(),
            )
            .await
            .map_err(map_mcp_api_err)?
            .access_token
            .clone(),
        ),
        None => None,
    };
    let tools = tools_of(&dispatch, &listing.connector_id, &url, token.as_deref()).await?;
    let changed: Vec<String> = tools
        .iter()
        .filter(|t| old.find_tool(&t.name) != Some(t))
        .map(|t| t.name.clone())
        .collect();
    if changed.is_empty() && tools.len() == old.tool.len() {
        return Ok(Json(view(install.id, &listing, &tools, changed)));
    }

    let version = listing
        .version
        .split('.')
        .next()
        .and_then(|major| major.parse::<u64>().ok())
        .unwrap_or(1);
    let manifest = custom::manifest(
        &listing.connector_id,
        &old.connector.name,
        &url,
        version + 1,
        token.is_some(),
        tools,
    )
    .map_err(server_error)?;
    let next = listing_for(&manifest)?;
    scope
        .connectors_catalog()
        .upsert_listing(next.clone())
        .await?;
    scope
        .connector_installs()
        .update_pinned_listing(
            install.id,
            next.id,
            next.manifest_digest,
            ConnectorTrust::Unverified,
        )
        .await?;
    append_audit(
        &*scope,
        &principal,
        "mcp.server.refresh",
        &install.id.to_string(),
    )
    .await?;
    Ok(Json(view(install.id, &next, &manifest.tool, changed)))
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/mcp-servers", post(add_server))
        .route("/v1/mcp-servers/{id}/refresh", post(refresh_server))
}

pub(crate) fn openapi_paths() -> Value {
    json!({
        "/v1/mcp-servers": {
            "post": {"summary": "Add an MCP server by URL and pin its tools"}
        },
        "/v1/mcp-servers/{id}/refresh": {
            "post": {"summary": "Read a server's tools again and accept changes"}
        }
    })
}
