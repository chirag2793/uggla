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

/// How often a run is started again after its executor died, without finishing a step in between.
/// More than this, and the run is probably what kills it.
const MAX_RECOVERIES: u32 = 3;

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
            // Its lease only ran out, such as while the machine slept. It is still going.
            if super::run_execution::executes_here(gov, run.id) {
                continue;
            }
            let recoveries = scope.runs().recoveries(run.id).await.unwrap_or(0);
            let model = run_model(gov, &*scope, &run).await;
            let (model, why_not) = match model {
                Some(_) if recoveries > MAX_RECOVERIES => (
                    None,
                    "it stopped unexpectedly again and again at the same step, so it was not \
                     started once more",
                ),
                Some(model) => (Some(model), ""),
                None => (
                    None,
                    "the server restarted, and the model this run used is no longer known",
                ),
            };
            let Some(model) = model else {
                tracing::warn!(run_id = %run.id, why_not, "cannot recover a run");
                crate::run_failure::record_failure(&*scope, run.id, why_not).await;
                mark_run_failed(state, org_id, run.id).await;
                let _ = state
                    .ws_hub
                    .publish(
                        run.session_id,
                        crate::AgentEvent::Error {
                            run_id: run.id,
                            message: why_not.into(),
                        },
                    )
                    .await;
                crate::automation::receipts::settle_quietly(&*scope, &gov.automation, run.id).await;
                tasks::report_quietly(&*scope, run.id).await;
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
        tasks::follow_up_everywhere(&state, &gov).await;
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

/// The router of [`build_runtime`], for a server without bot computers.
pub async fn build_runtime_router(
    store: Arc<dyn Store>,
    edition: Edition,
    keys: crate::runtime::RuntimeKeys,
) -> Result<Router, String> {
    Ok(build_runtime(store, edition, keys).await?.router)
}

/// What a shipped server runs.
pub struct Served {
    pub router: Router,
    /// The bot computers, when there are any: call [`SandboxManager::tidy_up`] once this process
    /// has its port, and [`SandboxManager::stop_all`] before it exits.
    pub computers: Option<Arc<SandboxManager>>,
    /// The coding agents: call [`HarnessManager::stop`] before the process exits.
    ///
    /// [`HarnessManager::stop`]: crate::harness::HarnessManager::stop
    pub harnesses: Arc<crate::harness::HarnessManager>,
}

/// The router for the shipped servers: real keys, the configured model and connectors,
/// browser sign-in (local edition), the web app, run recovery and retention. With it comes what
/// has to be stopped before the process exits.
pub async fn build_runtime(
    store: Arc<dyn Store>,
    edition: Edition,
    keys: crate::runtime::RuntimeKeys,
) -> Result<Served, String> {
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
    let (s, g) = (state.clone(), Arc::clone(&gov));
    crate::runtime::supervise("run recovery", move || recovery_loop(s.clone(), g.clone()));
    let (s, g) = (state.clone(), Arc::clone(&gov));
    crate::runtime::supervise("scheduler", move || {
        scheduler::run_loop(s.clone(), g.clone())
    });
    let (s, g) = (state.clone(), Arc::clone(&gov));
    crate::runtime::supervise("chat relay", move || {
        crate::automation::relay::run_loop(s.clone(), g.clone())
    });
    let harnesses = Arc::clone(&gov.harnesses);
    let h = Arc::clone(&harnesses);
    crate::runtime::supervise("idle harnesses", move || {
        let h = Arc::clone(&h);
        async move { h.reap_forever().await }
    });
    let auth = Arc::clone(&state.auth);
    let computers = gov.sandboxes.clone();
    let api = build_governed_api_router(state, gov);
    let web_dir = std::env::var_os("UGGLA_WEB_DIR").map(std::path::PathBuf::from);
    let router = crate::web::with_web(api, auth, edition, web_dir, password)
        .layer(TraceLayer::new_for_http());
    Ok(Served {
        router,
        computers,
        harnesses,
    })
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

/// Origins allowed to open a WebSocket: `UGGLA_ALLOWED_ORIGINS` when set, otherwise only the
/// address this server listens on, so the web app it serves can connect.
fn runtime_origins(edition: Edition) -> Vec<String> {
    let set = std::env::var("UGGLA_ALLOWED_ORIGINS").ok();
    allowed_origins(set.as_deref(), &bind_addr(edition))
}

/// Browsers share cookies between the ports of one machine, so another port is another program
/// that would act as the person.
fn allowed_origins(set: Option<&str>, bind: &str) -> Vec<String> {
    if let Some(list) = set {
        return list
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    let mut origins = vec![format!("http://{bind}")];
    if let Ok(addr) = bind.parse::<std::net::SocketAddr>() {
        origins.push(format!("http://localhost:{}", addr.port()));
        if addr.ip().is_unspecified() {
            origins.push(format!("http://127.0.0.1:{}", addr.port()));
        }
    }
    origins
}

/// Mounts the complete HTTP + WebSocket API router with HTTP trace middleware for both server binaries.
pub fn build_default_server_router(store: Arc<dyn Store>, edition: Edition) -> Router {
    let allowed_origins = runtime_origins(edition);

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

#[cfg(test)]
mod origin_tests {
    use super::allowed_origins;

    #[test]
    fn only_the_servers_own_address_may_connect_by_default() {
        assert_eq!(
            allowed_origins(None, "127.0.0.1:8081"),
            ["http://127.0.0.1:8081", "http://localhost:8081"]
        );
        assert!(
            allowed_origins(None, "0.0.0.0:9000").contains(&"http://127.0.0.1:9000".to_string())
        );
        assert_eq!(
            allowed_origins(Some(" https://a.example, ,http://b"), "127.0.0.1:8081"),
            ["https://a.example", "http://b"]
        );
    }
}

#[cfg(test)]
mod recovery_tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use uggla_core::{OrgResidency, Region, SubjectId, ZdrStatus};
    use uggla_llm::{Delta, FakeProvider, FakeResponse, FinishReason};
    use uggla_store::{
        BotRecord, BotState, MessageRole, OrgScope, RunRecord, RunState, SessionRecord,
    };
    use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};

    use super::*;
    use crate::api::StaticTokenVerifier;

    struct Fixture {
        _dir: tempfile::TempDir,
        state: ApiState,
        gov: Arc<GovernanceHandles>,
        model: Arc<FakeProvider>,
        scope: Box<dyn OrgScope>,
        run: RunRecord,
    }

    async fn queued_run() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("s.db"),
            key_source: SqliteKeySource::RawKey(zeroize::Zeroizing::new([0x71u8; 32])),
            audit_kek: Some([0x72u8; 32]),
            max_connections: 2,
        })
        .await
        .unwrap();
        store.migrate().await.unwrap();
        let scope = store.local_scope().await.unwrap();
        let model = Arc::new(FakeProvider::new(Some(ProviderZdrMetadata {
            region: Region::parse("eu-central-1"),
            zdr_status: ZdrStatus::PlatformManagedZdr,
        })));
        let (subject, bot, session, now) =
            (SubjectId::new(), Uuid::new_v4(), Uuid::new_v4(), Utc::now());
        let bot = BotRecord {
            id: bot,
            org_id: scope.org_id(),
            name: "b".into(),
            owner_subject: subject,
            config: json!({ "model": "fake-eu" }),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        };
        scope.bots().upsert(bot.clone()).await.unwrap();
        scope
            .sessions()
            .create(SessionRecord {
                id: session,
                org_id: scope.org_id(),
                bot_id: bot.id,
                subject_id: subject,
                title: None,
                created_at: now,
            })
            .await
            .unwrap();
        scope
            .messages()
            .append(
                session,
                subject,
                MessageRole::User,
                scope.seal_interim(b"hello").unwrap(),
                "interim",
                false,
            )
            .await
            .unwrap();
        let run = RunRecord {
            id: Uuid::new_v4(),
            org_id: scope.org_id(),
            session_id: session,
            bot_id: bot.id,
            state: RunState::Queued,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        };
        scope.runs().create(run.clone()).await.unwrap();
        let state = ApiState {
            store: Arc::new(store),
            edition: Edition::Local,
            provider: model.clone(),
            tools: Arc::new(crate::api::NoopToolExecutor),
            default_provider_kind: ProviderKind::OpenAiCompat,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(StaticTokenVerifier::new()),
            allowed_origins: Vec::new(),
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        };
        Fixture {
            _dir: dir,
            state,
            gov: Arc::new(GovernanceHandles::new(true)),
            model,
            scope,
            run,
        }
    }

    #[tokio::test]
    async fn a_run_this_process_executes_is_never_started_twice() {
        let f = queued_run().await;
        let slow = FakeResponse::Stream {
            deltas: vec![
                Delta::Text("one ".into()),
                Delta::Text("answer".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(400),
        };
        f.model.push_response(slow.clone()).await;
        f.model.push_response(slow).await;
        let (runs, worker) = (f.scope.runs(), f.gov.worker_id.clone());
        assert!(
            runs.claim(f.run.id, &worker, Utc::now(), RUN_LEASE_SECS)
                .await
                .unwrap()
        );
        spawn_run_execution(
            f.state.clone(),
            Arc::clone(&f.gov),
            AuthPrincipal {
                org_id: f.scope.org_id(),
                subject_id: SubjectId::new(),
                residency: OrgResidency::Eu,
            },
            f.run.session_id,
            f.run.id,
            "fake-eu".into(),
        )
        .await;
        // The lease runs out while the run is going, as it does while a laptop sleeps.
        let long_ago = Utc::now() - chrono::Duration::hours(1);
        for _ in 0..4 {
            runs.claim(f.run.id, &worker, long_ago, RUN_LEASE_SECS)
                .await
                .unwrap();
            recover_runs(&f.state, &f.gov).await;
            assert_eq!(f.gov.active_workers(), 1);
            tokio::time::sleep(Duration::from_millis(150)).await;
            let run = runs.get(f.run.id).await.unwrap().unwrap();
            assert!(run.claim_expires_at.unwrap() > Utc::now(), "renewed");
        }
        for _ in 0..200 {
            if f.gov.active_workers() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let run = runs.get(f.run.id).await.unwrap().unwrap();
        assert_eq!(run.state, RunState::Completed);
        assert_eq!(f.model.recorded_calls().await.len(), 1);
    }

    #[tokio::test]
    async fn a_run_that_kills_every_executor_is_given_up_with_a_reason() {
        let f = queued_run().await;
        let runs = f.scope.runs();
        // Started once and recovered three times, each time by an executor that then died.
        for hours_ago in [9, 8, 7, 6] {
            let then = Utc::now() - chrono::Duration::hours(hours_ago);
            assert!(
                runs.claim_next("dead", then, RUN_LEASE_SECS)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        assert_eq!(runs.recoveries(f.run.id).await.unwrap(), 3);
        recover_runs(&f.state, &f.gov).await;
        let run = runs.get(f.run.id).await.unwrap().unwrap();
        assert_eq!(run.state, RunState::Failed);
        assert_eq!(f.model.recorded_calls().await.len(), 0);
    }

    /// The moment a finished task's follow-up would have started can be lost with the server.
    #[tokio::test]
    async fn a_follow_up_left_over_from_before_a_restart_is_started_once() {
        const KIND: &str = "task_follow_up";
        let f = queued_run().await;
        let (scope, now) = (&f.scope, Utc::now());
        scope
            .runs()
            .update_state(f.run.id, RunState::Completed, false, Some(now))
            .await
            .unwrap();
        let asked = scope.sessions().get(f.run.session_id).await.unwrap();
        let task_session = SessionRecord {
            id: Uuid::new_v4(),
            title: Some("Delegated: sum".into()),
            ..asked.unwrap()
        };
        scope.sessions().create(task_session.clone()).await.unwrap();
        scope
            .messages()
            .append(
                task_session.id,
                task_session.subject_id,
                MessageRole::Assistant,
                scope.seal_interim(b"399").unwrap(),
                "interim",
                false,
            )
            .await
            .unwrap();
        let task_run = RunRecord {
            id: Uuid::new_v4(),
            session_id: task_session.id,
            state: RunState::Completed,
            finished_at: Some(now),
            ..f.run.clone()
        };
        scope.runs().create(task_run.clone()).await.unwrap();
        scope
            .background_tasks()
            .insert(uggla_store::BackgroundTaskRecord {
                run_id: task_run.id,
                org_id: scope.org_id(),
                parent_session_id: f.run.session_id,
                parent_run_id: f.run.id,
                task_session_id: task_session.id,
                title_enc: scope.seal_interim(b"sum").unwrap(),
                created_at: now,
                reported_at: None,
            })
            .await
            .unwrap();
        // Reported, and then the server stopped.
        tasks::report_quietly(&**scope, task_run.id).await;
        assert!(
            scope
                .loop_docs()
                .get(KIND, task_run.id)
                .await
                .unwrap()
                .is_some()
        );
        // One whose task no longer exists is dropped.
        let orphan = Uuid::new_v4();
        crate::loops::put_doc(&**scope, KIND, orphan, &f.run.session_id)
            .await
            .unwrap();

        f.model
            .push_response(FakeResponse::Stream {
                deltas: vec![Delta::Text("798".into()), Delta::Done(FinishReason::Stop)],
                per_delta_delay: Duration::ZERO,
            })
            .await;
        tasks::follow_up_everywhere(&f.state, &f.gov).await;
        tasks::follow_up_everywhere(&f.state, &f.gov).await;

        assert!(scope.loop_docs().list(KIND, 10).await.unwrap().is_empty());
        let runs = scope
            .runs()
            .list_by_session(f.run.session_id)
            .await
            .unwrap();
        assert_eq!(runs.len(), 2, "the first turn and one follow-up");
        for _ in 0..200 {
            if !f.model.recorded_calls().await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let calls = f.model.recorded_calls().await;
        let last = calls[0].messages.last().unwrap();
        assert!(
            last.content.starts_with("[Automatic: reply from b]\n399"),
            "{}",
            last.content
        );
    }

    /// Another process can only say so in the store. The model never answers here, so the run
    /// has to be stopped in the middle of a step.
    #[tokio::test]
    async fn a_run_cancelled_in_the_store_stops_in_the_middle_of_a_step() {
        let f = queued_run().await;
        f.model
            .push_response(FakeResponse::Stream {
                deltas: vec![Delta::Text("one ".into()), Delta::Done(FinishReason::Stop)],
                per_delta_delay: Duration::from_secs(600),
            })
            .await;
        let runs = f.scope.runs();
        runs.claim(f.run.id, &f.gov.worker_id, Utc::now(), RUN_LEASE_SECS)
            .await
            .unwrap();
        spawn_run_execution(
            f.state.clone(),
            Arc::clone(&f.gov),
            AuthPrincipal {
                org_id: f.scope.org_id(),
                subject_id: SubjectId::new(),
                residency: OrgResidency::Eu,
            },
            f.run.session_id,
            f.run.id,
            "fake-eu".into(),
        )
        .await;
        while f.model.recorded_calls().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        runs.update_state(f.run.id, RunState::Cancelled, false, Some(Utc::now()))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while f.gov.active_workers() > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the run stopped");
        let run = runs.get(f.run.id).await.unwrap().unwrap();
        assert_eq!(run.state, RunState::Cancelled);
        assert!(f.gov.run_models.lock().await.is_empty(), "forgotten");
    }

    async fn start(f: &Fixture, gov: &Arc<GovernanceHandles>) {
        let runs = f.scope.runs();
        runs.claim(f.run.id, &gov.worker_id, Utc::now(), RUN_LEASE_SECS)
            .await
            .unwrap();
        let principal = AuthPrincipal {
            org_id: f.scope.org_id(),
            subject_id: SubjectId::new(),
            residency: OrgResidency::Eu,
        };
        let (session, run) = (f.run.session_id, f.run.id);
        let (state, gov) = (f.state.clone(), Arc::clone(gov));
        spawn_run_execution(state, gov, principal, session, run, "fake-eu".into()).await;
    }

    async fn idle(gov: &GovernanceHandles) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while gov.active_workers() > 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the execution ended");
    }

    /// Never stops writing and does not look at the token it is given, like a provider that
    /// goes on until the connection is closed.
    struct Endless {
        like: FakeProvider,
        written: Arc<AtomicUsize>,
        closed: Arc<AtomicBool>,
    }

    struct SetOnDrop(Arc<AtomicBool>);
    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl LlmProvider for Endless {
        fn kind(&self) -> ProviderKind {
            self.like.kind()
        }
        fn capabilities(&self) -> ProviderCapabilities {
            self.like.capabilities()
        }
        fn metadata(&self) -> Option<&ProviderZdrMetadata> {
            self.like.metadata()
        }
        async fn stream(
            &self,
            _: CompletionRequest,
            _: CancellationToken,
        ) -> Result<DeltaStream, LlmError> {
            let open = (
                SetOnDrop(Arc::clone(&self.closed)),
                Arc::clone(&self.written),
            );
            Ok(Box::pin(futures_util::stream::unfold(
                open,
                |open| async move {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    open.1.fetch_add(1, Ordering::SeqCst);
                    Some((Ok(Delta::Text("and on ".into())), open))
                },
            )))
        }
        fn usage_of(&self, r: &serde_json::Value, model: &str, t: &PriceTable) -> UsageSummary {
            self.like.usage_of(r, model, t)
        }
        fn limits_of(&self, headers: &HeaderMap) -> Vec<LabelledFigure> {
            self.like.limits_of(headers)
        }
    }

    #[tokio::test]
    async fn stopping_a_long_reply_closes_the_model_stream_and_keeps_none_of_it() {
        let mut f = queued_run().await;
        let (written, closed) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        f.state.provider = Arc::new(Endless {
            like: FakeProvider::new(f.model.metadata().cloned()),
            written: Arc::clone(&written),
            closed: Arc::clone(&closed),
        });
        start(&f, &f.gov).await;
        tokio::time::timeout(Duration::from_secs(20), async {
            while written.load(Ordering::SeqCst) < 20 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("it writes");
        assert!(!closed.load(Ordering::SeqCst));

        let stopped = super::super::runs::stop_run(&f.state, &f.gov, &*f.scope, f.run.id)
            .await
            .unwrap_or_else(|_| panic!("could not stop"));
        assert_eq!(stopped.state, RunState::Cancelled);
        idle(&f.gov).await;
        assert!(closed.load(Ordering::SeqCst), "the model went on writing");
        let run = f.scope.runs().get(f.run.id).await.unwrap().unwrap();
        assert_eq!(run.state, RunState::Cancelled);
        let messages = f.scope.messages().list_paginated(f.run.session_id, 0, 9);
        let messages = messages.await.unwrap();
        assert_eq!(messages.len(), 1, "only what the person wrote");
        assert!(f.state.run_cancels.lock().await.is_empty(), "forgotten");
    }

    /// A run that goes on after an approval starts while the execution before it still tidies up.
    #[tokio::test]
    async fn an_execution_that_ends_leaves_the_next_ones_stop_alone() {
        let f = queued_run().await;
        let token = CancellationToken::new();
        f.state
            .run_cancels
            .lock()
            .await
            .insert(f.run.id, token.clone());
        f.gov.executing_runs.lock().unwrap().insert(f.run.id, 1);
        super::super::forget_tokens(&f.state, &f.gov, f.run.id).await;
        super::super::runs::stop_run(&f.state, &f.gov, &*f.scope, f.run.id)
            .await
            .unwrap_or_else(|_| panic!("could not stop"));
        assert!(token.is_cancelled(), "the stop reached the new execution");

        f.gov.executing_runs.lock().unwrap().clear();
        super::super::forget_tokens(&f.state, &f.gov, f.run.id).await;
        assert!(f.state.run_cancels.lock().await.is_empty());
    }

    /// A tool that must not be used twice by itself, and does not come back the first time.
    struct Once(Arc<AtomicUsize>);

    #[async_trait]
    impl ToolExecutor for Once {
        fn definitions(&self) -> Vec<ToolDefinition> {
            Vec::new()
        }
        fn is_idempotent(&self, _: &str) -> bool {
            false
        }
        async fn execute(&self, _: &ToolCall, _: &str) -> Result<ToolOutput, AgentError> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                std::future::pending::<()>().await;
            }
            Ok(ToolOutput {
                summary: "rung".into(),
                raw_json: json!({}),
                idempotent: false,
                tainted: false,
            })
        }
    }

    /// The server goes away in the middle of the call; the next one asks before it goes on.
    async fn restarted_in_the_middle(choice: &str, used: usize, told: &str) {
        let mut f = queued_run().await;
        let uses = Arc::new(AtomicUsize::new(0));
        f.state.tools = Arc::new(Once(Arc::clone(&uses)));
        let mut verifier = StaticTokenVerifier::new();
        verifier.insert(
            "tok",
            AuthPrincipal {
                org_id: f.scope.org_id(),
                subject_id: SubjectId::new(),
                residency: OrgResidency::Eu,
            },
        );
        f.state.auth = Arc::new(verifier);
        let reply = |deltas| FakeResponse::Stream {
            deltas,
            per_delta_delay: Duration::ZERO,
        };
        let call = reply(vec![
            Delta::ToolCallStart {
                index: 0,
                id: "c1".into(),
                name: "read_page".into(),
            },
            Delta::ToolCallArgsDelta {
                index: 0,
                json_fragment: json!({ "door": 4 }).to_string(),
            },
            Delta::Done(FinishReason::ToolUse),
        ]);
        f.model.push_response(call).await;
        start(&f, &f.gov).await;
        tokio::time::timeout(Duration::from_secs(20), async {
            while uses.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the call began");
        // Gone without a word, as after a power cut: nothing about the run is written.
        f.gov.run_abandons.lock().await[&f.run.id].cancel();
        idle(&f.gov).await;
        let runs = f.scope.runs();
        let long_ago = Utc::now() - chrono::Duration::hours(1);
        runs.claim(f.run.id, &f.gov.worker_id, long_ago, RUN_LEASE_SECS)
            .await
            .unwrap();
        assert_eq!(
            runs.get(f.run.id).await.unwrap().unwrap().state,
            RunState::Running
        );

        // A new process on the same database, with the same key for what is sealed in it.
        let mut gov = GovernanceHandles::new(true);
        gov.vault = Arc::clone(&f.gov.vault);
        let gov = Arc::new(gov);
        let router = build_governed_api_router(f.state.clone(), Arc::clone(&gov));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        recover_runs(&f.state, &gov).await;
        idle(&gov).await;
        let run = runs.get(f.run.id).await.unwrap().unwrap();
        assert_eq!(run.state, RunState::NeedsAttention);
        assert_eq!(uses.load(Ordering::SeqCst), 1, "not repeated by itself");

        let http = uggla_llm::adapters::tls13_http_client().unwrap();
        let path = format!("{base}/v1/runs/{}", f.run.id);
        let asked = http.get(format!("{path}/interrupted")).bearer_auth("tok");
        let asked: serde_json::Value = asked.send().await.unwrap().json().await.unwrap();
        assert_eq!(asked["tool"], "read_page", "{asked}");
        assert!(asked["arguments"].as_str().unwrap().contains("door"));

        if choice == "stop" {
            let stop = http.post(format!("{path}/cancel")).bearer_auth("tok");
            assert_eq!(stop.send().await.unwrap().status(), 200);
            idle(&gov).await;
            let run = runs.get(f.run.id).await.unwrap().unwrap();
            assert_eq!(run.state, RunState::Cancelled);
            assert_eq!(f.model.recorded_calls().await.len(), 1);
        } else {
            f.model
                .push_response(reply(vec![
                    Delta::Text("Done.".into()),
                    Delta::Done(FinishReason::Stop),
                ]))
                .await;
            let decided = http
                .post(format!("{path}/interrupted"))
                .bearer_auth("tok")
                .json(&json!({ "step_no": asked["step_no"], "choice": choice }))
                .send()
                .await
                .unwrap();
            assert_eq!(decided.status(), 204);
            idle(&gov).await;
            let run = runs.get(f.run.id).await.unwrap().unwrap();
            let seen = http.get(format!("{path}/activity")).bearer_auth("tok");
            let seen = seen.send().await.unwrap().text().await.unwrap();
            assert_eq!(run.state, RunState::Completed, "{seen}");
            let calls = f.model.recorded_calls().await;
            let heard = &calls.last().unwrap().messages.last().unwrap().content;
            assert!(heard.contains(told), "{heard}");
        }
        assert_eq!(uses.load(Ordering::SeqCst), used);
    }

    #[tokio::test]
    async fn a_call_cut_off_by_a_restart_is_left_alone_when_the_person_goes_on() {
        restarted_in_the_middle("skip", 1, "decided not to").await;
    }

    #[tokio::test]
    async fn a_call_cut_off_by_a_restart_is_repeated_when_the_person_says_so() {
        restarted_in_the_middle("again", 2, "rung").await;
    }

    #[tokio::test]
    async fn a_run_cut_off_by_a_restart_can_be_stopped() {
        restarted_in_the_middle("stop", 1, "").await;
    }
}
