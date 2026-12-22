use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde_json::json;
use tokio::sync::{Mutex, broadcast};
use tokio_util::sync::CancellationToken;
use uggla_approvals::decision::ApprovalSigner;
use uggla_core::{ActorId, Edition, EnterprisePolicyLock, LocalSurfaceSettings, OrgId, SandboxId};
use uggla_llm::fallback::StoredFallbackChain;
use uggla_llm::{LlmProvider, PriceTable, ProviderKind};
use uggla_mcp::{ConnectorRateLimiter, RateLimitConfig, SignedManifestEnvelope};
use uggla_store::{RunState, Store, TrustRootRecord};
use uggla_vault::{LocalKeySource, LocalKeychainBackend, TombstoneStore, VaultService};
use uuid::Uuid;

use crate::agent_loop::ToolExecutor;
use crate::automation::Automation;
use crate::connector_dispatch::ConnectorDispatchContext;
use crate::context::AgentEvent;
use crate::lease::{ControlLeaseService, DEFAULT_LEASE_TTL_SECS};
use crate::sandbox::SandboxManager;
use crate::tasks;
use crate::ws::{WsClientFrame, WsHub, WsServerFrame, parse_ws_client_frame};

mod approvals;
mod auth;
mod boot;
mod bots;
mod connectors;
mod error;
mod models;
mod run_execution;
mod runs;
mod sandbox_stream;
mod sessions;
mod usage;
mod vault;

pub use approvals::{ApprovalView, DecideApprovalReq};
use approvals::{decide_approval, get_approval, get_approval_preview, list_approvals};
pub use auth::{AuthPrincipal, AuthVerifier, StaticTokenVerifier, verifier_from_env};
use auth::{WithInternalToken, authenticate_ws};
pub(crate) use auth::{append_audit, authenticate, owner_subject, token_org_id};
pub(crate) use boot::FailClosedProvider;
#[cfg(test)]
pub(crate) use boot::NoopToolExecutor;
use boot::recover_runs;
pub use boot::{bind_addr, build_default_server_router, build_runtime_router, run_worker};
pub(crate) use bots::create_bot_for;
pub use bots::{CreateBotReq, UpdateBotReq};
use bots::{create_bot, delete_bot, get_bot, list_bots, patch_bot};
pub use connectors::{
    BotGrantReq, ConnectConnectorReq, ConnectorListingView, GrantConnectorReq, PolicyLockState,
};
use connectors::{
    connect_connector_handler, get_policy_lock, grant_bot_connector_handler,
    grant_connector_handler, install_connector_handler, list_connectors,
    revoke_connector_grant_handler, revoke_connector_handler, undo_write_handler,
};
pub(crate) use connectors::{
    derive_origin_pattern, map_mcp_api_err, resolve_connector_install,
    seed_builtin_catalog_if_empty,
};
pub(crate) use error::ApiError;
use models::list_models_handler;
pub use models::{ModelCache, ModelsView};
use run_execution::mark_run_failed;
pub(crate) use run_execution::{
    RUN_LEASE_SECS, bot_system_prompt, keep_lease, role_note, run_model, spawn_run_boxed,
    spawn_run_execution,
};
pub(crate) use runs::stop_run;
pub use runs::{PostMessageReq, PostMessageResp};
use runs::{cancel_run, get_run, pause_run, post_message, resume_run, start_session_run};
pub use sandbox_stream::AcquireLeaseReq;
use sandbox_stream::{
    acquire_lease, publish_lease_state, release_lease, sandbox_stream_upgrade,
    sandbox_terminal_upgrade,
};
pub use sessions::{CreateSessionReq, MessageView};
use sessions::{create_session, delete_session, list_messages, list_sessions};
use usage::{get_usage_limits, list_budgets, list_usage, set_usage_fallback, upsert_budget};
pub use vault::{GrantSecretReq, PutSecretReq};
use vault::{
    grant_secret, list_secrets, map_vault_err, put_secret, request_erasure, revoke_secret_grant,
};

#[derive(Clone)]
pub struct ApiState {
    pub store: Arc<dyn Store>,
    pub edition: Edition,
    pub provider: Arc<dyn LlmProvider>,
    pub tools: Arc<dyn ToolExecutor>,
    pub default_provider_kind: ProviderKind,
    pub price_table: PriceTable,
    pub auth: Arc<dyn AuthVerifier>,
    pub allowed_origins: Vec<String>,
    pub ws_hub: Arc<WsHub>,
    pub run_cancels: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

pub struct GovernanceHandles {
    pub signer: Arc<ApprovalSigner>,
    pub vault: Arc<VaultService>,
    /// Only tests can turn policy off, so production builds do not have this switch at all.
    #[cfg(any(test, feature = "test-util"))]
    enforce_policy: bool,
    pub active_run_workers: Arc<AtomicUsize>,
    pub run_models: Arc<Mutex<HashMap<Uuid, String>>>,
    /// Per running execution: cancelling it abandons the execution without touching the run,
    /// so it can be restarted from its last checkpoint (spec 017, a stuck run).
    pub run_abandons: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    /// Identifies this process as the holder of run leases.
    pub worker_id: String,
    pub fallback_chains: Arc<Mutex<HashMap<OrgId, StoredFallbackChain>>>,
    pub tombstone_store: Option<Arc<dyn TombstoneStore>>,
    pub policy_lock: Arc<Mutex<EnterprisePolicyLock>>,
    pub surface_settings: Arc<Mutex<LocalSurfaceSettings>>,
    pub trust_roots: Arc<Mutex<Vec<TrustRootRecord>>>,
    pub connector_rate_limiter: Arc<ConnectorRateLimiter>,
    pub manifest_envelopes: Arc<Mutex<HashMap<Uuid, SignedManifestEnvelope>>>,
    pub connector_dispatch: Option<Arc<ConnectorDispatchContext>>,
    pub sandboxes: Option<Arc<SandboxManager>>,
    /// The model provider and key set from the web app (local edition).
    pub model_settings: Option<Arc<crate::model_settings::ModelSettings>>,
    /// Receipt and webhook keys, and the memory index.
    pub automation: Arc<Automation>,
    /// In-flight one-click OAuth authorizations, keyed by the `state` parameter.
    pub oauth_pending: Arc<Mutex<HashMap<String, crate::oauth_flow::PendingOAuth>>>,
    /// The provider's model list and when it was read, so the picker does not hit the provider
    /// on every page load.
    pub model_cache: Arc<Mutex<ModelCache>>,
    /// Folders on the person's computer shared with bots (spec 011). One for the server, so a
    /// revoke stops every call in flight.
    pub local_files: Arc<crate::local_files::LocalFiles>,
    /// Tells the person when a newer release exists. Off unless turned on.
    pub updates: Arc<crate::update_check::UpdateChecker>,
    /// Pluggable ACP harnesses (Antigravity, Claude Code, etc.) and session pool.
    pub harnesses: Arc<crate::harness::HarnessManager>,
}

impl GovernanceHandles {
    /// Handles that may leave policy and approvals off. Tests only.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn new(enforce_policy: bool) -> Self {
        Self {
            enforce_policy,
            ..Self::enforced()
        }
    }

    /// Handles with policy and approvals on: the only kind a production build can make.
    #[must_use]
    pub fn enforced() -> Self {
        let mut raw_kek = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw_kek);
        let backend = Arc::new(
            LocalKeychainBackend::new(LocalKeySource::RawKek(zeroize::Zeroizing::new(raw_kek)))
                .expect("raw kek init"),
        );
        Self {
            signer: Arc::new(ApprovalSigner::generate()),
            vault: Arc::new(VaultService::new(backend, "local://runtime-kek")),
            #[cfg(any(test, feature = "test-util"))]
            enforce_policy: true,
            active_run_workers: Arc::new(AtomicUsize::new(0)),
            run_models: Arc::new(Mutex::new(HashMap::new())),
            run_abandons: Arc::new(Mutex::new(HashMap::new())),
            worker_id: format!("api-{}", Uuid::new_v4()),
            fallback_chains: Arc::new(Mutex::new(HashMap::new())),
            tombstone_store: None,
            policy_lock: Arc::new(Mutex::new(EnterprisePolicyLock::default())),
            surface_settings: Arc::new(Mutex::new(LocalSurfaceSettings::default())),
            trust_roots: Arc::new(Mutex::new(Vec::new())),
            connector_rate_limiter: Arc::new(ConnectorRateLimiter::new(RateLimitConfig::default())),
            manifest_envelopes: Arc::new(Mutex::new(HashMap::new())),
            connector_dispatch: None,
            sandboxes: None,
            model_settings: None,
            automation: Arc::new(Automation::ephemeral()),
            oauth_pending: Arc::new(Mutex::new(HashMap::new())),
            model_cache: Arc::new(Mutex::new(None)),
            local_files: Arc::new(crate::local_files::LocalFiles::new()),
            updates: Arc::new(crate::update_check::UpdateChecker::disabled()),
            harnesses: crate::harness::HarnessManager::with_defaults(),
        }
    }

    /// Whether policy, approvals and budgets apply. Always true in production builds.
    #[must_use]
    pub fn enforces_policy(&self) -> bool {
        #[cfg(any(test, feature = "test-util"))]
        {
            self.enforce_policy
        }
        #[cfg(not(any(test, feature = "test-util")))]
        {
            true
        }
    }

    #[must_use]
    pub fn with_update_checker(mut self, checker: crate::update_check::UpdateChecker) -> Self {
        self.updates = Arc::new(checker);
        self
    }

    #[must_use]
    pub fn with_vault(mut self, vault: Arc<VaultService>) -> Self {
        self.vault = vault;
        self
    }

    #[must_use]
    pub fn with_tombstone_store(mut self, store: Arc<dyn TombstoneStore>) -> Self {
        self.tombstone_store = Some(store);
        self
    }

    #[must_use]
    pub fn with_sandboxes(mut self, sandboxes: Arc<SandboxManager>) -> Self {
        self.sandboxes = Some(sandboxes);
        self
    }

    #[must_use]
    pub fn with_policy_lock(self, lock: EnterprisePolicyLock) -> Self {
        Self {
            policy_lock: Arc::new(Mutex::new(lock)),
            ..self
        }
    }

    #[must_use]
    pub fn with_surface_settings(self, settings: LocalSurfaceSettings) -> Self {
        Self {
            surface_settings: Arc::new(Mutex::new(settings)),
            ..self
        }
    }

    #[must_use]
    pub fn with_trust_roots(self, roots: Vec<TrustRootRecord>) -> Self {
        Self {
            trust_roots: Arc::new(Mutex::new(roots)),
            ..self
        }
    }

    #[must_use]
    pub fn with_connector_rate_limiter(mut self, limiter: Arc<ConnectorRateLimiter>) -> Self {
        self.connector_rate_limiter = limiter;
        self
    }

    #[must_use]
    pub fn with_manifest_envelopes(self, envelopes: HashMap<Uuid, SignedManifestEnvelope>) -> Self {
        Self {
            manifest_envelopes: Arc::new(Mutex::new(envelopes)),
            ..self
        }
    }

    #[must_use]
    pub fn with_connector_dispatch(mut self, dispatch: Arc<ConnectorDispatchContext>) -> Self {
        self.connector_dispatch = Some(dispatch);
        self
    }

    #[must_use]
    pub fn active_workers(&self) -> usize {
        self.active_run_workers.load(Ordering::SeqCst)
    }
}

#[must_use]
pub fn openapi_spec() -> serde_json::Value {
    let mut spec = json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Uggla Control API",
            "version": "0.2.0"
        },
        "components": {
            "securitySchemes": {
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer"
                }
            }
        },
        "security": [{"bearerAuth": []}],
        "paths": {
            "/healthz": {"get": {"summary": "Liveness and store readiness"}},
            "/v1/openapi.json": {"get": {"summary": "OpenAPI 3.1 document"}},
            "/v1/bots": {
                "get": {"summary": "List active bots"},
                "post": {"summary": "Create bot (no default model assumed)"}
            },
            "/v1/bots/{id}": {
                "get": {"summary": "Get bot"},
                "patch": {"summary": "Update bot"},
                "delete": {"summary": "Soft-delete bot (Deleting state)"}
            },
            "/v1/bots/{id}/sessions": {
                "post": {"summary": "Create session for bot"}
            },
            "/v1/sessions/{id}": {
                "delete": {"summary": "Delete a conversation; its receipts and audit entries stay"}
            },
            "/v1/sessions/{id}/messages": {
                "get": {"summary": "Paginated session transcript"},
                "post": {"summary": "Append user message and start agent run"}
            },
            "/v1/runs/{id}": {
                "get": {"summary": "Get run state"}
            },
            "/v1/runs/{id}/cancel": {
                "post": {"summary": "Cancel active run"}
            },
            "/v1/usage": {
                "get": {"summary": "List org usage records with provenance figure_kind"}
            },
            "/v1/approvals": {
                "get": {"summary": "List pending approvals for org"}
            },
            "/v1/approvals/{id}": {
                "get": {"summary": "Get approval details"}
            },
            "/v1/approvals/{id}/decide": {
                "post": {"summary": "Submit signed approval or denial decision"}
            },
            "/v1/secrets": {
                "get": {"summary": "List secret handles/metadata only (never values)"},
                "post": {"summary": "Store sealed secret; returns handle metadata only"}
            },
            "/v1/secrets/{id}/grants": {
                "post": {"summary": "Grant a secret handle to a bot"}
            },
            "/v1/secrets/{id}/grants/{grant_id}": {
                "delete": {"summary": "Revoke a bot secret grant"}
            },
            "/v1/budgets": {
                "get": {"summary": "List configured budgets"},
                "post": {"summary": "Create or update a budget cap"}
            },
            "/v1/usage/limits": {
                "get": {"summary": "Get budget caps, spend, provenance labels, and fallback status"}
            },
            "/v1/usage/limits/fallback": {
                "put": {"summary": "Configure user-approved provider fallback chain"}
            },
            "/v1/erasure": {
                "post": {"summary": "Execute synchronous O(1) GDPR Art. 17 shredding + tombstone write"}
            },
            "/v1/sandboxes/{id}/lease": {
                "post": {"summary": "Acquire exclusive ControlLease"},
                "delete": {"summary": "Release held ControlLease"}
            },
            "/v1/sandboxes/{id}/stream": {
                "get": {"summary": "Authenticated sandbox stream WS (view-only or lease control)"}
            },
            "/v1/sandboxes/{id}/terminal": {
                "get": {"summary": "Authenticated sandbox terminal WS (typing requires ControlLease)"}
            },
            "/v1/connectors": {
                "get": {"summary": "List connector catalog entries, install states, permissions, and grants"}
            },
            "/v1/connectors/{id}/install": {
                "post": {"summary": "Install a connector listing with digest pinning and policy lock enforcement"}
            },
            "/v1/connectors/{id}/connect": {
                "post": {"summary": "Store OAuth/API-key credentials in Vault and connect installed connector"}
            },
            "/v1/connectors/{id}/revoke": {
                "post": {"summary": "Disable connector install and revoke active bot grants"}
            },
            "/v1/connectors/{id}/grants": {
                "post": {"summary": "Grant a connector install to a bot"}
            },
            "/v1/connectors/{id}/grants/{grant_id}": {
                "delete": {"summary": "Revoke a bot connector grant"}
            },
            "/v1/bots/{id}/grants": {
                "post": {"summary": "Grant connector tools to a specific bot"}
            },
            "/v1/policy/lock": {
                "get": {"summary": "Get EnterprisePolicyLock and LocalSurfaceSettings"}
            },
            "/v1/ws": {
                "get": {"summary": "Authenticated WebSocket stream with monotonic replay"}
            }
        }
    });
    if let (Some(paths), serde_json::Value::Object(more)) = (
        spec["paths"].as_object_mut(),
        crate::automation::api::openapi_paths(),
    ) {
        paths.extend(more);
    }
    if let (Some(paths), serde_json::Value::Object(more)) =
        (spec["paths"].as_object_mut(), tasks::openapi_paths())
    {
        paths.extend(more);
    }
    if let (Some(paths), serde_json::Value::Object(more)) = (
        spec["paths"].as_object_mut(),
        crate::computer_api::openapi_paths(),
    ) {
        paths.extend(more);
    }
    if let (Some(paths), serde_json::Value::Object(more)) = (
        spec["paths"].as_object_mut(),
        crate::loops::routes::openapi_paths(),
    ) {
        paths.extend(more);
    }
    if let (Some(paths), serde_json::Value::Object(more)) = (
        spec["paths"].as_object_mut(),
        crate::groups::openapi_paths(),
    ) {
        paths.extend(more);
    }
    if let (Some(paths), serde_json::Value::Object(more)) = (
        spec["paths"].as_object_mut(),
        crate::mcp_servers_api::openapi_paths(),
    ) {
        paths.extend(more);
    }
    spec
}

/// The API with policy and approvals off. Tests only.
#[cfg(any(test, feature = "test-util"))]
pub fn build_api_router(state: ApiState) -> Router {
    build_api_router_with_gov(state, Arc::new(GovernanceHandles::new(false)))
}

pub fn build_governed_api_router(state: ApiState, gov: Arc<GovernanceHandles>) -> Router {
    build_api_router_with_gov(state, gov)
}

fn build_api_router_with_gov(state: ApiState, gov: Arc<GovernanceHandles>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/openapi.json", get(get_openapi))
        .route("/v1/bots", get(list_bots).post(create_bot))
        .route(
            "/v1/bots/{id}",
            get(get_bot).patch(patch_bot).delete(delete_bot),
        )
        .route(
            "/v1/bots/{id}/sessions",
            get(list_sessions).post(create_session),
        )
        .route("/v1/sessions/{id}", delete(delete_session))
        .route(
            "/v1/sessions/{id}/messages",
            get(list_messages).post(post_message),
        )
        .route("/v1/runs/{id}", get(get_run))
        .route("/v1/runs/{id}/cancel", post(cancel_run))
        .route("/v1/runs/{id}/pause", post(pause_run))
        .route("/v1/runs/{id}/resume", post(resume_run))
        .route(
            "/v1/runs/{id}/progress",
            get(crate::long_running::get_run_progress),
        )
        .route(
            "/v1/runs/{id}/restart",
            post(crate::long_running::restart_run),
        )
        .route(
            "/v1/bots/{id}/forecast",
            get(crate::long_running::bot_forecast),
        )
        .route(
            "/v1/sessions/{id}/memory",
            get(crate::session_memory::get_memory),
        )
        .route(
            "/v1/sessions/{id}/summary",
            axum::routing::put(crate::session_memory::put_summary),
        )
        .route(
            "/v1/sessions/{id}/notes",
            axum::routing::put(crate::session_memory::put_notes),
        )
        .route(
            "/v1/sessions/{id}/branch",
            post(crate::session_memory::branch_session),
        )
        .route(
            "/v1/sessions/{id}/handover",
            post(crate::session_memory::handover_session),
        )
        .route(
            "/v1/sessions/{id}/export",
            get(crate::session_memory::export_session),
        )
        .route(
            "/v1/sessions/{id}/timeline",
            get(crate::session_memory::timeline),
        )
        .route("/v1/search", get(crate::session_memory::search))
        .route("/v1/usage", get(list_usage))
        .route("/v1/budgets", get(list_budgets).post(upsert_budget))
        .route("/v1/usage/limits", get(get_usage_limits))
        .route("/v1/usage/limits/fallback", put(set_usage_fallback))
        .route("/v1/erasure", post(request_erasure))
        .route(
            "/v1/runs/{id}/help",
            get(crate::computer_api::list_run_help),
        )
        .route(
            "/v1/runs/{id}/help/resolve",
            post(crate::computer_api::resolve_run_help),
        )
        .route(
            "/v1/bots/{id}/files",
            get(crate::computer_api::list_bot_files).post(crate::computer_api::upload_bot_file),
        )
        .route(
            "/v1/bots/{id}/files/{file_id}",
            get(crate::computer_api::download_bot_file),
        )
        .route(
            "/v1/bots/{id}/profile",
            delete(crate::computer_api::clear_bot_profile),
        )
        .route(
            "/v1/bots/{id}/egress",
            get(crate::computer_api::list_bot_egress_rules)
                .put(crate::computer_api::upsert_bot_egress_rule),
        )
        .route(
            "/v1/settings/model",
            get(crate::model_settings::get_model_settings)
                .put(crate::model_settings::put_model_settings)
                .delete(crate::model_settings::delete_model_settings),
        )
        .route(
            "/v1/settings/model/residency-waiver",
            put(crate::model_settings::put_residency_waiver)
                .delete(crate::model_settings::delete_residency_waiver),
        )
        .route(
            "/v1/settings/harnesses",
            get(crate::harness::list_harnesses),
        )
        .route(
            "/v1/settings/harnesses/select",
            post(crate::harness::select_harness),
        )
        .route(
            "/v1/settings/harnesses/active",
            get(crate::harness::get_active_harness).delete(crate::harness::clear_active_harness),
        )
        // Antigravity's tool calls, open only to a harness turn's own bearer token.
        .route("/v1/harness/mcp", post(crate::harness::mcp_http::handle))
        .route(
            "/v1/settings/harnesses/{id}/login",
            post(crate::harness::login_harness),
        )
        .route(
            "/v1/settings/harnesses/{id}/prewarm",
            post(crate::harness::prewarm_harness),
        )
        .route(
            "/v1/bots/{id}/computer",
            get(crate::computer_api::computer_status).post(crate::computer_api::wake_computer),
        )
        .route(
            "/v1/bots/{id}/local-browser",
            get(crate::computer_api::local_browser_status)
                .post(crate::computer_api::enable_local_browser)
                .delete(crate::computer_api::revoke_local_browser),
        )
        .route(
            "/v1/bots/{id}/local-browser/focus",
            post(crate::computer_api::focus_local_browser),
        )
        .route(
            "/v1/bots/{id}/egress/{suffix}",
            delete(crate::computer_api::delete_bot_egress_rule),
        )
        .route("/v1/approvals", get(list_approvals))
        .route("/v1/approvals/{id}", get(get_approval))
        .route("/v1/approvals/{id}/decide", post(decide_approval))
        .route("/v1/secrets", get(list_secrets).post(put_secret))
        .route("/v1/secrets/{id}/grants", post(grant_secret))
        .route(
            "/v1/secrets/{id}/grants/{grant_id}",
            delete(revoke_secret_grant),
        )
        .route(
            "/v1/sandboxes/{id}/lease",
            post(acquire_lease).delete(release_lease),
        )
        .route("/v1/sandboxes/{id}/stream", get(sandbox_stream_upgrade))
        .route("/v1/sandboxes/{id}/terminal", get(sandbox_terminal_upgrade))
        .route("/v1/connectors", get(list_connectors))
        .route(
            "/v1/connectors/{id}/install",
            post(install_connector_handler),
        )
        .route(
            "/v1/connectors/{id}/connect",
            post(connect_connector_handler),
        )
        .route("/v1/connectors/{id}/revoke", post(revoke_connector_handler))
        .route("/v1/connectors/{id}/grants", post(grant_connector_handler))
        .route(
            "/v1/connectors/{id}/grants/{grant_id}",
            delete(revoke_connector_grant_handler),
        )
        .route("/v1/bots/{id}/grants", post(grant_bot_connector_handler))
        .route("/v1/models", get(list_models_handler))
        .route("/v1/bots/{id}/undo/{undo_id}", post(undo_write_handler))
        .route("/v1/policy/lock", get(get_policy_lock))
        .route("/v1/updates", get(get_updates))
        .route("/v1/approvals/{id}/preview", get(get_approval_preview))
        .route("/v1/ws", get(ws_upgrade))
        .merge(crate::automation::api::routes())
        .merge(tasks::routes())
        .merge(crate::pages::routes())
        .merge(crate::artifacts::routes())
        .merge(crate::oauth_flow::routes())
        .merge(crate::extra_surfaces_api::routes())
        .merge(crate::loops::routes::routes())
        .merge(crate::groups::routes())
        .merge(crate::mcp_servers_api::routes())
        .merge(crate::automation::coworker::routes())
        .layer(Extension(gov))
        .with_state(state)
}

/// Whether a newer release exists. Informs only; see [`crate::update_check`].
async fn get_updates(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<crate::update_check::UpdateStatus>, ApiError> {
    authenticate(&state, &headers).await?;
    Ok(Json(gov.updates.status().await))
}

async fn healthz(State(state): State<ApiState>) -> (StatusCode, Json<serde_json::Value>) {
    let version = env!("CARGO_PKG_VERSION");
    match state.store.health().await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "status": "ok", "edition": state.edition, "version": version })),
        ),
        Err(err) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "unhealthy", "error": err.to_string(), "version": version })),
        ),
    }
}

async fn get_openapi() -> Json<serde_json::Value> {
    Json(openapi_spec())
}

fn origin_allowed(origin_hdr: Option<&HeaderValue>, allowed: &[String]) -> bool {
    let Some(val) = origin_hdr.and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let normalized = val.trim().trim_end_matches('/');
    allowed.iter().any(|a| {
        a.trim()
            .trim_end_matches('/')
            .eq_ignore_ascii_case(normalized)
    })
}

async fn ws_upgrade(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let principal = authenticate_ws(&state, &headers).await?;
    Ok(ws.on_upgrade(move |socket| handle_ws_socket(state, gov, principal, socket)))
}

async fn send_ws_frame(
    sender: &mut futures_util::stream::SplitSink<WebSocket, AxumWsMsg>,
    frame: &WsServerFrame,
) -> bool {
    let Ok(json) = serde_json::to_string(frame) else {
        return false;
    };
    sender.send(AxumWsMsg::Text(json.into())).await.is_ok()
}

async fn send_ws_error(
    sender: &mut futures_util::stream::SplitSink<WebSocket, AxumWsMsg>,
    session_id: Uuid,
    run_id: Uuid,
    message: impl Into<String>,
) -> bool {
    let frame = WsServerFrame {
        event_seq: 0,
        session_id,
        event: AgentEvent::Error {
            run_id,
            message: message.into(),
        },
    };
    send_ws_frame(sender, &frame).await
}

async fn handle_ws_socket(
    state: ApiState,
    gov: Arc<GovernanceHandles>,
    principal: AuthPrincipal,
    socket: WebSocket,
) {
    let Ok(scope) = state.store.scope(principal.org_id).await else {
        return;
    };
    let (mut sender, mut receiver) = socket.split();
    let mut sub_rx: Option<broadcast::Receiver<WsServerFrame>> = None;
    let mut current_session = Uuid::nil();
    let mut last_replayed_seq = 0u64;

    loop {
        tokio::select! {
            inbound = receiver.next() => {
                match inbound {
                    Some(Ok(AxumWsMsg::Text(txt))) => {
                        match parse_ws_client_frame(&txt) {
                            Ok(WsClientFrame::Subscribe { session_id, last_seq }) => {
                                match scope.sessions().get(session_id).await {
                                    Ok(Some(_)) => {
                                        current_session = session_id;
                                        let rx = state.ws_hub.subscribe(session_id).await;
                                        let missed = state.ws_hub.replay_since(session_id, last_seq).await;
                                        last_replayed_seq = missed.last().map_or(last_seq, |f| f.event_seq);
                                        for frame in missed {
                                            if !send_ws_frame(&mut sender, &frame).await {
                                                return;
                                            }
                                        }
                                        sub_rx = Some(rx);
                                    }
                                    _ => {
                                        if !send_ws_error(&mut sender, session_id, Uuid::nil(), "session not found").await {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(WsClientFrame::Message { session_id, content }) => {
                                let Ok(Some(session)) = scope.sessions().get(session_id).await else {
                                    if !send_ws_error(&mut sender, session_id, Uuid::nil(), "session not found").await {
                                        return;
                                    }
                                    continue;
                                };
                                let model_opt = match scope.bots().get(session.bot_id).await {
                                    Ok(Some(b)) => b.config.get("model").and_then(|v| v.as_str()).map(ToOwned::to_owned),
                                    _ => None,
                                };
                                match model_opt {
                                    Some(model) => {
                                        if let Err(err) = start_session_run(&state, &gov, &*scope, &principal, &session, &content, &model, None).await
                                            && !send_ws_error(&mut sender, session_id, Uuid::nil(), err.message).await
                                        {
                                            return;
                                        }
                                    }
                                    None => {
                                        if !send_ws_error(&mut sender, session_id, Uuid::nil(), "bot model not configured").await {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(WsClientFrame::Cancel { run_id }) => {
                                if let Some(tok) = state.run_cancels.lock().await.get(&run_id) {
                                    tok.cancel();
                                }
                                if let Ok(Some(run)) = scope.runs().get(run_id).await {
                                    let _ = scope.runs().update_state(run_id, RunState::Cancelled, run.tainted, Some(Utc::now())).await;
                                    let _ = state.ws_hub.publish(run.session_id, AgentEvent::RunState {
                                        run_id,
                                        state: RunState::Cancelled,
                                        reason: Some("cancelled_via_ws".into()),
                                    }).await;
                                }
                            }
                            Ok(WsClientFrame::LeaseAcquire { sandbox_id }) => {
                                match ControlLeaseService::acquire(
                                    &*scope,
                                    SandboxId(sandbox_id),
                                    principal.subject_id,
                                    ActorId(principal.subject_id.0),
                                    Utc::now(),
                                    DEFAULT_LEASE_TTL_SECS,
                                ).await {
                                    Ok(lease) => publish_lease_state(&state, &*scope, sandbox_id, Some(&lease)).await,
                                    Err(err) => {
                                        if !send_ws_error(&mut sender, current_session, Uuid::nil(), err.to_string()).await {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(WsClientFrame::LeaseRelease { sandbox_id, lease_id }) => {
                                match ControlLeaseService::release(
                                    &*scope,
                                    lease_id,
                                    SandboxId(sandbox_id),
                                    principal.subject_id,
                                    ActorId(principal.subject_id.0),
                                    "ws_release",
                                    Utc::now(),
                                ).await {
                                    Ok(true) => publish_lease_state(&state, &*scope, sandbox_id, None).await,
                                    Ok(false) => {
                                        if !send_ws_error(&mut sender, current_session, Uuid::nil(), "lease not held by caller").await {
                                            return;
                                        }
                                    }
                                    Err(err) => {
                                        if !send_ws_error(&mut sender, current_session, Uuid::nil(), err.to_string()).await {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(WsClientFrame::Input { sandbox_id, .. }) => {
                                let holder_ok = matches!(
                                    scope.leases().active_for_sandbox(SandboxId(sandbox_id), Utc::now()).await,
                                    Ok(Some(lease)) if lease.holder_subject == principal.subject_id
                                );
                                if !holder_ok
                                    && !send_ws_error(&mut sender, current_session, Uuid::nil(), "control lease required for sandbox input").await
                                {
                                    return;
                                }
                            }
                            Err(err) => {
                                if !send_ws_error(&mut sender, current_session, Uuid::nil(), err.to_string()).await {
                                    return;
                                }
                            }
                        }
                    }
                    Some(Ok(AxumWsMsg::Close(_))) | None | Some(Err(_)) => return,
                    _ => {}
                }
            }
            live = async {
                match sub_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match live {
                    Ok(frame) => {
                        if frame.event_seq > last_replayed_seq {
                            last_replayed_seq = frame.event_seq;
                            if !send_ws_frame(&mut sender, &frame).await {
                                return;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        if !send_ws_error(&mut sender, current_session, Uuid::nil(), format!("subscriber lagged by {skipped} events")).await {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        }
    }
}
