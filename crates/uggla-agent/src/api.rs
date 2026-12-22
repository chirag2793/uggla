use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Sha256;
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tower_http::trace::TraceLayer;
use uggla_approvals::decision::ApprovalSigner;
use uggla_approvals::queue::ApprovalService;
use uggla_core::{
    ActorId, Edition, EnterprisePolicyLock, LocalSurfaceSettings, OrgId, OrgResidency,
    ProviderZdrMetadata, SandboxId, SubjectId, Surface, may_enable,
};
use uggla_llm::fallback::StoredFallbackChain;
use uggla_llm::{
    CompletionRequest, DeltaStream, LabelledFigure, LlmError, LlmProvider, PriceTable,
    ProviderCallContext, ProviderCapabilities, ProviderKind, TokenUsage, ToolCall, ToolDefinition,
    UsageSummary,
};
use uggla_mcp::{
    AuthKind, ConnectorManifest, ConnectorRateLimiter, McpError, OAuthTokenBundle, RateLimitConfig,
    SignedManifestEnvelope, grant_bot_tools, install_connector, revoke_bot_grant,
    store_oauth_tokens,
};
use uggla_mcp_first::all_builtin_manifests;
use uggla_sandbox::driver::SandboxDriver;
use uggla_sandbox::stream::DesktopScreen;
use uggla_sandbox::stream::{
    LeaseAuthorizer, ScreenFrame, ScreenSource, StreamClientMessage, StreamGateway, StreamMode,
    StreamServerMessage,
};
use uggla_store::{
    ApprovalRecord, BotRecord, BotState, BudgetRecord, ConnectorGrantRecord,
    ConnectorInstallRecord, ConnectorInstallState, ConnectorListingRecord, ConnectorReviewStatus,
    ConnectorTrust, ConnectorVisibility, ControlLeaseRecord, MessageRole, NewAudit, OrgScope,
    RunRecord, RunState, SandboxRecord, SecretGrantRecord, SecretMetadataRecord, SessionRecord,
    Store, StoreError, TrustRootRecord, UsageRecord, audit,
};
use uggla_vault::{
    DekScope, ErasureReceipt, ErasureService, FileTombstoneStore, InMemoryTombstoneStore,
    LocalKeySource, LocalKeychainBackend, SecretBytes, TombstoneReplayer, TombstoneStore,
    VaultError, VaultService,
};
use uuid::Uuid;

use crate::agent_loop::{
    GovernanceContext, RunConfig, ToolExecutor, ToolOutput, execute_or_resume_run_governed,
};
use crate::automation::{Automation, receipts, run_context, scheduler};
use crate::checkpoint::StepIntent;
use crate::connector_dispatch::ConnectorDispatchContext;
use crate::context::AgentEvent;
use crate::error::AgentError;
use crate::lease::{ControlLeaseService, DEFAULT_LEASE_TTL_SECS};
use crate::sandbox::{SandboxManager, SandboxTools, VaultFillContext};
use crate::tasks;
use crate::ws::{WsClientFrame, WsHub, WsServerFrame, parse_ws_client_frame};

#[derive(Debug, Clone)]
pub struct AuthPrincipal {
    pub org_id: OrgId,
    pub subject_id: SubjectId,
    pub residency: OrgResidency,
}

pub trait AuthVerifier: Send + Sync {
    fn verify_bearer(&self, token: &str) -> Option<AuthPrincipal>;
}

#[derive(Default)]
pub struct StaticTokenVerifier {
    tokens: HashMap<String, AuthPrincipal>,
}

impl StaticTokenVerifier {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, token: impl Into<String>, principal: AuthPrincipal) {
        self.tokens.insert(token.into(), principal);
    }
}

impl AuthVerifier for StaticTokenVerifier {
    fn verify_bearer(&self, token: &str) -> Option<AuthPrincipal> {
        self.tokens.get(token).cloned()
    }
}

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

/// Steps one chat request may take; every model call and every tool call is a step. Eight
/// was too few for browsing: open, read, open, read used them all.
const INTERACTIVE_MAX_STEPS: u32 = 24;

/// A provider's model list and when it was read.
pub type ModelCache = Option<(std::time::Instant, Vec<uggla_llm::ModelInfo>)>;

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
}

#[derive(Debug, Deserialize)]
pub struct DecideApprovalReq {
    pub approve: bool,
    #[serde(default = "default_decision_scope")]
    pub scope: String,
    pub request_hash_hex: Option<String>,
    pub tool_glob: Option<String>,
    pub origin_matcher: Option<String>,
}

fn default_decision_scope() -> String {
    "once".to_string()
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ApprovalView {
    pub id: Uuid,
    pub run_id: Uuid,
    pub step_no: i32,
    pub request_hash_hex: String,
    pub summary: String,
    pub risk_class: String,
    pub origin: Option<String>,
    pub tainted: bool,
    pub state: String,
    pub decision_scope: Option<String>,
    pub expires_at: String,
    /// The bot that asked, so the person knows who wants to act (004 US4).
    pub bot_id: Option<Uuid>,
    pub bot_name: Option<String>,
}

impl ApprovalView {
    /// Names the bot behind each approval, looking each run up once.
    async fn with_bots(
        scope: &dyn OrgScope,
        rows: Vec<ApprovalRecord>,
    ) -> Result<Vec<Self>, ApiError> {
        let mut bots: HashMap<Uuid, Option<(Uuid, String)>> = HashMap::new();
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let bot = match bots.get(&row.run_id) {
                Some(known) => known.clone(),
                None => {
                    let found = match scope.runs().get(row.run_id).await? {
                        Some(run) => scope
                            .bots()
                            .get(run.bot_id)
                            .await?
                            .map(|bot| (bot.id, bot.name)),
                        None => None,
                    };
                    bots.insert(row.run_id, found.clone());
                    found
                }
            };
            let mut view = Self::from(row);
            if let Some((id, name)) = bot {
                view.bot_id = Some(id);
                view.bot_name = Some(name);
            }
            out.push(view);
        }
        Ok(out)
    }
}

impl From<ApprovalRecord> for ApprovalView {
    fn from(r: ApprovalRecord) -> Self {
        Self {
            id: r.id,
            run_id: r.run_id,
            step_no: r.step_no,
            request_hash_hex: hex::encode(r.request_hash),
            summary: r.summary,
            risk_class: r.risk_class,
            origin: r.origin,
            tainted: r.tainted,
            state: r.state,
            decision_scope: r.decision_scope,
            expires_at: r.expires_at.to_rfc3339(),
            bot_id: None,
            bot_name: None,
        }
    }
}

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

#[derive(Debug, Deserialize)]
pub struct CreateSessionReq {
    pub title: Option<String>,
}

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
pub struct AcquireLeaseReq {
    pub ttl_secs: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct MessageQuery {
    #[serde(default)]
    after_seq: u64,
    #[serde(default = "default_page_limit")]
    limit: u32,
}

const fn default_page_limit() -> u32 {
    50
}

#[derive(Debug, Deserialize)]
struct LeaseDeleteQuery {
    lease_id: Option<Uuid>,
}

pub(crate) struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub(crate) fn message(&self) -> String {
        self.message.clone()
    }

    pub(crate) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub(crate) fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized")
    }

    pub(crate) fn forbidden(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, msg)
    }

    pub(crate) fn not_found(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, msg)
    }

    pub(crate) fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }

    pub(crate) fn internal(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, msg)
    }
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::Conflict(m) => Self::new(StatusCode::CONFLICT, m),
            StoreError::Constraint(m) => Self::bad_request(m),
            StoreError::NotFound => Self::not_found("not found"),
            StoreError::TenantMissing => Self::unauthorized(),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<AgentError> for ApiError {
    fn from(err: AgentError) -> Self {
        match err {
            AgentError::LeaseConflict(m) => Self::new(StatusCode::CONFLICT, m),
            AgentError::Store(e) => e.into(),
            other => Self::internal(other.to_string()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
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

pub(crate) struct FailClosedProvider;

#[async_trait]
impl LlmProvider for FailClosedProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAiCompat
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider: ProviderKind::OpenAiCompat,
            supports_streaming: true,
            supports_tools: true,
            supports_vision: false,
        }
    }

    fn metadata(&self) -> Option<&ProviderZdrMetadata> {
        None
    }

    async fn stream(
        &self,
        _req: CompletionRequest,
        _cancel: CancellationToken,
    ) -> Result<DeltaStream, LlmError> {
        Err(LlmError::InvalidConfig(
            "no runtime LLM provider configured".into(),
        ))
    }

    fn usage_of(
        &self,
        _response: &serde_json::Value,
        model: &str,
        _table: &PriceTable,
    ) -> UsageSummary {
        UsageSummary {
            provider: ProviderKind::OpenAiCompat,
            model: model.to_string(),
            usage: TokenUsage::default(),
            cost_micro_eur: None,
            price_table_version: None,
            figures: Vec::new(),
        }
    }

    fn limits_of(&self, _headers: &http::HeaderMap) -> Vec<LabelledFigure> {
        Vec::new()
    }
}

pub(crate) struct NoopToolExecutor;

#[async_trait]
impl ToolExecutor for NoopToolExecutor {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }

    fn is_idempotent(&self, _tool_name: &str) -> bool {
        false
    }

    async fn execute(
        &self,
        _call: &ToolCall,
        _idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError> {
        Err(AgentError::ToolFailed("no runtime tools attached".into()))
    }
}

/// Builds a fail-closed default token verifier from `UGGLA_API_TOKEN` / `UGGLA_ORG_ID`.
#[must_use]
pub fn verifier_from_env(edition: Edition) -> Arc<dyn AuthVerifier> {
    let mut verifier = StaticTokenVerifier::new();
    if let Some(token) = crate::runtime::secret_env("UGGLA_API_TOKEN") {
        let org_id = token_org_id(edition);
        verifier.insert(
            token,
            AuthPrincipal {
                org_id,
                subject_id: owner_subject(org_id),
                residency: crate::runtime::residency_from_env(),
            },
        );
    }
    Arc::new(verifier)
}

/// Also accepts one more token, which only this process knows: what a signed-in browser
/// session uses once the owner has signed in with a password.
struct WithInternalToken {
    inner: Arc<dyn AuthVerifier>,
    token: String,
    principal: AuthPrincipal,
}

impl AuthVerifier for WithInternalToken {
    fn verify_bearer(&self, token: &str) -> Option<AuthPrincipal> {
        if subtle::ConstantTimeEq::ct_eq(token.as_bytes(), self.token.as_bytes()).into() {
            return Some(self.principal.clone());
        }
        self.inner.verify_bearer(token)
    }
}

pub(crate) fn token_org_id(edition: Edition) -> OrgId {
    std::env::var("UGGLA_ORG_ID")
        .ok()
        .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
        .map(OrgId)
        .unwrap_or(match edition {
            Edition::Local | Edition::Hosted => uggla_core::LOCAL_ORG_ID,
        })
}

/// The single token owner keeps the same subject across restarts, so their sessions,
/// grants and erasure requests still refer to them.
pub(crate) fn owner_subject(org_id: OrgId) -> SubjectId {
    let mut input = b"uggla-owner-subject-v1".to_vec();
    input.extend_from_slice(org_id.as_uuid().as_bytes());
    let digest = <Sha256 as sha2::Digest>::digest(&input);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    SubjectId::from_uuid(uuid::Builder::from_random_bytes(bytes).into_uuid())
}

struct Runtime {
    state: ApiState,
    gov: Arc<GovernanceHandles>,
}

fn runtime(
    store: Arc<dyn Store>,
    edition: Edition,
    keys: crate::runtime::RuntimeKeys,
) -> Result<Runtime, String> {
    crate::runtime::install_crypto_provider();
    let (provider, default_provider_kind): (Arc<dyn LlmProvider>, ProviderKind) =
        match crate::runtime::provider_from_env()? {
            Some(configured) => configured,
            None => {
                if edition == Edition::Local {
                    tracing::info!(
                        "no model provider in the environment; choose one in the app under \
                         Settings > Models"
                    );
                } else {
                    tracing::warn!("UGGLA_LLM_PROVIDER is not set: every run will fail");
                }
                (Arc::new(FailClosedProvider), ProviderKind::OpenAiCompat)
            }
        };
    let mut gov = GovernanceHandles::enforced();
    gov.updates = Arc::new(crate::update_check::UpdateChecker::from_env());
    // Local edition: the web app can set the provider and key, which win over the environment.
    let provider: Arc<dyn LlmProvider> = if edition == Edition::Local
        && let Some(file) = keys.model_file.clone()
    {
        let (settings, switch) = crate::model_settings::ModelSettings::load(
            Some(file),
            &keys.automation_seed,
            provider,
            default_provider_kind,
        );
        gov.model_settings = Some(settings);
        switch
    } else {
        provider
    };
    gov.vault = Arc::clone(&keys.vault);
    gov.signer = keys.signer;
    gov.automation = Arc::new(Automation::derive(&keys.automation_seed));
    gov.connector_dispatch = Some(Arc::new(crate::runtime::connector_dispatch(
        edition, keys.vault,
    )));
    if edition == Edition::Local
        && let Some(dir) = keys.sandbox_dir
    {
        // Undo entries for the person's own files, kept beside the bot workspaces so an undo
        // survives a restart.
        gov.local_files = Arc::new(crate::local_files::LocalFiles::with_undo_dir(
            dir.join(".undo-local"),
        ));
        gov.sandboxes = SandboxManager::from_env(dir)?;
        match std::env::var("UGGLA_SANDBOX").ok().as_deref() {
            Some("docker" | "podman" | "firecracker") if gov.sandboxes.is_some() => {
                tracing::info!("bot computers are on");
            }
            _ => tracing::info!(
                "bot computers are off: set UGGLA_SANDBOX=docker (Docker Desktop must be running)"
            ),
        }
        if let Some(manager) = gov.sandboxes.as_ref()
            && let Some(root) = manager.workspace_dir_for(Uuid::nil()).parent()
        {
            gov.local_files.set_workspaces_root(root.to_path_buf());
        }
    }
    let org_id = token_org_id(edition);
    gov.tombstone_store = match edition {
        Edition::Hosted => crate::runtime::tombstones_from_env(org_id)?,
        Edition::Local => keys
            .tombstone_file
            .map(|path| Arc::new(FileTombstoneStore::new(org_id, path)) as Arc<dyn TombstoneStore>),
    };
    Ok(Runtime {
        state: ApiState {
            store,
            edition,
            provider,
            tools: Arc::new(NoopToolExecutor),
            default_provider_kind,
            price_table: PriceTable::embedded_v1(),
            auth: verifier_from_env(edition),
            allowed_origins: runtime_origins(edition),
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        gov: Arc::new(gov),
    })
}

/// Takes over runs whose executor stopped renewing its lease, such as after a crash or
/// restart. Completed side effects are not repeated: the loop replays its checkpoints.
async fn recover_runs(state: &ApiState, gov: &Arc<GovernanceHandles>) {
    let Ok(orgs) = state.store.list_org_ids().await else {
        return;
    };
    for org_id in orgs {
        let Ok(scope) = state.store.scope(org_id).await else {
            continue;
        };
        // Bounded, so a large backlog is spread over several passes.
        for _ in 0..8 {
            let run = match scope
                .runs()
                .claim_next(&gov.worker_id, Utc::now(), RUN_LEASE_SECS)
                .await
            {
                Ok(Some(run)) => run,
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!(%err, "run recovery failed");
                    break;
                }
            };
            let Some(model) = run_model(gov, &*scope, &run).await else {
                tracing::warn!(run_id = %run.id, "cannot recover a run with no known model");
                mark_run_failed(state, org_id, run.id).await;
                continue;
            };
            tracing::info!(run_id = %run.id, "recovering run");
            let principal = AuthPrincipal {
                org_id,
                subject_id: owner_subject(org_id),
                residency: crate::runtime::residency_from_env(),
            };
            spawn_run_execution(
                state.clone(),
                Arc::clone(gov),
                principal,
                run.session_id,
                run.id,
                model,
            )
            .await;
        }
    }
}

async fn recovery_loop(state: ApiState, gov: Arc<GovernanceHandles>) {
    let mut ticks = tokio::time::interval(std::time::Duration::from_secs(10));
    // The first tick is immediate, so waiting handoffs are looked at right after start-up.
    let mut n: u64 = 0;
    loop {
        ticks.tick().await;
        recover_runs(&state, &gov).await;
        crate::long_running::stop_unanswered(&state, &gov).await;
        if n.is_multiple_of(30) {
            tasks::start_waiting_everywhere(&state, &gov).await;
        }
        n = n.wrapping_add(1);
    }
}

/// Deletes any erased key that a database restore brought back. Runs before traffic opens.
async fn replay_erasures(runtime: &Runtime) -> Result<(), String> {
    let Some(tombstones) = runtime.gov.tombstone_store.as_deref() else {
        return Ok(());
    };
    let scope = runtime
        .state
        .store
        .scope(token_org_id(runtime.state.edition))
        .await
        .map_err(|e| e.to_string())?;
    let deleted = TombstoneReplayer::replay(&*scope, tombstones, Utc::now())
        .await
        .map_err(|e| format!("erasure replay failed: {e}"))?;
    if deleted > 0 {
        tracing::warn!(deleted, "removed erased keys that had reappeared");
    }
    Ok(())
}

/// The router for the shipped servers: real keys, the configured model and connectors,
/// browser sign-in (local edition), the web app, run recovery and retention.
pub async fn build_runtime_router(
    store: Arc<dyn Store>,
    edition: Edition,
    keys: crate::runtime::RuntimeKeys,
) -> Result<Router, String> {
    let credentials_file = keys.credentials_file.clone();
    let runtime = runtime(store, edition, keys)?;
    replay_erasures(&runtime).await?;
    let Runtime { mut state, gov } = runtime;
    // Username and password sign-in (local edition): the browser session then carries a token
    // made for this run, which the API accepts like any other.
    let password = match (edition, credentials_file) {
        (Edition::Local, Some(file)) => {
            let store = crate::credentials::CredentialStore::open(Some(file))
                .map_err(|_| "could not read or create the sign-in file".to_string())?;
            let mut bytes = [0u8; 32];
            rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
            let bearer = hex::encode(bytes);
            let org_id = token_org_id(edition);
            state.auth = Arc::new(WithInternalToken {
                inner: Arc::clone(&state.auth),
                token: bearer.clone(),
                principal: AuthPrincipal {
                    org_id,
                    subject_id: owner_subject(org_id),
                    residency: crate::runtime::residency_from_env(),
                },
            });
            let setup_token = first_run_notice(edition, store.account_exists().await);
            Some(crate::web::PasswordSignIn {
                store,
                bearer,
                setup_token,
            })
        }
        _ => None,
    };
    if password.is_none() && crate::runtime::secret_env("UGGLA_API_TOKEN").is_none() {
        tracing::warn!("UGGLA_API_TOKEN is not set: nobody can sign in");
    }
    crate::runtime::spawn_maintenance(Arc::clone(&state.store));
    tokio::spawn(recovery_loop(state.clone(), Arc::clone(&gov)));
    tokio::spawn(scheduler::run_loop(state.clone(), Arc::clone(&gov)));
    let auth = Arc::clone(&state.auth);
    let api = build_governed_api_router(state, gov);
    let web_dir = std::env::var_os("UGGLA_WEB_DIR").map(std::path::PathBuf::from);
    Ok(crate::web::with_web(api, auth, edition, web_dir, password)
        .layer(TraceLayer::new_for_http()))
}

/// On a fresh install, says in the terminal how to create the owner's account. Without an
/// install token, makes a one-time setup token and prints it, so only whoever runs the server
/// can create the account.
fn first_run_notice(edition: Edition, account_exists: bool) -> Option<String> {
    if account_exists {
        return None;
    }
    // Name the address only when this server serves the web app itself.
    let place = if std::env::var_os("UGGLA_WEB_DIR").is_some() {
        format!("http://{}", bind_addr(edition))
    } else {
        "the Uggla web app".to_string()
    };
    if crate::runtime::secret_env("UGGLA_API_TOKEN").is_some() {
        eprintln!(
            "\nUggla first run: open {place} and create your account with the install token.\n"
        );
        return None;
    }
    let mut bytes = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
    let token = hex::encode(bytes);
    eprintln!("\nUggla first run: open {place} and create your account.\n  Setup token: {token}\n");
    Some(token)
}

/// The `worker` process: runs due routines and recovers abandoned runs until stopped. The server does the
/// same, so a worker adds capacity and covers for a server that is down.
pub async fn run_worker(
    store: Arc<dyn Store>,
    edition: Edition,
    keys: crate::runtime::RuntimeKeys,
) -> Result<(), String> {
    let runtime = runtime(store, edition, keys)?;
    replay_erasures(&runtime).await?;
    let Runtime { state, gov } = runtime;
    tracing::info!("worker started");
    tokio::select! {
        () = recovery_loop(state.clone(), Arc::clone(&gov)) => Ok(()),
        () = scheduler::run_loop(state, gov) => Ok(()),
        stopped = tokio::signal::ctrl_c() => stopped.map_err(|e| e.to_string()),
    }
}

fn allowed_origins_from_env() -> Vec<String> {
    std::env::var("UGGLA_ALLOWED_ORIGINS")
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_else(|_| {
            vec![
                "http://127.0.0.1:8080".into(),
                "http://127.0.0.1:8081".into(),
            ]
        })
}

/// Where the server listens: `UGGLA_BIND_ADDR`, or this computer only by default.
pub fn bind_addr(edition: Edition) -> String {
    std::env::var("UGGLA_BIND_ADDR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| match edition {
            Edition::Local => "127.0.0.1:8081".into(),
            Edition::Hosted => "127.0.0.1:8080".into(),
        })
}

/// Origins allowed to open a WebSocket: `UGGLA_ALLOWED_ORIGINS` when set, otherwise the
/// address this server listens on, so the web app it serves can connect.
fn runtime_origins(edition: Edition) -> Vec<String> {
    let mut origins = allowed_origins_from_env();
    if std::env::var_os("UGGLA_ALLOWED_ORIGINS").is_none()
        && let Ok(addr) = bind_addr(edition).parse::<std::net::SocketAddr>()
    {
        origins.push(format!("http://{addr}"));
        origins.push(format!("http://localhost:{}", addr.port()));
    }
    origins
}

/// Mounts the complete HTTP + WebSocket API router with HTTP trace middleware for both server binaries.
pub fn build_default_server_router(store: Arc<dyn Store>, edition: Edition) -> Router {
    let allowed_origins = allowed_origins_from_env();

    build_governed_api_router(
        ApiState {
            store,
            edition,
            provider: Arc::new(FailClosedProvider),
            tools: Arc::new(NoopToolExecutor),
            default_provider_kind: ProviderKind::OpenAiCompat,
            price_table: PriceTable::embedded_v1(),
            auth: verifier_from_env(edition),
            allowed_origins,
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        Arc::new(GovernanceHandles::enforced()),
    )
    .layer(TraceLayer::new_for_http())
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

pub(crate) async fn authenticate(
    state: &ApiState,
    headers: &HeaderMap,
) -> Result<(AuthPrincipal, Box<dyn OrgScope>), ApiError> {
    let token = extract_bearer(headers).ok_or_else(ApiError::unauthorized)?;
    let principal = state
        .auth
        .verify_bearer(token)
        .ok_or_else(ApiError::unauthorized)?;
    let scope = state.store.scope(principal.org_id).await?;
    Ok((principal, scope))
}

async fn metadata_hmac(
    audit: &dyn uggla_store::AuditRepo,
    org_id: OrgId,
    actor: ActorId,
    detail: &str,
) -> Result<[u8; 32], StoreError> {
    uggla_store::audit::scoped_payload_hmac(
        audit,
        &("api", org_id.as_uuid(), actor.as_uuid(), detail),
    )
    .await
}

pub(crate) async fn append_audit(
    scope: &dyn OrgScope,
    principal: &AuthPrincipal,
    action_class: &str,
    entity_ref: &str,
) -> Result<(), ApiError> {
    let actor = ActorId(principal.subject_id.0);
    scope
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: actor,
            action_class: action_class.to_string(),
            payload_hmac: metadata_hmac(scope.audit(), principal.org_id, actor, entity_ref).await?,
            created_at: Some(Utc::now()),
        })
        .await?;
    Ok(())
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

async fn list_bots(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<BotRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let bots = scope.bots().list(false).await?;
    Ok(Json(bots))
}

async fn create_bot(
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

async fn get_bot(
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

async fn patch_bot(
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

async fn delete_bot(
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

async fn list_sessions(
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
    sessions.retain(|s| {
        !task_sessions.contains(&s.id)
            || s.title.as_deref().is_some_and(|t| {
                t.starts_with(tasks::THREAD_TITLE_PREFIX)
                    || t.starts_with(tasks::DELEGATED_TITLE_PREFIX)
            })
    });
    Ok(Json(sessions))
}

async fn create_session(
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

async fn delete_session(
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

async fn list_messages(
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

struct WorkerSlotGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) async fn spawn_run_execution(
    state: ApiState,
    gov: Arc<GovernanceHandles>,
    principal: AuthPrincipal,
    session_id: Uuid,
    run_id: Uuid,
    model_owned: String,
) {
    // Evaluation runs (spec 018) are executed only by their experiment, with no tools. One the
    // recovery loop finds was interrupted: it fails instead of running with real tools.
    if let Ok(scope) = state.store.scope(principal.org_id).await
        && crate::loops::experiments::is_eval_session(scope.as_ref(), session_id)
            .await
            .unwrap_or(false)
    {
        let _ = scope
            .runs()
            .update_state(run_id, RunState::Failed, false, Some(Utc::now()))
            .await;
        return;
    }
    // With a harness chosen in Settings, a chat turn goes to it whole. Background tasks and
    // routines keep Uggla's own loop: they depend on Uggla's tools.
    if let Some(harness_id) = gov.harnesses.active_id().await
        && let Ok(scope) = state.store.scope(principal.org_id).await
        && !matches!(scope.background_tasks().get(run_id).await, Ok(Some(_)))
        && !matches!(scope.routines().get_fire_by_run(run_id).await, Ok(Some(_)))
    {
        crate::harness::chat::spawn_turn(state, gov, principal, session_id, run_id, harness_id)
            .await;
        return;
    }
    let cancel = CancellationToken::new();
    state
        .run_cancels
        .lock()
        .await
        .insert(run_id, cancel.clone());
    gov.run_models
        .lock()
        .await
        .insert(run_id, model_owned.clone());
    let abandon = CancellationToken::new();
    gov.run_abandons
        .lock()
        .await
        .insert(run_id, abandon.clone());

    gov.active_run_workers.fetch_add(1, Ordering::SeqCst);
    let slot_guard = WorkerSlotGuard {
        counter: Arc::clone(&gov.active_run_workers),
    };
    let verifying_key = gov.signer.verifying_key();
    let enforce_policy = gov.enforces_policy();
    let vault = Arc::clone(&gov.vault);
    let connector_dispatch = gov.connector_dispatch.clone();
    let local_browser = gov
        .sandboxes
        .as_ref()
        .map(|manager| Arc::clone(manager.local_browser()));

    let gov = Arc::clone(&gov);
    let model_for_wake = model_owned.clone();
    tokio::spawn(async move {
        let _guard = slot_guard;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let hub = Arc::clone(&state.ws_hub);
        let forwarder = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                let _ = hub.publish(session_id, ev).await;
            }
        });

        let outcome = match state.store.scope(principal.org_id).await {
            Ok(bg_scope) => {
                let session = bg_scope.sessions().get(session_id).await.ok().flatten();
                // A task its parent lent a computer to works on the parent's, not its own.
                let computer_owner =
                    match tasks::shared_computer_owner(bg_scope.as_ref(), run_id).await {
                        Ok(Some(owner)) => Some(owner),
                        _ => session.as_ref().map(|s| s.bot_id),
                    };
                let sandbox = gov.sandboxes.clone().zip(computer_owner);
                let mut tools: Arc<dyn ToolExecutor> = match &sandbox {
                    Some((manager, bot_id)) => {
                        let _ = manager
                            .restore_profile_from_store(&*bg_scope, &gov.vault, *bot_id)
                            .await;
                        Arc::new(
                            SandboxTools::new(Arc::clone(manager), *bot_id).with_vault_context(
                                VaultFillContext {
                                    store: Arc::clone(&state.store),
                                    vault: Arc::clone(&gov.vault),
                                    org_id: principal.org_id,
                                    actor: principal.subject_id,
                                },
                            ),
                        )
                    }
                    None => Arc::clone(&state.tools),
                };
                if enforce_policy && let Some(session) = &session {
                    tools = Arc::new(run_context::MemoryTools {
                        inner: tools,
                        store: Arc::clone(&state.store),
                        gov: Arc::clone(&gov),
                        org_id: principal.org_id,
                        bot_id: session.bot_id,
                        subject_id: session.subject_id,
                        run_id,
                    });
                }
                // Only where every call is checked: each action on the person's files asks.
                if enforce_policy && let Some(session) = &session {
                    let lock = *gov.policy_lock.lock().await;
                    tools = crate::local_files::LocalFilesTools::wrap(
                        tools,
                        Arc::clone(&gov.local_files),
                        Arc::clone(&state.store),
                        principal.org_id,
                        session.bot_id,
                        lock,
                    )
                    .await;
                }
                if let Some(dispatch) = gov.connector_dispatch.as_ref()
                    && let Some(session) = &session
                {
                    tools = Arc::new(crate::background_calls::BackgroundTools {
                        inner: tools,
                        calls: Arc::clone(&dispatch.background),
                        bot_id: session.bot_id,
                    });
                }
                tools = Arc::new(crate::ask_user::AskUserTools { inner: tools });
                tools = Arc::new(crate::plan::PlanTools { inner: tools });
                tools = Arc::new(crate::session_memory::NotesTools {
                    inner: tools,
                    store: Arc::clone(&state.store),
                    org_id: principal.org_id,
                    session_id,
                    run_id,
                });
                // Only where `browser_type` can take a `secret_handle`, and for the bot whose
                // grants that fill checks (the computer's owner), so the list matches what works.
                if let Some((_, owner)) = &sandbox {
                    tools = Arc::new(crate::vault_handles::VaultHandlesTools {
                        inner: tools,
                        store: Arc::clone(&state.store),
                        org_id: principal.org_id,
                        bot_id: *owner,
                    });
                }
                if let Some(session) = &session {
                    tools = Arc::new(crate::pages::PageTools {
                        inner: tools,
                        state: state.clone(),
                        principal: principal.clone(),
                        bot_id: session.bot_id,
                        run_id,
                    });
                }
                if let Some(session) = &session {
                    tools = Arc::new(crate::automation::coworker::CoworkerTools {
                        inner: tools,
                        state: state.clone(),
                        principal: principal.clone(),
                        bot_id: session.bot_id,
                    });
                }
                let is_task = bg_scope
                    .background_tasks()
                    .get(run_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some();
                // No nesting, and nothing unattended starts more unattended work.
                let from_routine = bg_scope
                    .routines()
                    .get_fire_by_run(run_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some();
                if enforce_policy
                    && !is_task
                    && !from_routine
                    && let Some(session) = &session
                {
                    tools = Arc::new(tasks::TaskTools {
                        inner: tools,
                        state: state.clone(),
                        gov: Arc::clone(&gov),
                        principal: principal.clone(),
                        session: session.clone(),
                        run_id,
                        model: model_owned.clone(),
                        from_person: false,
                    });
                }
                let mut base_prompt =
                    with_working_method(bot_system_prompt(bg_scope.as_ref(), session_id).await);
                if let Some(carried) =
                    crate::plan::carried_over(bg_scope.as_ref(), session_id, run_id).await
                {
                    base_prompt = format!("{base_prompt}\n\n{carried}");
                }
                // Only where `browser_type` can take a `secret_handle` (see `VaultHandlesTools`).
                let base_prompt =
                    crate::vault_handles::with_vault_note(base_prompt, sandbox.is_some());
                let base_prompt = Some(base_prompt);
                let context =
                    run_context::prepare(bg_scope.as_ref(), &gov, run_id, base_prompt).await;
                let (system_prompt, unattended, mut refused) = match context {
                    Ok(c) => (c.system_prompt, c.routine.is_some(), None),
                    Err(err) => (None, false, Some(err)),
                };
                let cfg = RunConfig {
                    worker_id: gov.worker_id.clone(),
                    provider_ctx: ProviderCallContext {
                        org_residency: principal.residency,
                        waiver: crate::model_settings::stored_waiver(
                            bg_scope.as_ref(),
                            state.provider.kind(),
                        )
                        .await,
                        now: Utc::now(),
                    },
                    model: model_owned,
                    system_prompt,
                    max_steps: if is_task {
                        tasks::TASK_MAX_STEPS
                    } else {
                        INTERACTIVE_MAX_STEPS
                    },
                    sandbox_id: sandbox.as_ref().map(|(_, id)| SandboxId::from_uuid(*id)),
                };
                let mut gov_ctx = GovernanceContext::enforced(Some(verifying_key))
                    .with_vault_tokenization(vault, false);
                #[cfg(any(test, feature = "test-util"))]
                if !enforce_policy {
                    gov_ctx = GovernanceContext::legacy_unrestricted();
                }
                if let Some(cd) = connector_dispatch {
                    gov_ctx = gov_ctx.with_connector_dispatch(cd);
                }
                gov_ctx.local_browser = local_browser;
                gov_ctx.local_files = Some(Arc::clone(&gov.local_files));
                // The bot's cheaper model for steps that only read tool output, if it has one.
                if let Ok(Some(session)) = bg_scope.sessions().get(session_id).await
                    && let Ok(Some(bot)) = bg_scope.bots().get(session.bot_id).await
                {
                    gov_ctx.tool_followup_model =
                        crate::model_routing::bot_followup_model(&bot.config);
                    gov_ctx.screenshots_to_model =
                        crate::model_routing::bot_screenshots_to_model(&bot.config);
                    gov_ctx.context_window_tokens =
                        crate::context_window::bot_context_window(&bot.config);
                }
                // Approved fallback models on this provider, for a model that keeps failing.
                if let Some(chain) = gov.fallback_chains.lock().await.get(&principal.org_id) {
                    gov_ctx.fallback_models = chain.models_after(
                        state.provider.kind(),
                        &cfg.model,
                        &state.price_table,
                        &uggla_llm::TokenUsage {
                            input_tokens: 2_000,
                            output_tokens: 500,
                            cached_tokens: None,
                        },
                    );
                }
                if unattended {
                    gov_ctx.approval_ttl_secs = run_context::ROUTINE_APPROVAL_TTL_SECS;
                }
                let execution = execute_or_resume_run_governed(
                    &*bg_scope,
                    state.provider.as_ref(),
                    tools.as_ref(),
                    run_id,
                    &cfg,
                    &state.price_table,
                    Some(tx.clone()),
                    cancel,
                    &gov_ctx,
                );
                // Losing the lease drops the execution without touching the run, because
                // another executor now owns it.
                match refused.take() {
                    // A skill that fails its digest check stops the run before the model
                    // sees anything.
                    Some(err) => Err(err),
                    None => tokio::select! {
                        done = execution => {
                            if let Some((ref manager, bot_id)) = sandbox {
                                let _ = manager
                                    .seal_and_store_profile(&*bg_scope, &gov.vault, bot_id)
                                    .await;
                            }
                            done
                        }
                        () = keep_lease(&*bg_scope, run_id, &cfg.worker_id) => Ok(RunState::Running),
                        () = abandon.cancelled() => Ok(RunState::Running),
                    },
                }
            }
            Err(e) => Err(AgentError::Store(e)),
        };

        if let Err(err) = outcome {
            tracing::warn!(%run_id, %err, "run failed");
            mark_run_failed(&state, principal.org_id, run_id).await;
            if let Ok(scope) = state.store.scope(principal.org_id).await {
                tasks::record_failure(scope.as_ref(), run_id, &err.to_string()).await;
            }
            let _ = tx.send(AgentEvent::Error {
                run_id,
                message: err.to_string(),
            });
        }
        drop(tx);
        let _ = forwarder.await;
        state.run_cancels.lock().await.remove(&run_id);
        gov.run_abandons.lock().await.remove(&run_id);
        if let Ok(scope) = state.store.scope(principal.org_id).await {
            receipts::settle_quietly(scope.as_ref(), &gov.automation, run_id).await;
            tasks::report_quietly(scope.as_ref(), run_id).await;
        }
        tasks::start_queued(&state, &gov, &principal, run_id).await;
        // Spec 018: send the finished run's trace to the configured OTLP endpoint, if any.
        if let Ok(scope) = state.store.scope(principal.org_id).await {
            crate::loops::trace::export_if_configured(scope.as_ref(), run_id).await;
        }
        // Spec 017: fold older messages into the conversation's summary, off the reply path.
        if let Ok(scope) = state.store.scope(principal.org_id).await
            && let Ok(Some(run)) = scope.runs().get(run_id).await
            && run.state == RunState::Completed
        {
            let (state, gov, principal, model) = (
                state.clone(),
                Arc::clone(&gov),
                principal.clone(),
                model_for_wake.clone(),
            );
            tokio::spawn(async move {
                crate::session_memory::summarise_quietly(
                    &state, &gov, &principal, session_id, run_id, &model,
                )
                .await;
            });
        }
        if let Err(err) =
            tasks::wake_after_reply(&state, &gov, &principal, &model_for_wake, run_id).await
        {
            tracing::warn!(%run_id, %err, "could not give the asking bot a turn");
        }
        if let Err(err) = crate::steer::follow_up_if_missed(
            &state,
            &gov,
            &principal,
            &model_for_wake,
            session_id,
            run_id,
        )
        .await
        {
            tracing::warn!(%run_id, %err, "could not answer a message sent at the end of a run");
        }
    });
}

pub(crate) const RUN_LEASE_SECS: i64 = 30;

/// [`spawn_run_execution`] behind a boxed future, so a running task can start another
/// without the compiler having to expand the type into itself.
pub(crate) fn spawn_run_boxed(
    state: ApiState,
    gov: Arc<GovernanceHandles>,
    principal: AuthPrincipal,
    session_id: Uuid,
    run_id: Uuid,
    model: String,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(spawn_run_execution(
        state, gov, principal, session_id, run_id, model,
    ))
}

/// Renews the lease until it is lost. A finished run no longer accepts a claim, so this
/// only returns while the execution it races is still going if someone else took over.
pub(crate) async fn keep_lease(scope: &dyn OrgScope, run_id: Uuid, worker_id: &str) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        match scope
            .runs()
            .claim(run_id, worker_id, Utc::now(), RUN_LEASE_SECS)
            .await
        {
            Ok(true) => {}
            Ok(false) => match scope.runs().get(run_id).await {
                Ok(Some(run)) if run.finished_at.is_none() => return,
                _ => {}
            },
            Err(err) => tracing::warn!(%run_id, %err, "could not renew the run lease"),
        }
    }
}

/// The model a run was using: the one this process started it with, else the one in its
/// first checkpoint, else the bot's configured model.
pub(crate) async fn run_model(
    gov: &GovernanceHandles,
    scope: &dyn OrgScope,
    run: &RunRecord,
) -> Option<String> {
    if let Some(model) = gov.run_models.lock().await.get(&run.id) {
        return Some(model.clone());
    }
    let checkpointed = scope
        .steps()
        .list_steps(run.id)
        .await
        .ok()
        .and_then(|steps| {
            let plain = scope.unseal_interim(&steps.first()?.intent_enc).ok()?;
            serde_json::from_slice::<StepIntent>(&plain)
                .ok()
                .map(|intent| intent.model)
        });
    if checkpointed.is_some() {
        return checkpointed;
    }
    let bot = scope.bots().get(run.bot_id).await.ok()??;
    bot.config
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// How every bot is told to work: plan, batch, then verify. This is guidance to the model, not
/// enforcement; the loop's budgets, repeat nudge and step cap are what actually bound a run.
pub(crate) const WORKING_METHOD: &str = "\
Working method:
1. For anything needing more than two or three tool calls, first write a short plan with update_plan (one line per step), then keep it current: one step in_progress, finished steps done.
2. Batch independent lookups: pass several queries to web_search in `queries`, and several files to read_file in `paths`, instead of one call per item.
3. To change part of an existing file use edit_file rather than rewriting it, and look around with list_dir, find_files and search_files. A page may be longer than one snapshot. When a snapshot looks cut off, call browser_read and follow its `offset` until you have what you need. To test a web page the way a person would, after each action check what happened: browser_wait for the text, element or load you expect (not a fixed pause), browser_logs for console errors and failed requests, and browser_screenshot to see how it looks. browser_hover, browser_key, browser_scroll, browser_tabs and browser_upload do what a person's mouse and keyboard would.
4. For programs with a window rather than a web page, use the desktop_* tools (desktop_run, desktop_windows, desktop_screenshot, desktop_click, desktop_type, desktop_key, desktop_focus). You cannot see the screen, so use desktop_windows to find where things are and check results from files or the shell.
5. If you have list_bots and delegate_to_bot, split work that suits other bots: call list_bots, hand each independent piece to the bot whose role fits (delegate_to_bot, with complete instructions), and tell the user who has what. Their results are posted back here; summarise them when they arrive. For follow-ups and questions use message_bot: that bot remembers the conversation, its reply arrives here, and you get a turn to answer it. Use create_bot only when no existing bot fits. To make several bots, call create_bots once with the whole list (up to 100) so the person approves once, never create_bot repeatedly. To remove a bot the person asks you to remove, call delete_bot (they are asked to approve it); you cannot delete yourself.
6. For a report people will come back to, write it with publish_page (Markdown, one slug per report) and update the same page next time instead of pasting it into chat.
7. Before you answer, check the result against what was asked. If a step failed or returned nothing, say so plainly rather than guessing, and change approach rather than repeating the same call.";

#[must_use]
pub(crate) fn with_working_method(base: Option<String>) -> String {
    match base {
        Some(b) if !b.trim().is_empty() => format!("{b}\n\n{WORKING_METHOD}"),
        _ => WORKING_METHOD.to_string(),
    }
}

#[cfg(test)]
mod working_method_tests {
    use super::*;

    #[test]
    fn the_bots_own_prompt_comes_first_and_is_kept() {
        let p = with_working_method(Some("You are Ada.".into()));
        assert!(p.starts_with("You are Ada."));
        assert!(p.contains("Working method:"));
    }

    #[test]
    fn a_bot_without_a_prompt_still_gets_the_method() {
        assert_eq!(with_working_method(None), WORKING_METHOD);
        assert_eq!(with_working_method(Some("  ".into())), WORKING_METHOD);
    }

    #[test]
    fn the_method_names_the_tools_that_exist() {
        for name in [
            "web_search",
            "read_file",
            "browser_read",
            "browser_wait",
            "browser_logs",
            "browser_screenshot",
        ] {
            assert!(WORKING_METHOD.contains(name));
        }
    }
}

pub(crate) async fn bot_system_prompt(scope: &dyn OrgScope, session_id: Uuid) -> Option<String> {
    let session = scope.sessions().get(session_id).await.ok()??;
    let bot = scope.bots().get(session.bot_id).await.ok()??;
    let own = bot
        .config
        .get("system_prompt")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let own = match (own, role_note(&bot.config)) {
        (Some(p), Some(r)) if !p.trim().is_empty() => Some(format!("{p}\n\n{r}")),
        (_, Some(r)) => Some(r),
        (p, None) => p,
    };
    match crate::groups::group_note(scope, session_id).await {
        Some(note) => Some(match own {
            Some(p) if !p.trim().is_empty() => format!("{p}\n\n{note}"),
            _ => note,
        }),
        None => own,
    }
}

/// The bot's role from its settings (config.role: job, owns, escalate_to) as a prompt note.
pub(crate) fn role_note(config: &serde_json::Value) -> Option<String> {
    let role = config.get("role")?;
    let text = |k: &str| {
        role.get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty())
    };
    let job = text("job");
    let owns = text("owns");
    let escalate = text("escalate_to");
    if job.is_none() && owns.is_none() && escalate.is_none() {
        return None;
    }
    let mut note = String::from("Your role on this team:");
    if let Some(j) = job {
        note.push_str(&format!("\n- Job: {j}"));
    }
    if let Some(o) = owns {
        note.push_str(&format!(
            "\n- You own: {o}. Take this work on yourself without being asked twice."
        ));
    }
    if let Some(e) = escalate {
        note.push_str(&format!("\n- Escalate to {e} when something is outside your job, needs a decision you cannot make, or is blocked."));
    }
    Some(note)
}

async fn mark_run_failed(state: &ApiState, org_id: OrgId, run_id: Uuid) {
    let Ok(scope) = state.store.scope(org_id).await else {
        return;
    };
    if let Ok(Some(run)) = scope.runs().get(run_id).await
        && run.finished_at.is_none()
    {
        let _ = scope
            .runs()
            .update_state(run_id, RunState::Failed, run.tainted, Some(Utc::now()))
            .await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_session_run(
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
    if let Some(active) = crate::steer::active_run(scope, session.id).await? {
        append_audit(scope, principal, "run.steered", &active.id.to_string()).await?;
        return Ok(PostMessageResp {
            message_id: msg.id,
            run_id: active.id,
            seq: msg.seq,
        });
    }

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
        tainted: false,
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

async fn post_message(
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

async fn get_run(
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

async fn cancel_run(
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
async fn pause_run(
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
async fn resume_run(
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
    let executing = match state.run_cancels.lock().await.get(&run_id) {
        Some(token) => {
            token.cancel();
            true
        }
        None => false,
    };
    // A paused run has no executor; it is simply marked cancelled. The pause goes with it.
    let _ = scope.run_pauses().resume(run_id).await;
    if !receipts::is_finished(run.state) {
        let now = Utc::now();
        scope
            .runs()
            .update_state(run_id, RunState::Cancelled, run.tainted, Some(now))
            .await?;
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
    }
    // An executor writes the receipt itself, after its last step is recorded.
    if !executing {
        receipts::settle_quietly(scope, &gov.automation, run_id).await;
        tasks::report_quietly(scope, run_id).await;
    }
    Ok(run)
}

async fn list_usage(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<UsageRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.usage().list_org(200).await?;
    Ok(Json(rows))
}

#[derive(Debug, Deserialize)]
struct UpsertBudgetReq {
    id: Option<Uuid>,
    scope: String,
    scope_id: Option<Uuid>,
    period: String,
    cap_micro_eur: i64,
    on_cap: String,
}

#[derive(Debug, Serialize)]
struct LabelledBudgetView {
    id: Uuid,
    org_id: OrgId,
    scope: String,
    scope_id: Option<Uuid>,
    period: String,
    cap_micro_eur: i64,
    cap_figure_kind: &'static str,
    spent_micro_eur: i64,
    spent_figure_kind: &'static str,
    reserved_micro_eur: i64,
    remaining_micro_eur: i64,
    on_cap: String,
}

impl From<BudgetRecord> for LabelledBudgetView {
    fn from(b: BudgetRecord) -> Self {
        let remaining = (b.cap_micro_eur - b.spent_micro_eur - b.reserved_micro_eur).max(0);
        Self {
            id: b.id,
            org_id: b.org_id,
            scope: b.scope,
            scope_id: b.scope_id,
            period: b.period,
            cap_micro_eur: b.cap_micro_eur,
            cap_figure_kind: "computed",
            spent_micro_eur: b.spent_micro_eur,
            spent_figure_kind: "computed",
            reserved_micro_eur: b.reserved_micro_eur,
            remaining_micro_eur: remaining,
            on_cap: b.on_cap,
        }
    }
}

async fn list_budgets(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<LabelledBudgetView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.budgets().list().await?;
    Ok(Json(
        rows.into_iter().map(LabelledBudgetView::from).collect(),
    ))
}

async fn upsert_budget(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<UpsertBudgetReq>,
) -> Result<(StatusCode, Json<LabelledBudgetView>), ApiError> {
    if !matches!(req.scope.as_str(), "org" | "bot" | "session") {
        return Err(ApiError::bad_request("scope must be org, bot, or session"));
    }
    if !matches!(req.period.as_str(), "daily" | "monthly" | "total") {
        return Err(ApiError::bad_request(
            "period must be daily, monthly, or total",
        ));
    }
    if !matches!(req.on_cap.as_str(), "stop" | "ask" | "degrade") {
        return Err(ApiError::bad_request(
            "on_cap must be stop, ask, or degrade",
        ));
    }
    if req.cap_micro_eur < 0 {
        return Err(ApiError::bad_request("cap_micro_eur must be non-negative"));
    }

    let (principal, scope) = authenticate(&state, &headers).await?;
    let id = req.id.unwrap_or_else(Uuid::new_v4);
    let existing = scope.budgets().get(id).await?;
    let rec = BudgetRecord {
        id,
        org_id: principal.org_id,
        scope: req.scope,
        scope_id: req.scope_id,
        period: req.period,
        cap_micro_eur: req.cap_micro_eur,
        spent_micro_eur: existing.as_ref().map_or(0, |b| b.spent_micro_eur),
        reserved_micro_eur: existing.as_ref().map_or(0, |b| b.reserved_micro_eur),
        on_cap: req.on_cap,
    };
    scope.budgets().upsert(rec.clone()).await?;
    append_audit(&*scope, &principal, "budget.upsert", &rec.id.to_string()).await?;
    Ok((StatusCode::CREATED, Json(LabelledBudgetView::from(rec))))
}

async fn set_usage_fallback(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(chain): Json<StoredFallbackChain>,
) -> Result<Json<StoredFallbackChain>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    gov.fallback_chains
        .lock()
        .await
        .insert(principal.org_id, chain.clone());
    append_audit(
        &*scope,
        &principal,
        "usage.fallback.set",
        &format!("approved={},len={}", chain.user_approved, chain.chain.len()),
    )
    .await?;
    Ok(Json(chain))
}

async fn get_usage_limits(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let budgets: Vec<LabelledBudgetView> = scope
        .budgets()
        .list()
        .await?
        .into_iter()
        .map(LabelledBudgetView::from)
        .collect();
    // Summed by the store over every record. `list_org` is capped, so totals taken from it were
    // silently short for an org with more rows than the cap.
    let totals = scope.usage().totals().await?;
    let fallback_chain = gov
        .fallback_chains
        .lock()
        .await
        .get(&principal.org_id)
        .cloned()
        .unwrap_or_default();

    Ok(Json(json!({
        "budgets": budgets,
        "usage_summary": {
            "total_records": totals.total_records,
            "total_cost_micro_eur": totals.total_cost_micro_eur,
            "cost_figure_kind": "estimated",
        },
        "fallback_chain": fallback_chain,
    })))
}

#[derive(Debug, Deserialize)]
struct RequestErasureBody {
    subject_id: Option<Uuid>,
}

async fn request_erasure(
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

async fn list_approvals(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ApprovalView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.approvals().list_pending().await?;
    Ok(Json(ApprovalView::with_bots(&*scope, rows).await?))
}

async fn get_approval(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
) -> Result<Json<ApprovalView>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let row = scope
        .approvals()
        .get(approval_id)
        .await?
        .ok_or_else(|| ApiError::not_found("approval not found"))?;
    let mut views = ApprovalView::with_bots(&*scope, vec![row]).await?;
    Ok(Json(views.remove(0)))
}

/// What approving would do to one of the person's own files: the lines it would change. Kept in
/// memory only, so it is gone after a restart (and the approval then shows no preview).
async fn get_approval_preview(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let row = scope
        .approvals()
        .get(approval_id)
        .await?
        .ok_or_else(|| ApiError::not_found("approval not found"))?;
    let preview = gov.local_files.preview(&row.request_hash);
    Ok(Json(serde_json::json!({ "preview": preview })))
}

async fn decide_approval(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
    Json(req): Json<DecideApprovalReq>,
) -> Result<Json<ApprovalView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let existing = scope
        .approvals()
        .get(approval_id)
        .await?
        .ok_or_else(|| ApiError::not_found("approval not found"))?;

    let expected_hash = match req.request_hash_hex.as_deref() {
        Some(h) => {
            let decoded = hex::decode(h.trim())
                .map_err(|_| ApiError::bad_request("invalid request_hash_hex"))?;
            let arr: [u8; 32] = decoded
                .try_into()
                .map_err(|_| ApiError::bad_request("request_hash_hex must be 32 bytes"))?;
            arr
        }
        None => existing.request_hash,
    };

    // Overwriting or deleting the person's own files is approved one action at a time (011).
    if req.approve
        && req.scope != "once"
        && crate::local_files::one_at_a_time(&existing.summary, &existing.risk_class)
    {
        return Err(ApiError::bad_request(
            "Replacing or deleting your files is approved one action at a time.",
        ));
    }
    let always_target = req
        .tool_glob
        .as_deref()
        .map(|tg| (tg, req.origin_matcher.as_deref()));
    let decided = ApprovalService::decide_approval(
        &*scope,
        approval_id,
        req.approve,
        &req.scope,
        &gov.signer,
        principal.subject_id,
        expected_hash,
        always_target,
        Utc::now(),
    )
    .await
    .map_err(|e| match e {
        uggla_approvals::error::ApprovalsError::Conflict(m) => {
            ApiError::new(StatusCode::CONFLICT, m)
        }
        uggla_approvals::error::ApprovalsError::InvalidInput(m) => ApiError::bad_request(m),
        other => ApiError::internal(other.to_string()),
    })?;

    // A harness waiting on this decision reads it and carries on with its own turn.
    if let Some(run) = scope.runs().get(decided.run_id).await?
        && run.state == RunState::SuspendedApproval
        && !gov.harnesses.owns_run(run.id)
    {
        if req.approve {
            let Some(model) = run_model(&gov, &*scope, &run).await else {
                return Err(ApiError::internal("cannot tell which model the run used"));
            };
            // Claim before queueing, so recovery cannot start the run a second time.
            // `false` means another executor already holds it and will carry on.
            let claimed = scope
                .runs()
                .claim(run.id, &gov.worker_id, Utc::now(), RUN_LEASE_SECS)
                .await?;
            scope
                .runs()
                .update_state(run.id, RunState::Queued, run.tainted, None)
                .await?;
            if claimed {
                spawn_run_execution(
                    state.clone(),
                    Arc::clone(&gov),
                    principal,
                    run.session_id,
                    run.id,
                    model,
                )
                .await;
            }
        } else {
            scope
                .runs()
                .update_state(run.id, RunState::Cancelled, run.tainted, Some(Utc::now()))
                .await?;
            // Without this the chat would go on showing the run as working.
            let _ = state
                .ws_hub
                .publish(
                    run.session_id,
                    AgentEvent::RunState {
                        run_id: run.id,
                        state: RunState::Cancelled,
                        reason: Some("approval_denied".into()),
                    },
                )
                .await;
            receipts::settle_quietly(&*scope, &gov.automation, run.id).await;
            tasks::report_quietly(&*scope, run.id).await;
        }
    }

    Ok(Json(ApprovalView::from(decided)))
}

fn map_vault_err(err: VaultError) -> ApiError {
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

async fn list_secrets(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SecretMetadataRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.secrets().list().await?;
    Ok(Json(rows))
}

async fn put_secret(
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

async fn grant_secret(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(secret_id): Path<Uuid>,
    Json(req): Json<GrantSecretReq>,
) -> Result<(StatusCode, Json<SecretGrantRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let grant = gov
        .vault
        .grant_secret(
            &*scope,
            secret_id,
            req.bot_id,
            principal.subject_id,
            Utc::now(),
        )
        .await
        .map_err(map_vault_err)?;
    Ok((StatusCode::CREATED, Json(grant)))
}

async fn revoke_secret_grant(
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

async fn list_connectors(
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

async fn install_connector_handler(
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

async fn connect_connector_handler(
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

async fn revoke_connector_handler(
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

async fn grant_connector_handler(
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

async fn revoke_connector_grant_handler(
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

async fn grant_bot_connector_handler(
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
async fn undo_write_handler(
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

const MODEL_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(300);

#[derive(Serialize)]
pub struct ModelsView {
    pub provider: ProviderKind,
    pub models: Vec<uggla_llm::ModelInfo>,
    /// What a new bot should use: `UGGLA_LLM_MODEL` when set and the provider comes from the
    /// environment, else the provider's first model.
    pub default_model: Option<String>,
    /// The provider answered with a list. False when it cannot list models or could not be
    /// reached, in which case the person types a model id.
    pub detected: bool,
}

#[derive(Deserialize)]
struct ModelsQuery {
    #[serde(default)]
    refresh: bool,
}

/// Puts the configured default first in the list when the provider's list leaves it out (DeepSeek
/// lists only some of the ids it accepts), so the model picker can show the model bots use.
fn with_default_model(
    mut models: Vec<uggla_llm::ModelInfo>,
    default_model: Option<&str>,
) -> Vec<uggla_llm::ModelInfo> {
    if let Some(id) = default_model
        && !models.is_empty()
        && !models.iter().any(|m| m.id == id)
    {
        models.insert(
            0,
            uggla_llm::ModelInfo {
                id: id.to_string(),
                name: None,
            },
        );
    }
    models
}

/// The model a new bot starts with. `UGGLA_LLM_MODEL` names a model of the environment's
/// provider; once a provider is chosen in the app that model may not exist there, so the new
/// provider's own first model is used instead.
fn default_model_for(
    env_model: Option<&str>,
    chosen_in_app: bool,
    models: &[uggla_llm::ModelInfo],
) -> Option<String> {
    env_model
        .map(str::trim)
        .filter(|m| !m.is_empty() && !chosen_in_app)
        .map(str::to_string)
        .or_else(|| models.first().map(|m| m.id.clone()))
}

#[cfg(test)]
mod with_default_model_tests {
    use super::{default_model_for, with_default_model};
    use uggla_llm::ModelInfo;

    fn info(id: &str) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            name: None,
        }
    }

    #[test]
    fn adds_a_missing_default_first() {
        let out = with_default_model(vec![info("deepseek-flash")], Some("deepseek-chat"));
        let ids: Vec<_> = out.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["deepseek-chat", "deepseek-flash"]);
    }

    #[test]
    fn leaves_a_listed_default_and_an_empty_list_alone() {
        assert_eq!(
            with_default_model(vec![info("a"), info("b")], Some("b")).len(),
            2
        );
        // An empty list means listing failed; the picker then asks for a typed id.
        assert!(with_default_model(Vec::new(), Some("x")).is_empty());
    }

    #[test]
    fn the_environment_model_counts_only_for_the_environment_provider() {
        let local = [info("qwen3-coder"), info("llama-3.1")];
        // Provider from the environment: its configured model is the default.
        assert_eq!(
            default_model_for(Some("deepseek-flash"), false, &local).as_deref(),
            Some("deepseek-flash")
        );
        // A provider chosen in the app: the environment's model is ignored.
        assert_eq!(
            default_model_for(Some("deepseek-flash"), true, &local).as_deref(),
            Some("qwen3-coder")
        );
        // Unset or blank: the provider's first model.
        assert_eq!(
            default_model_for(Some("  "), false, &local).as_deref(),
            Some("qwen3-coder")
        );
        assert_eq!(default_model_for(None, false, &[]), None);
    }
}

async fn list_models_handler(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<ModelsQuery>,
) -> Result<Json<ModelsView>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let cached = {
        let guard = gov.model_cache.lock().await;
        guard
            .as_ref()
            .filter(|(at, _)| !q.refresh && at.elapsed() < MODEL_CACHE_TTL)
            .map(|(_, models)| models.clone())
    };
    let models = match cached {
        Some(models) => models,
        None => match state.provider.list_models().await {
            Ok(models) => {
                *gov.model_cache.lock().await = Some((std::time::Instant::now(), models.clone()));
                models
            }
            // Not being able to list is not an error for the person: they can type an id.
            Err(_) => Vec::new(),
        },
    };
    let chosen_in_app = match &gov.model_settings {
        Some(settings) => settings.is_saved().await,
        None => false,
    };
    let env_model = std::env::var("UGGLA_LLM_MODEL").ok();
    let default_model = default_model_for(env_model.as_deref(), chosen_in_app, &models);
    let models = with_default_model(models, default_model.as_deref());
    Ok(Json(ModelsView {
        provider: state.provider.kind(),
        detected: !models.is_empty(),
        models,
        default_model,
    }))
}

async fn get_policy_lock(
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

async fn publish_lease_state(
    state: &ApiState,
    scope: &dyn OrgScope,
    sandbox_id: Uuid,
    lease: Option<&ControlLeaseRecord>,
) {
    let Ok(Some(sbx)) = scope.sandboxes().get(SandboxId(sandbox_id)).await else {
        return;
    };
    let Ok(sessions) = scope.sessions().list_by_bot(sbx.bot_id, 50, 0).await else {
        return;
    };
    for s in sessions {
        let _ = state
            .ws_hub
            .publish(
                s.id,
                AgentEvent::LeaseState {
                    sandbox_id,
                    lease_id: lease.map(|l| l.id),
                    holder_subject: lease.map(|l| l.holder_subject.0),
                    expires_at: lease.map(|l| l.expires_at.to_rfc3339()),
                },
            )
            .await;
    }
}

/// A bot's computer has the bot's id. A lease refers to its record, so create it first.
async fn register_bot_sandbox(
    scope: &dyn OrgScope,
    org_id: OrgId,
    bot_id: Uuid,
) -> Result<(), ApiError> {
    let sandbox_id = SandboxId(bot_id);
    if scope.sandboxes().get(sandbox_id).await?.is_none()
        && scope.bots().get(bot_id).await?.is_some()
    {
        scope
            .sandboxes()
            .upsert(SandboxRecord {
                id: sandbox_id,
                org_id,
                bot_id,
                driver: "container".into(),
                state: "active".into(),
                host_ref: None,
                created_at: Utc::now(),
            })
            .await?;
    }
    Ok(())
}

async fn acquire_lease(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(sandbox_id): Path<Uuid>,
    Json(req): Json<AcquireLeaseReq>,
) -> Result<Json<ControlLeaseRecord>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    register_bot_sandbox(&*scope, principal.org_id, sandbox_id).await?;
    let lease = ControlLeaseService::acquire(
        &*scope,
        SandboxId(sandbox_id),
        principal.subject_id,
        ActorId(principal.subject_id.0),
        Utc::now(),
        req.ttl_secs
            .unwrap_or(DEFAULT_LEASE_TTL_SECS)
            .clamp(5, 3600),
    )
    .await?;
    publish_lease_state(&state, &*scope, sandbox_id, Some(&lease)).await;
    Ok(Json(lease))
}

async fn release_lease(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(sandbox_id): Path<Uuid>,
    Query(query): Query<LeaseDeleteQuery>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let lease_id = match query.lease_id {
        Some(id) => id,
        None => {
            scope
                .leases()
                .active_for_sandbox(SandboxId(sandbox_id), Utc::now())
                .await?
                .ok_or_else(|| ApiError::not_found("no active control lease for sandbox"))?
                .id
        }
    };
    let released = ControlLeaseService::release(
        &*scope,
        lease_id,
        SandboxId(sandbox_id),
        principal.subject_id,
        ActorId(principal.subject_id.0),
        "api_release",
        Utc::now(),
    )
    .await?;
    if !released {
        return Err(ApiError::forbidden("lease not held by caller"));
    }
    publish_lease_state(&state, &*scope, sandbox_id, None).await;
    // Runs that paused for this lease are now claimable.
    recover_runs(&state, &gov).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct SandboxStreamQuery {
    #[serde(default)]
    mode: String,
    lease_id: Option<Uuid>,
}

struct StoreLeaseAuthorizer {
    store: Arc<dyn Store>,
    org_id: OrgId,
}

#[async_trait]
impl LeaseAuthorizer for StoreLeaseAuthorizer {
    async fn is_holder_active(
        &self,
        sandbox_id: SandboxId,
        lease_id: Uuid,
        holder_subject: SubjectId,
    ) -> bool {
        let Ok(scope) = self.store.scope(self.org_id).await else {
            return false;
        };
        matches!(
            ControlLeaseService::active_holder(&*scope, sandbox_id, Utc::now()).await,
            Ok(Some(lease)) if lease.id == lease_id && lease.holder_subject == holder_subject
        )
    }
}

async fn authenticate_ws(state: &ApiState, headers: &HeaderMap) -> Result<AuthPrincipal, ApiError> {
    if !origin_allowed(headers.get(header::ORIGIN), &state.allowed_origins) {
        return Err(ApiError::forbidden("origin not permitted"));
    }
    let (principal, _scope) = authenticate(state, headers).await?;
    Ok(principal)
}

async fn sandbox_stream_upgrade(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(sandbox_id): Path<Uuid>,
    Query(query): Query<SandboxStreamQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let principal = authenticate_ws(&state, &headers).await?;
    let mode = if query.mode.eq_ignore_ascii_case("control") {
        let lease_id = query
            .lease_id
            .ok_or_else(|| ApiError::bad_request("lease_id required for control stream"))?;
        StreamMode::Control {
            lease_id,
            holder_subject: principal.subject_id,
        }
    } else {
        StreamMode::ViewOnly
    };
    // A sandbox is a bot's computer, so the bot must belong to the caller's organisation.
    let scope = state.store.scope(principal.org_id).await?;
    let sandboxes = match &gov.sandboxes {
        Some(manager) if scope.bots().get(sandbox_id).await?.is_some() => Some(Arc::clone(manager)),
        _ => None,
    };
    Ok(ws.on_upgrade(move |socket| {
        handle_sandbox_stream(
            state,
            sandboxes,
            principal,
            SandboxId(sandbox_id),
            mode,
            socket,
            SandboxSocket::Screen,
        )
    }))
}

async fn sandbox_terminal_upgrade(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(sandbox_id): Path<Uuid>,
    Query(query): Query<SandboxStreamQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let principal = authenticate_ws(&state, &headers).await?;
    // A sandbox is a bot's computer, so the bot must belong to the caller's organisation.
    let scope = state.store.scope(principal.org_id).await?;
    let terminal = match &gov.sandboxes {
        Some(manager) if scope.bots().get(sandbox_id).await?.is_some() => Some(Arc::clone(manager)),
        _ => None,
    };
    let mode = match query.lease_id {
        Some(lease_id) => StreamMode::Control {
            lease_id,
            holder_subject: principal.subject_id,
        },
        None => StreamMode::ViewOnly,
    };
    Ok(ws.on_upgrade(move |socket| {
        handle_sandbox_stream(
            state,
            terminal,
            principal,
            SandboxId(sandbox_id),
            mode,
            socket,
            SandboxSocket::Terminal,
        )
    }))
}

/// Which Live View socket a connection is. The screen socket sends browser frames and takes
/// pointer and key input; the terminal socket sends what the bot ran (replayed on connect) and
/// runs the interactive terminal a person types into once they hold the control lease. Before,
/// both sockets opened their own terminal and neither carried the bot's commands, so the tab
/// showed a doubled empty prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SandboxSocket {
    Screen,
    Terminal,
}

/// Whether `principal` holds the control lease right now. The terminal socket is opened
/// before the lease is taken, so its input is checked against the current lease.
async fn lease_mode(
    state: &ApiState,
    principal: &AuthPrincipal,
    sandbox_id: SandboxId,
) -> Option<StreamMode> {
    let scope = state.store.scope(principal.org_id).await.ok()?;
    let lease = scope
        .leases()
        .active_for_sandbox(sandbox_id, Utc::now())
        .await
        .ok()??;
    (lease.holder_subject == principal.subject_id).then_some(StreamMode::Control {
        lease_id: lease.id,
        holder_subject: principal.subject_id,
    })
}

/// Where Live View's screen comes from. Kept behind a trait so the choice of source can be
/// tested without a bot computer.
#[async_trait]
trait ScreenSources: Send + Sync {
    async fn desktop(
        &self,
        force: bool,
    ) -> Result<DesktopScreen, uggla_sandbox::driver::DriverError>;
    async fn browser_png(&self) -> Result<Vec<u8>, uggla_sandbox::driver::DriverError>;
}

struct SandboxScreens<'a> {
    manager: &'a SandboxManager,
    sandbox_id: SandboxId,
}

#[async_trait]
impl ScreenSources for SandboxScreens<'_> {
    async fn desktop(
        &self,
        force: bool,
    ) -> Result<DesktopScreen, uggla_sandbox::driver::DriverError> {
        self.manager
            .driver()
            .desktop_screenshot(self.sandbox_id, force)
            .await
    }

    async fn browser_png(&self) -> Result<Vec<u8>, uggla_sandbox::driver::DriverError> {
        self.manager.driver().screenshot(self.sandbox_id).await
    }
}

/// Where a person's take-control input can go. Kept behind a trait so routing can be tested
/// without a bot computer.
#[async_trait]
trait DisplayInput: Send + Sync {
    async fn browser(
        &self,
        msg: &StreamClientMessage,
    ) -> Result<(), uggla_sandbox::driver::DriverError>;
    async fn desktop(
        &self,
        msg: &StreamClientMessage,
    ) -> Result<(), uggla_sandbox::driver::DriverError>;
    /// Lets go of every key and button still held on the desktop.
    async fn release_desktop(&self) -> Result<(), uggla_sandbox::driver::DriverError>;
}

#[async_trait]
impl DisplayInput for SandboxScreens<'_> {
    async fn browser(
        &self,
        msg: &StreamClientMessage,
    ) -> Result<(), uggla_sandbox::driver::DriverError> {
        let driver = self.manager.driver();
        match msg {
            StreamClientMessage::Pointer { x, y, button } => {
                driver
                    .browser_input_pointer(self.sandbox_id, *x, *y, *button)
                    .await
            }
            StreamClientMessage::Key { key, pressed } => {
                driver
                    .browser_input_key(self.sandbox_id, key, *pressed)
                    .await
            }
            StreamClientMessage::Scroll { dx, dy } => {
                driver.browser_input_scroll(self.sandbox_id, *dx, *dy).await
            }
            _ => Ok(()),
        }
    }

    async fn desktop(
        &self,
        msg: &StreamClientMessage,
    ) -> Result<(), uggla_sandbox::driver::DriverError> {
        let driver = self.manager.driver();
        match msg {
            StreamClientMessage::Pointer { x, y, button } => {
                driver
                    .desktop_input_pointer(self.sandbox_id, *x, *y, *button)
                    .await
            }
            StreamClientMessage::Key { key, pressed } => {
                driver
                    .desktop_input_key(self.sandbox_id, key, *pressed)
                    .await
            }
            StreamClientMessage::Scroll { dx, dy } => {
                driver.desktop_input_scroll(self.sandbox_id, *dx, *dy).await
            }
            _ => Ok(()),
        }
    }

    async fn release_desktop(&self) -> Result<(), uggla_sandbox::driver::DriverError> {
        self.manager
            .driver()
            .desktop_input_release(self.sandbox_id)
            .await
    }
}

/// Sends input to the screen the person is looking at, and says which one got it. Before the
/// first frame nothing is on view yet, so input goes to the browser as it always has.
async fn route_input(
    shown: Option<ScreenSource>,
    msg: &StreamClientMessage,
    target: &dyn DisplayInput,
) -> Result<ScreenSource, uggla_sandbox::driver::DriverError> {
    if shown == Some(ScreenSource::Desktop) {
        target.desktop(msg).await?;
        Ok(ScreenSource::Desktop)
    } else {
        target.browser(msg).await?;
        Ok(ScreenSource::Browser)
    }
}

/// Whether this socket's person still holds control: the same check input goes through.
async fn control_still_held(
    gw: &StreamGateway,
    state: &ApiState,
    principal: &AuthPrincipal,
    sandbox_id: SandboxId,
    mode: &StreamMode,
) -> bool {
    let current = lease_mode(state, principal, sandbox_id).await;
    let effective = current.as_ref().unwrap_or(mode);
    gw.authorize_input(
        sandbox_id,
        effective,
        &StreamClientMessage::Scroll { dx: 0, dy: 0 },
    )
    .await
    .is_ok()
}

/// Picks what one Live View socket shows: the whole desktop once the bot computer has one
/// running, the browser page otherwise, unless the person chose one. Frames are only passed on,
/// never kept beyond the last browser image (to skip resending an unchanged page).
#[derive(Default)]
struct ScreenPicker {
    shown: Option<ScreenSource>,
    /// The screen the person chose, or `None` to let the server pick.
    wanted: Option<ScreenSource>,
    last_png: Vec<u8>,
}

impl ScreenPicker {
    /// Records the person's choice. The next frame is sent whole, even if nothing changed.
    fn want(&mut self, source: Option<ScreenSource>) {
        self.wanted = source;
        self.shown = None;
        self.last_png.clear();
    }

    /// The next frame to send, or `None` when the screen has not changed.
    async fn next(&mut self, sources: &dyn ScreenSources) -> Option<ScreenFrame> {
        if self.wanted != Some(ScreenSource::Browser)
            && let Some(frame) = self.next_desktop(sources).await
        {
            return frame;
        }
        match sources.browser_png().await {
            Ok(png)
                if !png.is_empty()
                    && (png != self.last_png || self.shown != Some(ScreenSource::Browser)) =>
            {
                self.shown = Some(ScreenSource::Browser);
                self.last_png = png.clone();
                Some(ScreenFrame::browser_png(png))
            }
            _ => None,
        }
    }

    /// `Some` when the desktop answered (a frame, or "unchanged"); `None` to fall back to the
    /// browser page because no desktop is running or it could not be read.
    async fn next_desktop(&mut self, sources: &dyn ScreenSources) -> Option<Option<ScreenFrame>> {
        // A viewer that has not seen the desktop yet gets a whole frame, not "unchanged".
        let force = self.shown != Some(ScreenSource::Desktop);
        match sources.desktop(force).await {
            Ok(DesktopScreen::Frame(frame)) => {
                self.shown = Some(ScreenSource::Desktop);
                self.last_png.clear();
                Some(Some(ScreenFrame::desktop_jpeg(
                    frame.width,
                    frame.height,
                    frame.jpeg,
                )))
            }
            Ok(DesktopScreen::Unchanged) => Some(None),
            // No desktop (yet), or it could not be read: show the browser.
            Ok(DesktopScreen::NotRunning) | Err(_) => None,
        }
    }

    /// After input, the next browser frame is sent even if the page looks the same.
    fn input_sent(&mut self) {
        self.last_png.clear();
    }
}

/// What one turn of the stream loop sends: a JSON message, or a binary screen frame.
enum StreamOut {
    Json(StreamServerMessage),
    Frame(ScreenFrame),
}

async fn forward_display_input(
    state: &ApiState,
    principal: &AuthPrincipal,
    manager: &SandboxManager,
    sandbox_id: SandboxId,
    client_msg: StreamClientMessage,
    picker: &mut ScreenPicker,
    desktop_input: &mut bool,
) -> StreamOut {
    let screens = SandboxScreens {
        manager,
        sandbox_id,
    };
    match route_input(picker.shown, &client_msg, &screens).await {
        Ok(ScreenSource::Desktop) => *desktop_input = true,
        Ok(ScreenSource::Browser) => {}
        Err(e) => {
            return StreamOut::Json(StreamServerMessage::Error {
                message: e.to_string(),
            });
        }
    }
    // Which key or where is never recorded, only that the person sent input.
    if let Ok(scope) = state.store.scope(principal.org_id).await {
        let _ = append_audit(
            &*scope,
            principal,
            "stream.control.input",
            &sandbox_id.to_string(),
        )
        .await;
    }
    picker.input_sent();
    match picker.next(&screens).await {
        Some(frame) => StreamOut::Frame(frame),
        None => StreamOut::Json(StreamServerMessage::Pong),
    }
}

async fn handle_sandbox_stream(
    state: ApiState,
    terminal: Option<Arc<SandboxManager>>,
    principal: AuthPrincipal,
    sandbox_id: SandboxId,
    mode: StreamMode,
    socket: WebSocket,
    kind: SandboxSocket,
) {
    let gw = StreamGateway::new(Arc::new(StoreLeaseAuthorizer {
        store: Arc::clone(&state.store),
        org_id: principal.org_id,
    }));
    let (mut sender, mut receiver) = socket.split();
    let pty = Uuid::new_v4();
    let sandbox_mgr = terminal;
    let pty_mgr = match sandbox_mgr
        .as_ref()
        .filter(|_| kind == SandboxSocket::Terminal)
    {
        Some(manager) => match async {
            let scope = state
                .store
                .scope(principal.org_id)
                .await
                .map_err(|e| uggla_sandbox::driver::DriverError::Runtime(e.to_string()))?;
            manager.prepare(&*scope, sandbox_id.0).await?;
            manager.ensure(sandbox_id.0).await
        }
        .await
        {
            Ok(id) => manager
                .driver()
                .pty_open(id, pty)
                .await
                .map(|()| Arc::clone(manager)),
            Err(e) => Err(e),
        }
        .map_err(|e| tracing::warn!(err = %e, "cannot open a sandbox terminal"))
        .ok(),
        None => None,
    };
    if sandbox_mgr.is_some() {
        let status_text = if matches!(mode, StreamMode::Control { .. }) {
            "Human control active (bot paused)"
        } else {
            "Live view connected (view-only; take control to type or click)"
        };
        if let Ok(raw) = serde_json::to_string(&StreamServerMessage::StatusLine {
            text: status_text.into(),
        }) {
            let _ = sender.send(AxumWsMsg::Text(raw.into())).await;
        }
    }
    let mut picker = ScreenPicker::default();
    // Set once this socket has sent desktop input: keys it pressed may still be down, so they
    // are let go of when control ends or the socket closes.
    let mut desktop_input = false;
    let mut lease_check = 0u32;
    // The bot's own commands, for the terminal socket: everything still kept, then what follows.
    let activity_mgr = sandbox_mgr
        .clone()
        .filter(|_| kind == SandboxSocket::Terminal);
    let mut activity_cursor: Option<u64> = None;
    let mut output = tokio::time::interval(std::time::Duration::from_millis(150));
    output.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut screen_tick = tokio::time::interval(std::time::Duration::from_millis(250));
    screen_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let reply = tokio::select! {
            _ = output.tick(), if pty_mgr.is_some() || activity_mgr.is_some() => {
                let mut data = Vec::new();
                if let Some(manager) = &activity_mgr {
                    let (bytes, next) = manager.activity_since(sandbox_id.0, activity_cursor).await;
                    activity_cursor = Some(next);
                    data.extend(bytes);
                }
                if let Some(manager) = &pty_mgr {
                    match manager.driver().pty_read(sandbox_id, pty).await {
                        Ok(bytes) => data.extend(bytes),
                        Err(_) => break,
                    }
                }
                if data.is_empty() {
                    continue;
                }
                StreamOut::Json(StreamServerMessage::TerminalOutput { session_id: pty, data })
            }
            _ = screen_tick.tick(), if sandbox_mgr.is_some() && kind == SandboxSocket::Screen => {
                let Some(manager) = &sandbox_mgr else { continue };
                // About once a second, while keys may be held: when the lease has ended (hand
                // back, release or expiry), let go of them so the bot does not inherit a held
                // Ctrl or Shift.
                if desktop_input {
                    lease_check = lease_check.wrapping_add(1);
                    if lease_check.is_multiple_of(4)
                        && !control_still_held(&gw, &state, &principal, sandbox_id, &mode).await
                    {
                        let screens = SandboxScreens { manager, sandbox_id };
                        if let Err(e) = screens.release_desktop().await {
                            tracing::warn!(err = %e, "cannot release held desktop keys");
                        }
                        desktop_input = false;
                    }
                }
                let sources = SandboxScreens { manager, sandbox_id };
                match picker.next(&sources).await {
                    Some(frame) => StreamOut::Frame(frame),
                    None => continue,
                }
            }
            inbound = receiver.next() => {
                let txt = match inbound {
                    Some(Ok(AxumWsMsg::Text(txt))) => txt,
                    Some(Ok(AxumWsMsg::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                StreamOut::Json(match serde_json::from_str::<StreamClientMessage>(&txt) {
                    Ok(StreamClientMessage::Close) => break,
                    Ok(StreamClientMessage::Ping) => StreamServerMessage::Pong,
                    // Choosing what to watch is not input: any viewer may, with or without
                    // control. Keys still held on the desktop are let go of when the person
                    // looks away from it, since their key-up would now go to the browser.
                    Ok(StreamClientMessage::ShowScreen { source }) => {
                        let Some(manager) = &sandbox_mgr else { continue };
                        let screens = SandboxScreens { manager, sandbox_id };
                        if desktop_input && source == Some(ScreenSource::Browser) {
                            if let Err(e) = screens.release_desktop().await {
                                tracing::warn!(err = %e, "cannot release held desktop keys");
                            }
                            desktop_input = false;
                        }
                        picker.want(source);
                        match picker.next(&screens).await {
                            Some(frame) => {
                                if sender
                                    .send(AxumWsMsg::Binary(frame.encode().into()))
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                                continue;
                            }
                            None => continue,
                        }
                    }
                    Ok(client_msg) => {
                        let current = lease_mode(&state, &principal, sandbox_id).await;
                        let effective = current.as_ref().unwrap_or(&mode);
                        if let Some(manager) = &sandbox_mgr {
                            manager.touch(sandbox_id.0).await;
                        }
                        match gw.authorize_input(sandbox_id, effective, &client_msg).await {
                            Err(e) => StreamServerMessage::Error { message: e.to_string() },
                            Ok(()) => match (&client_msg, &pty_mgr, &sandbox_mgr) {
                                (StreamClientMessage::TerminalInput { data, .. }, Some(manager), _) => {
                                    match manager.driver().pty_input(sandbox_id, pty, data.clone()).await {
                                        Ok(data) => StreamServerMessage::TerminalOutput {
                                            session_id: pty,
                                            data,
                                        },
                                        Err(e) => StreamServerMessage::Error { message: e.to_string() },
                                    }
                                }
                                (StreamClientMessage::TerminalInput { .. }, None, _) => {
                                    StreamServerMessage::Error {
                                        message: "no sandbox terminal is available".into(),
                                    }
                                }
                                (
                                    StreamClientMessage::Pointer { .. }
                                    | StreamClientMessage::Key { .. }
                                    | StreamClientMessage::Scroll { .. },
                                    _,
                                    Some(manager),
                                ) => {
                                    match forward_display_input(
                                        &state,
                                        &principal,
                                        manager,
                                        sandbox_id,
                                        client_msg,
                                        &mut picker,
                                        &mut desktop_input,
                                    )
                                    .await
                                    {
                                        StreamOut::Json(msg) => msg,
                                        StreamOut::Frame(frame) => {
                                            if sender
                                                .send(AxumWsMsg::Binary(frame.encode().into()))
                                                .await
                                                .is_err()
                                            {
                                                break;
                                            }
                                            continue;
                                        }
                                    }
                                }
                                _ => StreamServerMessage::Pong,
                            },
                        }
                    }
                    Err(e) => StreamServerMessage::Error {
                        message: format!("invalid stream frame: {e}"),
                    },
                })
            }
        };
        let sent = match reply {
            StreamOut::Json(msg) => match serde_json::to_string(&msg) {
                Ok(raw) => sender.send(AxumWsMsg::Text(raw.into())).await,
                Err(_) => continue,
            },
            // Binary, so an image costs its own size; the header names the source.
            StreamOut::Frame(frame) => sender.send(AxumWsMsg::Binary(frame.encode().into())).await,
        };
        if sent.is_err() {
            break;
        }
    }
    if let Some(manager) = sandbox_mgr.as_ref().filter(|_| desktop_input) {
        let screens = SandboxScreens {
            manager,
            sandbox_id,
        };
        if let Err(e) = screens.release_desktop().await {
            tracing::warn!(err = %e, "cannot release held desktop keys");
        }
    }
    if let Some(manager) = pty_mgr {
        let _ = manager.driver().pty_close(sandbox_id, pty).await;
    }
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

#[cfg(test)]
mod screen_picker_tests {
    use std::sync::Mutex;

    use super::*;
    use uggla_sandbox::driver::DriverError;
    use uggla_sandbox::stream::DesktopFrame;
    use uggla_sandbox::stream::ScreenFormat;

    /// A bot computer whose desktop and browser are set by the test. Records each `force`.
    #[derive(Default)]
    struct FakeScreens {
        desktop: Mutex<Option<DesktopFrame>>,
        desktop_fails: Mutex<bool>,
        png: Mutex<Vec<u8>>,
        forces: Mutex<Vec<bool>>,
        last_sent: Mutex<Option<DesktopFrame>>,
    }

    impl FakeScreens {
        fn browser(&self, png: &[u8]) {
            *self.png.lock().unwrap() = png.to_vec();
        }
        fn start_desktop(&self, fill: u8) {
            *self.desktop.lock().unwrap() = Some(DesktopFrame {
                width: 1280,
                height: 800,
                jpeg: vec![0xFF, 0xD8, fill],
            });
        }
        fn stop_desktop(&self) {
            *self.desktop.lock().unwrap() = None;
            *self.last_sent.lock().unwrap() = None;
        }
    }

    #[async_trait]
    impl ScreenSources for FakeScreens {
        async fn desktop(&self, force: bool) -> Result<DesktopScreen, DriverError> {
            self.forces.lock().unwrap().push(force);
            if *self.desktop_fails.lock().unwrap() {
                return Err(DriverError::Runtime("guest busy".into()));
            }
            let current = self.desktop.lock().unwrap().clone();
            let Some(frame) = current else {
                return Ok(DesktopScreen::NotRunning);
            };
            let mut last = self.last_sent.lock().unwrap();
            if !force && last.as_ref() == Some(&frame) {
                return Ok(DesktopScreen::Unchanged);
            }
            *last = Some(frame.clone());
            Ok(DesktopScreen::Frame(frame))
        }
        async fn browser_png(&self) -> Result<Vec<u8>, DriverError> {
            Ok(self.png.lock().unwrap().clone())
        }
    }

    #[tokio::test]
    async fn shows_the_browser_until_a_desktop_runs_then_the_desktop() {
        let screens = FakeScreens::default();
        let mut picker = ScreenPicker::default();
        screens.browser(b"page-1");

        let first = picker.next(&screens).await.unwrap();
        assert_eq!(first.source, ScreenSource::Browser);
        assert_eq!(first.format, ScreenFormat::Png);
        assert!(
            picker.next(&screens).await.is_none(),
            "unchanged page resent"
        );

        screens.start_desktop(1);
        let desk = picker.next(&screens).await.unwrap();
        assert_eq!(desk.source, ScreenSource::Desktop);
        assert_eq!(desk.format, ScreenFormat::Jpeg);
        assert_eq!((desk.width, desk.height), (1280, 800));
        assert!(
            picker.next(&screens).await.is_none(),
            "unchanged desktop resent"
        );

        // Only the first desktop request of a viewer is forced.
        let forces = screens.forces.lock().unwrap().clone();
        assert_eq!(forces, [true, true, true, false]);

        screens.start_desktop(2);
        assert_eq!(
            picker.next(&screens).await.unwrap().source,
            ScreenSource::Desktop
        );

        // The desktop goes away: the same page is shown again, labelled as the browser.
        screens.stop_desktop();
        let back = picker.next(&screens).await.unwrap();
        assert_eq!(back.source, ScreenSource::Browser);
        assert_eq!(back.image, b"page-1");
    }

    #[tokio::test]
    async fn the_person_can_choose_the_browser_or_the_desktop() {
        let screens = FakeScreens::default();
        let mut picker = ScreenPicker::default();
        screens.browser(b"page-1");
        screens.start_desktop(1);
        assert_eq!(
            picker.next(&screens).await.unwrap().source,
            ScreenSource::Desktop
        );

        // The browser page, although a desktop runs. The desktop is not even asked.
        picker.want(Some(ScreenSource::Browser));
        let asked = screens.forces.lock().unwrap().len();
        let page = picker.next(&screens).await.unwrap();
        assert_eq!(page.source, ScreenSource::Browser);
        assert_eq!(screens.forces.lock().unwrap().len(), asked);
        assert!(picker.next(&screens).await.is_none());

        // Back to the desktop: a whole frame, not "unchanged".
        picker.want(Some(ScreenSource::Desktop));
        let desk = picker.next(&screens).await.unwrap();
        assert_eq!(desk.source, ScreenSource::Desktop);
        assert_eq!(screens.forces.lock().unwrap().last(), Some(&true));

        // Asking for the desktop when none runs still shows something: the browser page.
        screens.stop_desktop();
        picker.want(Some(ScreenSource::Desktop));
        assert_eq!(
            picker.next(&screens).await.unwrap().source,
            ScreenSource::Browser
        );

        // And input follows what is on view.
        picker.want(Some(ScreenSource::Browser));
        let _ = picker.next(&screens).await;
        assert_eq!(picker.shown, Some(ScreenSource::Browser));
    }

    #[tokio::test]
    async fn a_desktop_that_cannot_be_read_falls_back_to_the_browser() {
        let screens = FakeScreens::default();
        screens.browser(b"page");
        *screens.desktop_fails.lock().unwrap() = true;
        let mut picker = ScreenPicker::default();
        assert_eq!(
            picker.next(&screens).await.unwrap().source,
            ScreenSource::Browser
        );
    }

    #[tokio::test]
    async fn an_empty_browser_and_no_desktop_send_nothing() {
        let screens = FakeScreens::default();
        let mut picker = ScreenPicker::default();
        assert!(picker.next(&screens).await.is_none());
    }

    #[tokio::test]
    async fn input_makes_the_next_browser_frame_go_out_even_if_unchanged() {
        let screens = FakeScreens::default();
        screens.browser(b"page");
        let mut picker = ScreenPicker::default();
        assert!(picker.next(&screens).await.is_some());
        assert!(picker.next(&screens).await.is_none());
        picker.input_sent();
        assert!(picker.next(&screens).await.is_some());
    }

    /// Records where each piece of input went.
    #[derive(Default)]
    struct FakeInput {
        sent: Mutex<Vec<(&'static str, StreamClientMessage)>>,
        releases: Mutex<u32>,
    }

    #[async_trait]
    impl DisplayInput for FakeInput {
        async fn browser(&self, msg: &StreamClientMessage) -> Result<(), DriverError> {
            self.sent.lock().unwrap().push(("browser", msg.clone()));
            Ok(())
        }
        async fn desktop(&self, msg: &StreamClientMessage) -> Result<(), DriverError> {
            self.sent.lock().unwrap().push(("desktop", msg.clone()));
            Ok(())
        }
        async fn release_desktop(&self) -> Result<(), DriverError> {
            *self.releases.lock().unwrap() += 1;
            Ok(())
        }
    }

    #[tokio::test]
    async fn input_goes_to_the_screen_on_view() {
        let input = FakeInput::default();
        let click = StreamClientMessage::Pointer {
            x: 10,
            y: 20,
            button: 2,
        };
        let key = StreamClientMessage::Key {
            key: "Control".into(),
            pressed: true,
        };
        assert_eq!(
            route_input(Some(ScreenSource::Desktop), &click, &input)
                .await
                .unwrap(),
            ScreenSource::Desktop
        );
        assert_eq!(
            route_input(Some(ScreenSource::Desktop), &key, &input)
                .await
                .unwrap(),
            ScreenSource::Desktop
        );
        assert_eq!(
            route_input(Some(ScreenSource::Browser), &click, &input)
                .await
                .unwrap(),
            ScreenSource::Browser
        );
        // Before the first frame, input goes to the browser as it always has.
        assert_eq!(
            route_input(None, &click, &input).await.unwrap(),
            ScreenSource::Browser
        );
        let sent = input.sent.lock().unwrap();
        let places: Vec<_> = sent.iter().map(|(p, _)| *p).collect();
        assert_eq!(places, ["desktop", "desktop", "browser", "browser"]);
        assert_eq!(sent[0].1, click);
        assert_eq!(sent[1].1, key);
    }
}
