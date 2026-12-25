//! Starts the server or worker from its environment, recovers interrupted runs, and says how
//! the server itself is doing.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Json, Router};
use chrono::Utc;
use serde_json::json;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tower_http::trace::TraceLayer;
use uggla_core::{Edition, ProviderZdrMetadata};
use uggla_llm::{
    CompletionRequest, DeltaStream, LabelledFigure, LlmError, LlmProvider, PriceTable,
    ProviderCapabilities, ProviderKind, TokenUsage, ToolCall, ToolDefinition, UsageSummary,
};
use uggla_store::Store;
use uggla_vault::{FileTombstoneStore, TombstoneReplayer, TombstoneStore};
use uuid::Uuid;

use super::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, RUN_LEASE_SECS, WithInternalToken,
    authenticate, build_governed_api_router, mark_run_failed, openapi_spec, owner_subject,
    run_model, spawn_run_execution, token_org_id, verifier_from_env,
};
use crate::agent_loop::{ToolExecutor, ToolOutput};
use crate::automation::{Automation, scheduler};
use crate::error::AgentError;
use crate::sandbox::SandboxManager;
use crate::tasks;
use crate::ws::WsHub;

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
    gov.env_backup = crate::runtime::backup_from_env()?;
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
            && manager.files_on_host()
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
pub(super) async fn recover_runs(state: &ApiState, gov: &Arc<GovernanceHandles>) {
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
                crate::tasks::record_failure(
                    &*scope,
                    run.id,
                    "the server restarted, and the model this run used is no longer known",
                )
                .await;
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
    tokio::spawn(crate::automation::relay::run_loop(
        state.clone(),
        Arc::clone(&gov),
    ));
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

/// Whether a newer release exists. Informs only; see [`crate::update_check`].
pub(super) async fn get_updates(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<crate::update_check::UpdateStatus>, ApiError> {
    authenticate(&state, &headers).await?;
    Ok(Json(gov.updates.status().await))
}

pub(super) async fn healthz(
    State(state): State<ApiState>,
) -> (StatusCode, Json<serde_json::Value>) {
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

pub(super) async fn get_openapi() -> Json<serde_json::Value> {
    Json(openapi_spec())
}
