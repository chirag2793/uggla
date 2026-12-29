use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uggla_approvals::policy::{
    InitiatorKind, PolicyDecision, PolicyEffect, PolicyInput, RiskClass, evaluate,
};
use uggla_core::{ActorId, Edition, OrgId, SubjectId};
use uggla_llm::{ToolCall, ToolDefinition};
use uggla_mcp::{
    AuthKind, ClassifiedToolRisk, Connector, ConnectorContext, ConnectorEgressGuard,
    ConnectorManifest, ConnectorRateLimiter, McpError, RateLimitKey, RemoteMcpConnector,
    authorize_and_audit_tool_call, classify_tool_risk, load_oauth_tokens, refresh_oauth_token,
    sanitize_tool_description,
};
use uggla_search::{SearchQuery, SwappableSearchRegistry};
use uggla_store::{
    ConnectorInstallRecord, ConnectorInstallState, ConnectorListingRecord, ConnectorTrust,
    NewAudit, OrgScope, PolicyRuleRecord, RunRecord, Store, audit,
};
use uggla_vault::{SecretBytes, VaultService};
use uuid::Uuid;

use crate::agent_loop::{ToolExecutor, ToolOutput};
use uggla_agent_types::error::AgentError;

/// What to do with a connector's token before a call.
#[derive(Debug, PartialEq, Eq)]
enum TokenAction {
    /// Still good, or one that never expires.
    Use,
    /// Expired or about to, and it can be renewed without asking the person.
    Refresh,
    /// Expired and there is nothing to renew it with.
    Reconnect,
}

fn token_action(bundle: &uggla_mcp::OAuthTokenBundle, now: DateTime<Utc>) -> TokenAction {
    if !bundle.expires_within(now, chrono::Duration::seconds(REFRESH_MARGIN_SECS)) {
        TokenAction::Use
    } else if bundle.app.is_some() && bundle.refresh_token.is_some() {
        TokenAction::Refresh
    } else if bundle.expires_at.is_some_and(|at| at <= now) {
        // Nothing to refresh with. A token only about to expire may still work for this call, so
        // that case goes ahead and the provider decides.
        TokenAction::Reconnect
    } else {
        TokenAction::Use
    }
}

fn reconnect_needed() -> AgentError {
    AgentError::ToolFailed(
        "the connector's sign-in expired; ask the person to press Connect again".into(),
    )
}

/// A token this close to expiring is refreshed before the call rather than during it.
const REFRESH_MARGIN_SECS: i64 = 60;

/// Resolved execution target for a tool call.
pub enum DispatchTarget {
    Connector {
        connector_id: String,
        tool_name: String,
        connector: Arc<dyn Connector>,
    },
    Search {
        provider_id: Option<String>,
    },
}

/// Prepared connector call after classification, policy/grant authorization, and rate-limit check.
pub struct PreparedConnectorCall {
    pub install: ConnectorInstallRecord,
    pub listing: ConnectorListingRecord,
    pub classified: ClassifiedToolRisk,
    pub connector: Arc<dyn Connector>,
    pub connector_id: String,
    pub tool_name: String,
    pub decision: PolicyDecision,
}

/// Result of attempting to authorize a connector tool call before execution.
pub enum ConnectorAuthOutcome {
    Authorized(Box<PreparedConnectorCall>),
    ApprovalRequired {
        risk_class: RiskClass,
        origin: Option<String>,
        reason: String,
    },
}

/// Runtime context for dispatching governed MCP connector and search tool calls.
#[derive(Clone)]
pub struct ConnectorDispatchContext {
    pub connectors: HashMap<String, Arc<dyn Connector>>,
    /// Servers the owner added while the process runs, by connector id.
    added: Arc<RwLock<HashMap<String, Arc<dyn Connector>>>>,
    pub rate_limiter: Arc<ConnectorRateLimiter>,
    pub vault: Option<Arc<VaultService>>,
    pub edition: Edition,
    pub search_registry: Option<Arc<SwappableSearchRegistry>>,
    /// Lets added servers be on this machine. Only tests set it.
    allow_loopback_for_test: bool,
    /// Calls that ran past the wait and carry on in the background.
    pub background: Arc<crate::background_calls::BackgroundCalls>,
}

impl ConnectorDispatchContext {
    #[must_use]
    pub fn new(edition: Edition, rate_limiter: Arc<ConnectorRateLimiter>) -> Self {
        Self {
            connectors: HashMap::new(),
            added: Arc::default(),
            allow_loopback_for_test: false,
            rate_limiter,
            vault: None,
            edition,
            search_registry: None,
            background: Arc::new(crate::background_calls::BackgroundCalls::from_env()),
        }
    }

    #[must_use]
    pub fn with_vault(mut self, vault: Arc<VaultService>) -> Self {
        self.vault = Some(vault);
        self
    }

    #[must_use]
    pub fn with_connector(mut self, connector: Arc<dyn Connector>) -> Self {
        self.connectors
            .insert(connector.id().to_string(), connector);
        self
    }

    #[must_use]
    pub fn with_search_registry(mut self, registry: Arc<SwappableSearchRegistry>) -> Self {
        self.search_registry = Some(registry);
        self
    }

    pub fn register_connector(&mut self, connector: Arc<dyn Connector>) {
        self.connectors
            .insert(connector.id().to_string(), connector);
    }

    /// Opt-in for tests against a server on `127.0.0.1`.
    #[must_use]
    pub fn with_loopback_servers_for_test(mut self) -> Self {
        self.allow_loopback_for_test = true;
        self
    }

    /// The egress rule for a server the owner added.
    pub fn server_egress(&self, url: &str) -> Result<ConnectorEgressGuard, McpError> {
        Ok(uggla_mcp::custom::egress_for(url)?
            .with_allow_loopback_for_test(self.allow_loopback_for_test))
    }

    fn connector(&self, id: &str) -> Option<Arc<dyn Connector>> {
        self.connectors.get(id).cloned().or_else(|| {
            let added = self.added.read().unwrap_or_else(PoisonError::into_inner);
            added.get(id).cloned()
        })
    }

    /// Built-in connectors and the servers the owner added, in id order.
    fn all_connectors(&self) -> BTreeMap<String, Arc<dyn Connector>> {
        let added = self.added.read().unwrap_or_else(PoisonError::into_inner);
        added
            .iter()
            .chain(&self.connectors)
            .map(|(id, c)| (id.clone(), Arc::clone(c)))
            .collect()
    }

    /// Makes the servers this organisation added callable, from their pinned tool lists.
    /// Only the local edition serves them.
    pub async fn load_added_servers(&self, scope: &dyn OrgScope) -> Result<(), AgentError> {
        if self.edition != Edition::Local {
            return Ok(());
        }
        for install in scope.connector_installs().list_installs().await? {
            if install.state == ConnectorInstallState::Disabled {
                continue;
            }
            let Some(listing) = scope
                .connectors_catalog()
                .get_listing(install.listing_id)
                .await?
            else {
                continue;
            };
            if !uggla_mcp::is_owner_added(&listing) {
                continue;
            }
            let connector = serde_json::from_value::<ConnectorManifest>(listing.manifest)
                .map_err(|e| McpError::InvalidManifest(e.to_string()))
                .and_then(|manifest: ConnectorManifest| {
                    let url = manifest.transport.endpoint.clone().unwrap_or_default();
                    let egress = self.server_egress(&url)?;
                    Ok(RemoteMcpConnector::with_egress(manifest, egress))
                });
            match connector {
                Ok(connector) => {
                    self.added
                        .write()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(listing.connector_id, Arc::new(connector));
                }
                Err(err) => {
                    tracing::warn!(connector = %listing.connector_id, %err, "server not loaded");
                }
            }
        }
        Ok(())
    }

    /// Returns sanitized, delimited `ToolDefinition`s for all registered connectors and search.
    #[must_use]
    pub fn tool_definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = Vec::new();
        for conn in self.all_connectors().values() {
            for spec in conn.tools() {
                let sanitized = sanitize_tool_description(spec.description.inner()).into_inner();
                defs.push(ToolDefinition {
                    name: format!("{}:{}", conn.id(), spec.name),
                    description: sanitized,
                    input_schema: spec.input_schema,
                });
            }
        }
        if let Some(registry) = &self.search_registry {
            let providers = registry.list_providers().join(", ");
            let note = format!(
                "Search the public web via egress-validated search provider; outputs are untrusted. \
                 Omit `provider` to use the default ({}); the only valid values are: {providers}.{}",
                registry.active_id(),
                if registry.active_id() == "duckduckgo" {
                    " The default only answers encyclopedia-style queries and returns nothing for \
                     general searches; for those, open a search page with browser_open instead."
                } else {
                    ""
                },
            );
            defs.push(ToolDefinition {
                name: "web_search".into(),
                description: sanitize_tool_description(&note).into_inner(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "queries": {
                            "type": "array",
                            "items": { "type": "string" },
                            "maxItems": 5,
                            "description": "Several independent searches in one call; use instead of `query`."
                        },
                        "max_results": { "type": "integer", "minimum": 1, "maximum": 50 },
                        "safe_search": { "type": "boolean" },
                        "region": { "type": "string" },
                        "provider": { "type": "string" }
                    },
                    "required": []
                }),
            });
        }
        defs
    }

    /// The tools worth offering to `bot_id`: those that would pass the install, trust and
    /// grant checks applied at call time. Search needs no install.
    pub async fn tool_definitions_for_bot(
        &self,
        scope: &dyn OrgScope,
        bot_id: Uuid,
    ) -> Result<Vec<ToolDefinition>, AgentError> {
        self.load_added_servers(scope).await?;
        let mut offered = Vec::new();
        for def in self.tool_definitions() {
            let Some((connector_id, tool_name)) = def.name.split_once(':') else {
                offered.push(def);
                continue;
            };
            let Ok((install, listing)) = find_org_install_for_connector(scope, connector_id).await
            else {
                continue;
            };
            let Ok(manifest) =
                serde_json::from_value::<ConnectorManifest>(listing.manifest.clone())
            else {
                continue;
            };
            let hint = self.connector(connector_id).and_then(|c| {
                c.tools()
                    .into_iter()
                    .find(|t| t.name == tool_name)
                    .and_then(|t| t.read_only_hint)
            });
            let risk = classify_tool_risk(manifest.find_tool(tool_name), hint, install.trust);
            match enforce_connector_invariants(
                scope,
                &install,
                &listing,
                &manifest,
                bot_id,
                tool_name,
                risk.risk_class,
            )
            .await
            {
                Ok(()) => offered.push(def),
                Err(AgentError::PolicyDenied(_)) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(offered)
    }

    /// Resolves whether `call_name` targets a registered MCP connector or search provider.
    #[must_use]
    pub fn resolve_target(&self, call_name: &str) -> Option<DispatchTarget> {
        if let Some((cid, tool)) = call_name
            .split_once(':')
            .or_else(|| call_name.split_once('.'))
            && let Some(connector) = self.connector(cid)
        {
            return Some(DispatchTarget::Connector {
                connector_id: cid.to_string(),
                tool_name: tool.to_string(),
                connector,
            });
        }

        let connectors = self.all_connectors();
        let mut matched: Option<(&str, &Arc<dyn Connector>)> = None;
        for (cid, conn) in &connectors {
            if conn.tools().iter().any(|t| t.name == call_name) {
                if matched.is_some() {
                    matched = None;
                    break;
                }
                matched = Some((cid.as_str(), conn));
            }
        }
        if let Some((cid, conn)) = matched {
            return Some(DispatchTarget::Connector {
                connector_id: cid.to_string(),
                tool_name: call_name.to_string(),
                connector: Arc::clone(conn),
            });
        }

        if self.search_registry.is_some()
            && matches!(call_name, "web_search" | "search" | "duckduckgo:web_search")
        {
            return Some(DispatchTarget::Search { provider_id: None });
        }

        None
    }

    #[must_use]
    pub fn is_idempotent(&self, call_name: &str) -> Option<bool> {
        match self.resolve_target(call_name)? {
            DispatchTarget::Connector {
                tool_name,
                connector,
                ..
            } => Some(
                connector
                    .tools()
                    .into_iter()
                    .find(|t| t.name == tool_name)
                    .is_some_and(|t| t.idempotent),
            ),
            DispatchTarget::Search { .. } => Some(true),
        }
    }

    /// Resolves org install & listing, classifies tool risk (R4), checks per-bot grant + 003 policy,
    /// and verifies rate-limit / circuit-breaker state prior to execution.
    #[allow(clippy::too_many_arguments)]
    pub async fn authorize_connector_call(
        &self,
        scope: &dyn OrgScope,
        run: &RunRecord,
        actor: SubjectId,
        connector_id: &str,
        tool_name: &str,
        connector: Arc<dyn Connector>,
        tainted_run: bool,
        enforce_policy: bool,
        human_approved: bool,
        now: DateTime<Utc>,
    ) -> Result<ConnectorAuthOutcome, AgentError> {
        let (install, listing) = find_org_install_for_connector(scope, connector_id).await?;
        let manifest: ConnectorManifest = serde_json::from_value(listing.manifest.clone())
            .map_err(|e| AgentError::PolicyDenied(format!("invalid connector manifest: {e}")))?;

        let mcp_read_only_hint = connector
            .tools()
            .into_iter()
            .find(|t| t.name == tool_name)
            .and_then(|t| t.read_only_hint);
        let classified = classify_tool_risk(
            manifest.find_tool(tool_name),
            mcp_read_only_hint,
            install.trust,
        );

        let rules = if enforce_policy {
            scope
                .policy_rules()
                .list_applicable(Some(run.bot_id), now)
                .await?
        } else {
            Vec::new()
        };

        let decision = if enforce_policy && !human_approved {
            match authorize_and_audit_tool_call(
                scope,
                &install,
                &listing,
                run.bot_id,
                actor,
                tool_name,
                classified.risk_class,
                tainted_run,
                &rules,
                now,
            )
            .await
            {
                Ok(dec) => dec,
                Err(McpError::ApprovalRequired(reason)) => {
                    return Ok(ConnectorAuthOutcome::ApprovalRequired {
                        risk_class: classified.risk_class,
                        origin: manifest.transport.endpoint.clone(),
                        reason,
                    });
                }
                Err(err) => return Err(map_mcp_err(err)),
            }
        } else if enforce_policy && human_approved {
            authorize_human_approved_call(
                scope,
                &install,
                &listing,
                &manifest,
                run.bot_id,
                actor,
                tool_name,
                classified.risk_class,
                tainted_run,
                &rules,
                now,
            )
            .await?
        } else {
            // Even without policy enforcement, enforce install state, digest, unverified write guard, and bot grant.
            enforce_connector_invariants(
                scope,
                &install,
                &listing,
                &manifest,
                run.bot_id,
                tool_name,
                classified.risk_class,
            )
            .await?;
            if uggla_mcp::is_owner_added(&listing) && classified.risk_class != RiskClass::Read {
                return Err(AgentError::PolicyDenied(
                    "changes through a server you added need approvals to be on".into(),
                ));
            }
            PolicyDecision {
                effect: PolicyEffect::Allow,
                risk_class: classified.risk_class,
                matched_rule_ids: Vec::new(),
                reason: "connector grant verified".into(),
            }
        };

        let rl_key: RateLimitKey = (
            scope.org_id(),
            connector_id.to_string(),
            tool_name.to_string(),
        );
        self.rate_limiter.check(&rl_key, now).map_err(map_mcp_err)?;

        Ok(ConnectorAuthOutcome::Authorized(Box::new(
            PreparedConnectorCall {
                install,
                listing,
                classified,
                connector,
                connector_id: connector_id.to_string(),
                tool_name: tool_name.to_string(),
                decision,
            },
        )))
    }

    /// Gets a new access token for a connector whose token has expired or is about to. A
    /// connector that cannot be refreshed (hand-pasted token, no refresh token) is marked as
    /// needing the person to connect again, which is also what the person is told.
    async fn refresh_expiring(
        vault: &VaultService,
        scope: &dyn OrgScope,
        prepared: &PreparedConnectorCall,
        stale: uggla_mcp::OAuthTokenBundle,
        actor: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<uggla_mcp::OAuthTokenBundle, AgentError> {
        let reconnect = reconnect_needed;
        let Some(app) = stale.app.clone() else {
            return Err(reconnect());
        };
        let manifest: ConnectorManifest = serde_json::from_value(prepared.listing.manifest.clone())
            .map_err(|e| {
                AgentError::ToolFailed(format!("stored connector manifest invalid: {e}"))
            })?;
        let token_url = manifest.auth.token_url.clone().ok_or_else(reconnect)?;
        let origin = derive_origin_pattern(&manifest);
        let key_scope = if app.org_wide {
            uggla_vault::DekScope::Org
        } else {
            uggla_vault::DekScope::Subject(actor)
        };
        let egress = uggla_mcp::ConnectorEgressGuard::from_manifest(&manifest);
        let http = uggla_llm::adapters::tls13_http_client().map_err(|_| reconnect())?;
        refresh_oauth_token(
            vault,
            scope,
            &http,
            &egress,
            &prepared.install,
            &prepared.connector_id,
            &origin,
            &token_url,
            &app.client_id,
            app.client_secret_id,
            key_scope,
            actor,
            now,
        )
        .await
        .map_err(|_| reconnect())
    }

    /// Executes an already-authorized connector call, loading any Vault OAuth token
    /// into [`ConnectorContext`] and enforcing `tainted = true` on the returned [`ToolOutput`].
    pub async fn execute_prepared_call(
        &self,
        scope: &dyn OrgScope,
        run: &RunRecord,
        actor: SubjectId,
        prepared: PreparedConnectorCall,
        call: &ToolCall,
        now: DateTime<Utc>,
    ) -> Result<ToolOutput, AgentError> {
        let oauth_token = if prepared.install.token_secret_id.is_some() {
            let vault = self.vault.as_deref().ok_or_else(|| {
                AgentError::PolicyDenied(
                    "vault service unavailable for connector token decryption".into(),
                )
            })?;
            let mut bundle = load_oauth_tokens(vault, scope, &prepared.install, actor, now)
                .await
                .map_err(map_mcp_err)?;
            match token_action(&bundle, now) {
                TokenAction::Use => {}
                TokenAction::Refresh => {
                    bundle =
                        Self::refresh_expiring(vault, scope, &prepared, bundle, actor, now).await?;
                }
                TokenAction::Reconnect => return Err(reconnect_needed()),
            }
            Some(SecretBytes::from_vec(
                bundle.access_token.clone().into_bytes(),
            ))
        } else {
            None
        };

        let args_val: serde_json::Value = if call.arguments_json.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&call.arguments_json)
                .map_err(|e| AgentError::ToolFailed(format!("invalid tool arguments JSON: {e}")))?
        };

        let ctx = ConnectorContext {
            org_id: scope.org_id(),
            bot_id: run.bot_id,
            run_id: run.id,
            subject_id: actor,
            edition: self.edition,
            oauth_token,
        };

        let rl_key: RateLimitKey = (
            scope.org_id(),
            prepared.connector_id.clone(),
            prepared.tool_name.clone(),
        );

        // A call that is slow moves to the background instead of holding the run; see
        // [`BackgroundCalls`]. Everything below runs the same either way.
        let connector = Arc::clone(&prepared.connector);
        let limiter = Arc::clone(&self.rate_limiter);
        let tool_name = prepared.tool_name.clone();
        let label = format!("{}:{}", prepared.connector_id, prepared.tool_name);
        let tool_idempotent = prepared.classified.idempotent;
        let work = async move {
            match connector.call(&ctx, &tool_name, args_val).await {
                Ok(out) => {
                    limiter.record_success(&rl_key);
                    Ok(ToolOutput {
                        summary: out.content,
                        raw_json: out.raw_json,
                        idempotent: tool_idempotent && out.idempotent,
                        tainted: true,
                    })
                }
                Err(err @ (McpError::Transport(_) | McpError::RateLimited { .. })) => {
                    limiter.record_failure(&rl_key, Utc::now());
                    Err(map_mcp_err(err))
                }
                Err(err) => Err(map_mcp_err(err)),
            }
        };
        self.background.run(run.bot_id, label, work).await
    }

    /// Executes a governed web search via `uggla-search` (`SwappableSearchRegistry`),
    /// always returning `tainted = true` and untrusted-delimited output.
    pub async fn execute_search_call(&self, call: &ToolCall) -> Result<ToolOutput, AgentError> {
        let registry = self
            .search_registry
            .as_deref()
            .ok_or_else(|| AgentError::ToolFailed("no search registry configured".into()))?;
        let val: serde_json::Value = if call.arguments_json.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&call.arguments_json)
                .map_err(|e| AgentError::ToolFailed(format!("invalid search arguments: {e}")))?
        };
        let queries = search_queries(&val).map_err(AgentError::ToolFailed)?;
        let make_query = |text: &str| {
            let mut query = SearchQuery::new(text);
            if let Some(max) = val.get("max_results").and_then(|v| v.as_u64()) {
                query.max_results = max as usize;
            }
            if let Some(safe) = val.get("safe_search").and_then(|v| v.as_bool()) {
                query.safe_search = safe;
            }
            if let Some(region) = val.get("region").and_then(|v| v.as_str()) {
                query.region = Some(region.to_string());
            }
            query
        };
        let provider = val.get("provider").and_then(|v| v.as_str());
        let run_one = |text: String| async move {
            let query = make_query(&text);
            let resp = if let Some(provider_id) = provider {
                registry.search_with(provider_id, &query).await
            } else {
                registry.search(&query).await
            };
            (text, resp)
        };
        // Independent searches run at the same time.
        let outcomes = futures_util::future::join_all(queries.into_iter().map(run_one)).await;

        let batch = outcomes.len() > 1;
        let mut summary = String::new();
        let mut raw = Vec::new();
        let mut failures = Vec::new();
        for (text, outcome) in outcomes {
            match outcome {
                Ok(resp) => {
                    if batch {
                        summary.push_str(&format!("## Results for: {text}\n"));
                    }
                    summary.push_str(&resp.to_delimited_untrusted_context());
                    summary.push('\n');
                    raw.push(serde_json::to_value(&resp).map_err(|e| {
                        AgentError::ToolFailed(format!("encode search response: {e}"))
                    })?);
                }
                Err(e) => {
                    if batch {
                        summary.push_str(&format!("## Results for: {text}\nsearch failed: {e}\n"));
                    }
                    failures.push(format!("search failed: {e}"));
                }
            }
        }
        // One failed search in a batch is reported in place; only a total failure is an error.
        if raw.is_empty() {
            return Err(AgentError::ToolFailed(
                failures.into_iter().next().unwrap_or_default(),
            ));
        }
        let raw_json = if batch {
            serde_json::Value::Array(raw)
        } else {
            raw.into_iter().next().unwrap_or_default()
        };
        Ok(ToolOutput {
            summary: summary.trim_end().to_string(),
            raw_json,
            idempotent: true,
            tainted: true,
        })
    }
}

async fn find_org_install_for_connector(
    scope: &dyn OrgScope,
    connector_id: &str,
) -> Result<(ConnectorInstallRecord, ConnectorListingRecord), AgentError> {
    let installs = scope.connector_installs().list_installs().await?;
    let mut fallback_disabled: Option<(ConnectorInstallRecord, ConnectorListingRecord)> = None;
    for install in installs {
        if let Some(listing) = scope
            .connectors_catalog()
            .get_listing(install.listing_id)
            .await?
            && listing.connector_id == connector_id
        {
            if install.state != ConnectorInstallState::Disabled {
                return Ok((install, listing));
            }
            fallback_disabled = Some((install, listing));
        }
    }
    if let Some((install, _)) = fallback_disabled {
        return Err(AgentError::PolicyDenied(format!(
            "connector install {} is disabled",
            install.id
        )));
    }
    Err(AgentError::PolicyDenied(format!(
        "connector `{connector_id}` is not installed for org"
    )))
}

async fn enforce_connector_invariants(
    scope: &dyn OrgScope,
    install: &ConnectorInstallRecord,
    listing: &ConnectorListingRecord,
    manifest: &ConnectorManifest,
    bot_id: Uuid,
    tool_name: &str,
    risk: RiskClass,
) -> Result<(), AgentError> {
    if install.org_id != scope.org_id() {
        return Err(AgentError::PolicyDenied(
            "connector install belongs to a different org".into(),
        ));
    }
    if install.listing_id != listing.id || install.pinned_digest != listing.manifest_digest {
        return Err(AgentError::PolicyDenied(
            "connector manifest digest mismatch against pinned listing".into(),
        ));
    }
    match install.state {
        ConnectorInstallState::Connected => {}
        ConnectorInstallState::Installed if manifest.auth.kind == AuthKind::None => {}
        ConnectorInstallState::NeedsReauth => {
            return Err(AgentError::PolicyDenied(
                "connector requires re-authentication before calling tools".into(),
            ));
        }
        other => {
            return Err(AgentError::PolicyDenied(format!(
                "connector install is not active (state={})",
                other.as_db_str()
            )));
        }
    }
    if install.trust == ConnectorTrust::Unverified && !uggla_mcp::is_owner_added(listing) {
        let manifest_allows_read = manifest
            .find_tool(tool_name)
            .is_some_and(|mt| mt.risk_class == "read" && mt.read_only_hint != Some(false));
        if risk != RiskClass::Read || !manifest_allows_read {
            return Err(AgentError::PolicyDenied(
                "unverified connector installs are restricted to read-only tools".into(),
            ));
        }
    }
    let granted = scope
        .connector_grants()
        .is_tool_granted(install.id, bot_id, tool_name)
        .await?;
    if !granted {
        return Err(AgentError::PolicyDenied(format!(
            "connector grant revoked or missing for bot {bot_id} tool `{tool_name}`"
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn authorize_human_approved_call(
    scope: &dyn OrgScope,
    install: &ConnectorInstallRecord,
    listing: &ConnectorListingRecord,
    manifest: &ConnectorManifest,
    bot_id: Uuid,
    actor: SubjectId,
    tool_name: &str,
    risk: RiskClass,
    tainted_run: bool,
    rules: &[PolicyRuleRecord],
    now: DateTime<Utc>,
) -> Result<PolicyDecision, AgentError> {
    enforce_connector_invariants(scope, install, listing, manifest, bot_id, tool_name, risk)
        .await?;

    let eval_dec = evaluate(
        rules,
        &PolicyInput {
            org_id: scope.org_id(),
            bot_id,
            tool_name: tool_name.to_string(),
            risk_class: Some(risk),
            origin: manifest.transport.endpoint.clone(),
            tainted: tainted_run,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    crate::loops::policy::record_rule_hits(scope, &eval_dec.matched_rule_ids).await;
    if eval_dec.effect == PolicyEffect::Deny {
        return Err(AgentError::PolicyDenied(eval_dec.reason));
    }

    let payload = serde_json::json!({
        "action": "connector.call",
        "install_id": install.id,
        "connector_id": listing.connector_id,
        "bot_id": bot_id,
        "tool": tool_name,
        "risk_class": risk.as_db_str(),
        "effect": "allow_approved",
        "tainted": tainted_run,
    });
    let hmac = audit::scoped_payload_hmac(scope.audit(), &payload)
        .await
        .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
    scope
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: ActorId::from_uuid(actor.as_uuid()),
            action_class: "connector.call".into(),
            payload_hmac: hmac,
            created_at: Some(audit::normalize_timestamp(now)),
        })
        .await?;

    Ok(PolicyDecision {
        effect: PolicyEffect::Allow,
        risk_class: risk,
        matched_rule_ids: eval_dec.matched_rule_ids,
        reason: "human approved".into(),
    })
}

fn map_mcp_err(err: McpError) -> AgentError {
    match err {
        McpError::PolicyDenied(m)
        | McpError::PolicyLocked(m)
        | McpError::NeedsReauth(m)
        | McpError::ApprovalRequired(m)
        | McpError::EgressDenied(m)
        | McpError::InstallNotActive(m) => AgentError::PolicyDenied(m),
        McpError::UnverifiedBlockedInHosted => {
            AgentError::PolicyDenied("unverified connectors are blocked in hosted edition".into())
        }
        McpError::GrantRevoked { bot_id, tool } => AgentError::PolicyDenied(format!(
            "connector grant revoked or missing for bot {bot_id} tool `{tool}`"
        )),
        McpError::DigestMismatch => {
            AgentError::PolicyDenied("connector manifest digest mismatch".into())
        }
        McpError::Store(e) => AgentError::Store(e),
        other => AgentError::ToolFailed(other.to_string()),
    }
}

/// Standalone [`ToolExecutor`] backed by [`ConnectorDispatchContext`] with optional fallback executor.
pub struct ConnectorToolExecutor {
    pub store: Arc<dyn Store>,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub run_id: Uuid,
    pub actor: SubjectId,
    pub ctx: Arc<ConnectorDispatchContext>,
    pub fallback: Option<Arc<dyn ToolExecutor>>,
}

#[async_trait]
impl ToolExecutor for ConnectorToolExecutor {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.ctx.tool_definitions();
        if let Some(fb) = &self.fallback {
            for d in fb.definitions() {
                if !defs.iter().any(|existing| existing.name == d.name) {
                    defs.push(d);
                }
            }
        }
        defs
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        self.ctx.is_idempotent(tool_name).unwrap_or_else(|| {
            self.fallback
                .as_ref()
                .is_some_and(|fb| fb.is_idempotent(tool_name))
        })
    }

    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError> {
        match self.ctx.resolve_target(&call.name) {
            Some(DispatchTarget::Connector {
                connector_id,
                tool_name,
                connector,
            }) => {
                let scope = self.store.scope(self.org_id).await?;
                let run = scope
                    .runs()
                    .get(self.run_id)
                    .await?
                    .unwrap_or_else(|| RunRecord {
                        id: self.run_id,
                        org_id: self.org_id,
                        session_id: Uuid::nil(),
                        bot_id: self.bot_id,
                        state: uggla_store::RunState::Running,
                        claimed_by: None,
                        claim_expires_at: None,
                        tainted: false,
                        created_at: Utc::now(),
                        finished_at: None,
                    });
                let now = Utc::now();
                match self
                    .ctx
                    .authorize_connector_call(
                        &*scope,
                        &run,
                        self.actor,
                        &connector_id,
                        &tool_name,
                        connector,
                        run.tainted,
                        true,
                        false,
                        now,
                    )
                    .await?
                {
                    ConnectorAuthOutcome::Authorized(prepared) => {
                        self.ctx
                            .execute_prepared_call(&*scope, &run, self.actor, *prepared, call, now)
                            .await
                    }
                    ConnectorAuthOutcome::ApprovalRequired { reason, .. } => Err(
                        AgentError::PolicyDenied(format!("approval required: {reason}")),
                    ),
                }
            }
            Some(DispatchTarget::Search { .. }) => self.ctx.execute_search_call(call).await,
            None => match &self.fallback {
                Some(fb) => fb.execute(call, idempotency_key).await,
                None => Err(AgentError::ToolFailed(format!(
                    "unknown tool `{}`",
                    call.name
                ))),
            },
        }
    }
}

/// Most searches one `web_search` call may batch.
const MAX_BATCH_QUERIES: usize = 5;

/// The queries a `web_search` call asks for: `queries` if given, else the single `query`.
fn search_queries(val: &serde_json::Value) -> Result<Vec<String>, String> {
    if let Some(list) = val.get("queries").and_then(|v| v.as_array()) {
        let queries: Vec<String> = list
            .iter()
            .filter_map(|q| q.as_str())
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_string)
            .collect();
        if queries.is_empty() {
            return Err("`queries` must hold at least one non-empty string".into());
        }
        if queries.len() > MAX_BATCH_QUERIES {
            return Err(format!(
                "at most {MAX_BATCH_QUERIES} queries per call; split the rest into another call"
            ));
        }
        return Ok(queries);
    }
    val.get("query")
        .and_then(|v| v.as_str())
        .filter(|q| !q.trim().is_empty())
        .map(|q| vec![q.to_string()])
        .ok_or_else(|| "search requires a `query` string or a `queries` list".into())
}

/// The address a connector works against, for rules about addresses.
pub fn derive_origin_pattern(manifest: &ConnectorManifest) -> String {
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

#[cfg(test)]
mod batch_query_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_single_query_still_works() {
        assert_eq!(search_queries(&json!({"query": "rust"})).unwrap(), ["rust"]);
    }

    #[test]
    fn a_list_is_trimmed_and_blanks_dropped() {
        let q = search_queries(&json!({"queries": [" a ", "", "b"]})).unwrap();
        assert_eq!(q, ["a", "b"]);
    }

    #[test]
    fn too_many_or_no_queries_is_refused() {
        assert!(search_queries(&json!({"queries": ["1","2","3","4","5","6"]})).is_err());
        assert!(search_queries(&json!({"queries": []})).is_err());
        assert!(search_queries(&json!({})).is_err());
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;
    use uggla_mcp::{OAuthAppRef, OAuthTokenBundle};

    fn bundle(
        expires_in_secs: Option<i64>,
        refreshable: bool,
        now: DateTime<Utc>,
    ) -> OAuthTokenBundle {
        OAuthTokenBundle {
            access_token: "a".into(),
            refresh_token: refreshable.then(|| "r".into()),
            expires_at: expires_in_secs.map(|s| now + chrono::Duration::seconds(s)),
            scope: vec![],
            app: refreshable.then(|| OAuthAppRef {
                client_id: "c".into(),
                client_secret_id: None,
                org_wide: true,
            }),
        }
    }

    #[test]
    fn a_token_is_renewed_only_when_it_is_expiring_and_can_be() {
        let now = Utc::now();
        assert_eq!(
            token_action(&bundle(None, true, now), now),
            TokenAction::Use
        );
        assert_eq!(
            token_action(&bundle(Some(3600), true, now), now),
            TokenAction::Use
        );
        assert_eq!(
            token_action(&bundle(Some(30), true, now), now),
            TokenAction::Refresh
        );
        assert_eq!(
            token_action(&bundle(Some(-5), true, now), now),
            TokenAction::Refresh
        );
    }

    #[test]
    fn an_expired_token_that_cannot_be_renewed_asks_the_person_to_reconnect() {
        let now = Utc::now();
        assert_eq!(
            token_action(&bundle(Some(-5), false, now), now),
            TokenAction::Reconnect
        );
        // About to expire but not yet: the call goes ahead and the provider decides.
        assert_eq!(
            token_action(&bundle(Some(30), false, now), now),
            TokenAction::Use
        );
        assert!(reconnect_needed().to_string().contains("Connect again"));
    }
}
