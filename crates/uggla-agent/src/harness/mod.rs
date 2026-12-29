//! Pluggable ACP harness runtime, discovery, lifecycle manager, and HTTP handlers.
//!
//! Each harness runs locally using the user's own authenticated CLI session by default
//! (1 human = 1 login). On shared/hosted servers (`Edition::Hosted`) harnesses are turned off: they
//! would run on the server itself, with its network, not in a bot's computer.

pub mod acp;
pub mod antigravity;
mod catalogue;
pub(crate) mod chat;
pub mod claude_code;
pub mod codex;
pub mod confine;
pub(crate) mod mcp_http;
pub mod mcp_server;
pub(crate) mod mcp_tools;
pub mod quota;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uggla_core::Edition;

use crate::api::{ApiError, ApiState, GovernanceHandles, authenticate};
use acp::{AcpAuthMethod, AcpClient, AcpError, AcpSpawnSpec, HarnessModel, SignInLink};
use antigravity::AntigravityAdapter;
use claude_code::ClaudeCodeAdapter;
use codex::CodexAdapter;
use confine::Confinement;
use mcp_server::SessionToken;

const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// `session/new` loads the person's settings and models, which takes a few seconds.
const SESSION_TIMEOUT: Duration = Duration::from_secs(30);
/// A first sign-in waits for the person to finish in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(180);
/// Longer when the person has to open a link on another device and type a code there.
const LINK_SIGN_IN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Live status of a harness runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessStatus {
    NotInstalled,
    Unauthenticated,
    Ready,
    InUse,
    Error,
}

/// Discovery output for one harness adapter.
///
/// Discovery only runs the ACP handshake. It never opens a session (Antigravity saves every
/// session to the person's history) and never starts a sign-in, so `Ready` means "installed and
/// speaks ACP", not "signed in". Sign-in state is learned from an explicit sign-in or a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessDiscovery {
    pub status: HarnessStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_hint: Option<String>,
}

/// API payload describing one harness in the selector UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub id: String,
    pub name: String,
    pub status: HarnessStatus,
    pub models: Vec<HarnessModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_hint: Option<String>,
    pub install_command: String,
    pub api_key_env: String,
    pub api_key_configured: bool,
    /// Whether Uggla can start this harness's own sign-in. False for Claude Code, which runs
    /// here with an API key only.
    pub can_sign_in: bool,
    /// The account plan the harness reported at the last sign-in, such as "Google AI Pro".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// How this computer shuts the program in; `none` means it does not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confinement: Option<Confinement>,
}

/// Response payload for `GET /v1/settings/harnesses`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessesView {
    pub shared_server_mode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_id: Option<String>,
    pub harnesses: Vec<HarnessInfo>,
}

/// Response payload for `GET`/`DELETE /v1/settings/harnesses/active`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveHarness {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Common interface implemented by Antigravity, Claude Code and Codex.
#[async_trait]
pub trait HarnessAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn install_command(&self) -> &'static str;
    fn api_key_env_hint(&self) -> &'static str;
    fn has_api_key(&self) -> bool;
    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError>;
    async fn discover(&self, timeout: Duration) -> HarnessDiscovery;
    /// Whether Uggla may start this harness's own sign-in at all.
    fn can_sign_in(&self) -> bool {
        true
    }
    /// What to do when a sign-in fails because the program is shut in, if there is a way.
    fn confined_sign_in_help(&self) -> Option<String> {
        None
    }
    /// Which advertised ACP sign-in method to use, or why Uggla will not start a sign-in.
    fn sign_in_method(&self, shared: bool, offered: &[AcpAuthMethod]) -> Result<String, String>;
}

/// Discovery shared by the adapters: start the program, run the ACP handshake, stop it.
pub async fn discover_via_acp(
    spec: Result<AcpSpawnSpec, AcpError>,
    timeout: Duration,
    install_hint: &str,
) -> HarnessDiscovery {
    let Ok(spec) = spec else {
        return HarnessDiscovery {
            status: HarnessStatus::NotInstalled,
            error: None,
            auth_hint: Some(install_hint.to_string()),
        };
    };
    let client = match AcpClient::spawn(&spec).await {
        Ok(c) => c,
        Err(err) => {
            return HarnessDiscovery {
                status: HarnessStatus::Error,
                error: Some(err.to_string()),
                auth_hint: None,
            };
        }
    };
    let result = match client.initialize(timeout).await {
        Ok(_) => HarnessDiscovery {
            status: HarnessStatus::Ready,
            error: None,
            auth_hint: None,
        },
        Err(err) => HarnessDiscovery {
            status: HarnessStatus::Error,
            error: Some(err.to_string()),
            auth_hint: None,
        },
    };
    client.shutdown().await;
    result
}

/// What Uggla last learned about a harness from a sign-in or a session.
#[derive(Debug, Clone, Default)]
struct KnownState {
    signed_in: Option<bool>,
    account: Option<String>,
    models: Vec<HarnessModel>,
}

/// The person's home folder (`HOME`, or `USERPROFILE` on Windows).
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|h| !h.is_empty()))
        .map(PathBuf::from)
}

/// The folder a harness session works in when the caller names none: a folder of Uggla's own
/// in the person's home, so the harness never starts in the server's working directory. Not in
/// the shared temp folder, where another user could create the folder first.
pub(crate) fn default_workspace() -> std::io::Result<PathBuf> {
    private_dir("harness-workspace")
}

/// A folder of Uggla's own in the person's home that only they can open, created if missing.
pub(crate) fn private_dir(name: &str) -> std::io::Result<PathBuf> {
    let home = home_dir().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no home folder for Uggla's files",
        )
    })?;
    let dir = home.join(".uggla").join(name);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// The variables among `names` that are set for the server, to hand on to a harness: the rest of
/// the server's environment stays behind (see [`confine`]).
pub(crate) fn own_env(names: &[&str]) -> Vec<(String, String)> {
    names
        .iter()
        .filter_map(|n| Some(((*n).to_string(), std::env::var(n).ok()?)))
        .filter(|(_, v)| !v.trim().is_empty())
        .collect()
}

/// Refuse a harness that must be shut in and cannot be.
fn check_confined(adapter: &dyn HarnessAdapter, shared: bool) -> Result<(), String> {
    if shared {
        return confine::allowed(Confinement::None, true);
    }
    match adapter.spawn_spec().ok().and_then(|s| s.confine) {
        Some(needs) => confine::allowed(confine::planned(&needs), shared),
        None => Ok(()),
    }
}

/// The plan name Antigravity puts in `_meta.antigravity.tier.name`, if any.
fn account_label(reply: &serde_json::Value) -> Option<String> {
    reply
        .pointer("/_meta/antigravity/tier/name")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// Locate an executable on `PATH` (cross-platform without unsafe code).
#[must_use]
pub fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{binary}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

struct PooledSession {
    harness_id: String,
    /// Hash of the system prompt this session was opened with (see [`prompt_hash`]).
    prompt_hash: u64,
    client: Arc<AcpClient>,
    session_id: String,
    /// Uggla's tools, for a program that takes them only when the session opens.
    token: Option<Arc<SessionToken>>,
    last_used: Instant,
}

/// A harness session ready for a turn.
pub(crate) struct OpenSession {
    pub client: Arc<AcpClient>,
    pub session_id: String,
    /// Just opened: it has not seen the conversation.
    pub fresh: bool,
    pub token: Option<Arc<SessionToken>>,
}

/// How a sign-in began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    /// Finished, with the account's plan if the harness says.
    Done(Option<String>),
    /// The person finishes it at this address; Uggla waits in the background.
    Link(SignInLink),
}

/// A fingerprint of the system prompt a session was opened with. Only compared in memory, so it
/// need not be stable between runs.
fn prompt_hash(prompt: Option<&str>) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    prompt.hash(&mut h);
    h.finish()
}

/// Whether a pooled session can answer a turn that wants `harness_id` and a system prompt with
/// hash `wanted`. If not, a new session is opened.
fn reuse_session(have_harness: &str, have_hash: u64, harness_id: &str, wanted: u64) -> bool {
    have_harness == harness_id && have_hash == wanted
}

/// Shared lifecycle manager: discovers harnesses, prewarms active subprocesses,
/// reuses processes across turns, reaps idle sessions, and shuts down cleanly.
pub struct HarnessManager {
    adapters: Vec<Arc<dyn HarnessAdapter>>,
    active_id: Mutex<Option<String>>,
    sessions: Mutex<HashMap<String, PooledSession>>,
    known: Mutex<HashMap<String, KnownState>>,
    /// Runs whose turn a harness is answering right now. Approving or refusing one of their
    /// requests answers the harness; it must not restart the run on Uggla's own model.
    runs: std::sync::Mutex<HashSet<uuid::Uuid>>,
    /// Uggla's own tools offered to a harness, and the tokens for them.
    mcp: mcp_http::McpHub,
    handshake_timeout: Duration,
    idle_timeout: Duration,
}

impl HarnessManager {
    #[must_use]
    pub fn with_defaults() -> Arc<Self> {
        Self::new(vec![
            Arc::new(AntigravityAdapter::new(None)),
            Arc::new(ClaudeCodeAdapter::new(None, None)),
            Arc::new(CodexAdapter::new(None)),
        ])
    }

    #[must_use]
    pub fn new(adapters: Vec<Arc<dyn HarnessAdapter>>) -> Arc<Self> {
        Arc::new(Self {
            adapters,
            active_id: Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
            known: Mutex::new(HashMap::new()),
            runs: std::sync::Mutex::new(HashSet::new()),
            mcp: mcp_http::McpHub::default(),
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        })
    }

    #[must_use]
    pub fn with_timeouts(
        adapters: Vec<Arc<dyn HarnessAdapter>>,
        handshake_timeout: Duration,
        idle_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            adapters,
            active_id: Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
            known: Mutex::new(HashMap::new()),
            runs: std::sync::Mutex::new(HashSet::new()),
            mcp: mcp_http::McpHub::default(),
            handshake_timeout,
            idle_timeout,
        })
    }

    pub fn adapter(&self, id: &str) -> Option<Arc<dyn HarnessAdapter>> {
        self.adapters.iter().find(|a| a.id() == id).cloned()
    }

    pub async fn active_id(&self) -> Option<String> {
        self.active_id.lock().await.clone()
    }

    /// Discover all registered harnesses and mark the active one as `in_use` when ready.
    ///
    /// Listing changes nothing: it does not pick a harness, open a session or start a sign-in.
    pub async fn list(&self, shared_server_mode: bool) -> HarnessesView {
        let active = self.active_id.lock().await.clone();
        let known = self.known.lock().await.clone();
        let mut out = Vec::new();
        for adapter in &self.adapters {
            // Even a look at it starts the program.
            let disc = match check_confined(adapter.as_ref(), shared_server_mode) {
                Err(refused) => HarnessDiscovery {
                    status: HarnessStatus::Error,
                    error: Some(refused),
                    auth_hint: None,
                },
                Ok(()) => adapter.discover(self.handshake_timeout).await,
            };
            let state = known.get(adapter.id()).cloned().unwrap_or_default();
            let mut status = disc.status;
            let mut auth_hint = disc.auth_hint;
            if status == HarnessStatus::Ready && state.signed_in == Some(false) {
                status = HarnessStatus::Unauthenticated;
                auth_hint
                    .get_or_insert_with(|| format!("Sign in to {} to use it.", adapter.name()));
            }
            if status == HarnessStatus::Ready && active.as_deref() == Some(adapter.id()) {
                status = HarnessStatus::InUse;
            }
            out.push(HarnessInfo {
                id: adapter.id().to_string(),
                name: adapter.name().to_string(),
                status,
                models: state.models,
                error: disc.error,
                auth_hint,
                install_command: adapter.install_command().to_string(),
                api_key_env: adapter.api_key_env_hint().to_string(),
                api_key_configured: adapter.has_api_key(),
                can_sign_in: adapter.can_sign_in(),
                account: state.account,
                confinement: adapter
                    .spawn_spec()
                    .ok()
                    .and_then(|s| s.confine)
                    .map(|c| confine::planned(&c)),
            });
        }
        HarnessesView {
            shared_server_mode,
            active_id: active,
            harnesses: out,
        }
    }

    /// Switch the active harness, shutting down pooled sessions from the previous harness.
    pub async fn select(
        &self,
        id: &str,
        shared_server_mode: bool,
    ) -> Result<HarnessesView, String> {
        let Some(adapter) = self.adapter(id) else {
            return Err(format!("unknown harness: {id}"));
        };
        check_confined(adapter.as_ref(), shared_server_mode)?;
        let disc = adapter.discover(self.handshake_timeout).await;
        if disc.status != HarnessStatus::Ready && disc.status != HarnessStatus::InUse {
            return Err(format!(
                "{} is not ready (status: {:?}).",
                adapter.name(),
                disc.status
            ));
        }

        // Shutdown sessions belonging to any other harness so no processes linger.
        let mut stale = Vec::new();
        {
            let mut map = self.sessions.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, s)| s.harness_id != id)
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                if let Some(removed) = map.remove(&k) {
                    stale.push(removed.client);
                }
            }
        }
        for client in stale {
            client.shutdown().await;
        }
        *self.active_id.lock().await = Some(id.to_string());
        Ok(self.list(shared_server_mode).await)
    }

    #[must_use]
    pub(crate) fn mcp(&self) -> &mcp_http::McpHub {
        &self.mcp
    }

    /// Start serving a run's tools the way a harness turn does, and return its token. Only for
    /// tests that call the endpoint directly.
    #[doc(hidden)]
    pub fn serve_run_for_test(
        &self,
        grant: mcp_server::RunGrant,
        principal: crate::api::AuthPrincipal,
        tx: tokio::sync::mpsc::UnboundedSender<crate::context::AgentEvent>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> String {
        self.mcp
            .begin(
                grant,
                mcp_http::RunLive {
                    principal,
                    tx,
                    cancel,
                    step: std::sync::atomic::AtomicI32::new(0),
                    harness: "The harness".into(),
                    say: tokio::sync::mpsc::unbounded_channel().0,
                },
            )
            .0
    }

    /// Stop serving a run's tools; its token stops working. Only for tests.
    #[doc(hidden)]
    pub fn end_run_for_test(&self, run_id: uuid::Uuid) {
        self.mcp.end(run_id);
    }

    /// Whether a harness is answering `run_id` right now.
    pub fn owns_run(&self, run_id: uuid::Uuid) -> bool {
        self.runs.lock().is_ok_and(|r| r.contains(&run_id))
    }

    pub(crate) fn claim_run(&self, run_id: uuid::Uuid) {
        if let Ok(mut r) = self.runs.lock() {
            r.insert(run_id);
        }
    }

    pub(crate) fn release_run(&self, run_id: uuid::Uuid) {
        if let Ok(mut r) = self.runs.lock() {
            r.remove(&run_id);
        }
    }

    /// Stop using any harness: chat goes back to Uggla's own model, and the harness's
    /// processes are stopped. A turn already running carries on until it ends.
    pub async fn clear_active(&self) {
        *self.active_id.lock().await = None;
        let idle: Vec<Arc<AcpClient>> = {
            let mut map = self.sessions.lock().await;
            map.drain().map(|(_, s)| s.client).collect()
        };
        for client in idle {
            // Shared with a running turn: that turn holds its own handle and ends normally.
            if Arc::strong_count(&client) == 1 {
                client.shutdown().await;
            }
        }
    }

    /// The active harness's id and display name, without probing anything.
    pub async fn active(&self) -> ActiveHarness {
        let id = self.active_id.lock().await.clone();
        let name = id
            .as_deref()
            .and_then(|i| self.adapter(i))
            .map(|a| a.name().to_string());
        ActiveHarness {
            active_id: id,
            name,
        }
    }

    /// Prewarm or reuse a live ACP subprocess for `conversation_id`.
    pub async fn prewarm(
        &self,
        conversation_id: &str,
        harness_id: &str,
        cwd: Option<&str>,
        system_prompt: Option<&str>,
    ) -> Result<(Arc<AcpClient>, String), AcpError> {
        self.session_for(conversation_id, harness_id, cwd, system_prompt, None)
            .await
            .map(|s| (s.client, s.session_id))
    }

    /// Like [`Self::prewarm`], and also says whether the session was just opened, so a
    /// caller can bring the harness up to date with a conversation it has not seen.
    ///
    /// `system_prompt` is handed to the harness as its system prompt when the session opens. A
    /// pooled session is reused only if it was opened with the same text; if the text changed
    /// (the bot was renamed or its instructions edited) a new session is opened and the old one
    /// is stopped, because agy cannot be told a new system prompt for a session it already has.
    ///
    /// `mcp_url` is where the harness reaches Uggla's own tools.
    pub(crate) async fn session_for(
        &self,
        conversation_id: &str,
        harness_id: &str,
        cwd: Option<&str>,
        system_prompt: Option<&str>,
        mcp_url: Option<&str>,
    ) -> Result<OpenSession, AcpError> {
        let wanted = prompt_hash(system_prompt);
        {
            let mut map = self.sessions.lock().await;
            if let Some(entry) = map.get_mut(conversation_id)
                && reuse_session(&entry.harness_id, entry.prompt_hash, harness_id, wanted)
            {
                entry.last_used = Instant::now();
                return Ok(OpenSession {
                    client: Arc::clone(&entry.client),
                    session_id: entry.session_id.clone(),
                    fresh: false,
                    token: entry.token.clone(),
                });
            }
        }

        let adapter = self.adapter(harness_id).ok_or_else(|| {
            AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("unknown harness: {harness_id}"),
            ))
        })?;
        let workspace = match cwd {
            Some(path) => PathBuf::from(path),
            None => default_workspace().map_err(AcpError::Io)?,
        };
        let spec = adapter.spawn_spec()?;
        let client = AcpClient::spawn(&spec).await?;
        if let Err(err) = client.initialize(self.handshake_timeout).await {
            client.shutdown().await;
            return Err(err);
        }
        let token = client
            .token_per_session()
            .then(|| Arc::new(self.mcp.session_token()));
        let mcp = mcp_url.zip(token.as_ref().map(|t| t.token()));
        let session = match client
            .new_session_with(&workspace, system_prompt, mcp, SESSION_TIMEOUT)
            .await
        {
            Ok(s) => s,
            Err(err) => {
                if err.is_auth_required() {
                    self.remember(harness_id, |k| k.signed_in = Some(false))
                        .await;
                }
                client.shutdown().await;
                return Err(err);
            }
        };
        let models = session.models.clone();
        self.remember(harness_id, |k| {
            k.signed_in = Some(true);
            k.models = models;
        })
        .await;
        let session_id = session.session_id;

        let old = {
            let mut map = self.sessions.lock().await;
            map.insert(
                conversation_id.to_string(),
                PooledSession {
                    harness_id: harness_id.to_string(),
                    prompt_hash: wanted,
                    client: Arc::clone(&client),
                    session_id: session_id.clone(),
                    token: token.clone(),
                    last_used: Instant::now(),
                },
            )
        };
        if let Some(prev) = old {
            prev.client.shutdown().await;
        }
        Ok(OpenSession {
            client,
            session_id,
            fresh: true,
            token,
        })
    }

    /// Reap pooled ACP subprocesses that have been idle longer than `idle_timeout`.
    pub async fn reap_idle(&self) -> usize {
        let now = Instant::now();
        let mut evicted = Vec::new();
        {
            let mut map = self.sessions.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, s)| now.duration_since(s.last_used) >= self.idle_timeout)
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                if let Some(entry) = map.remove(&k) {
                    evicted.push(entry.client);
                }
            }
        }
        let count = evicted.len();
        for client in evicted {
            client.shutdown().await;
        }
        count
    }

    /// Close a specific conversation's ACP subprocess.
    pub async fn close_session(&self, conversation_id: &str) {
        let removed = self.sessions.lock().await.remove(conversation_id);
        if let Some(entry) = removed {
            entry.client.shutdown().await;
        }
    }

    /// Gracefully terminate all pooled subprocesses (called on app shutdown).
    pub async fn shutdown_all(&self) {
        let all: Vec<Arc<AcpClient>> = {
            let mut map = self.sessions.lock().await;
            map.drain().map(|(_, s)| s.client).collect()
        };
        for client in all {
            client.shutdown().await;
        }
    }

    async fn remember(&self, harness_id: &str, f: impl FnOnce(&mut KnownState)) {
        let mut known = self.known.lock().await;
        f(known.entry(harness_id.to_string()).or_default());
    }

    /// Sign in with the harness's own ACP sign-in. The harness handles the account itself and
    /// Uggla never sees a token; when already signed in, Antigravity answers at once.
    pub async fn sign_in(&self, id: &str, shared: bool) -> Result<Option<String>, String> {
        self.sign_in_telling(id, shared, SIGN_IN_TIMEOUT, None)
            .await
    }

    /// Like [`Self::sign_in`], but returns as soon as the harness gives a link for the person to
    /// open. The sign-in then goes on in the background, and the list shows when it is done.
    pub async fn begin_sign_in(self: &Arc<Self>, id: &str, shared: bool) -> Result<SignIn, String> {
        let (tx, mut link) = tokio::sync::mpsc::channel(1);
        let (manager, id) = (Arc::clone(self), id.to_string());
        let mut work = tokio::spawn(async move {
            manager
                .sign_in_telling(&id, shared, LINK_SIGN_IN_TIMEOUT, Some(tx))
                .await
        });
        tokio::select! {
            biased;
            done = &mut work => done
                .map_err(|_| "the sign-in stopped unexpectedly".to_string())?
                .map(SignIn::Done),
            Some(link) = link.recv() => Ok(SignIn::Link(link)),
            () = tokio::time::sleep(SIGN_IN_TIMEOUT) => {
                work.abort();
                Err("the sign-in took too long".into())
            }
        }
    }

    async fn sign_in_telling(
        &self,
        id: &str,
        shared: bool,
        timeout: Duration,
        tell: Option<tokio::sync::mpsc::Sender<SignInLink>>,
    ) -> Result<Option<String>, String> {
        let adapter = self
            .adapter(id)
            .ok_or_else(|| format!("unknown harness: {id}"))?;
        // Refuse before starting anything when the adapter never signs in (Claude Code).
        if !adapter.can_sign_in() {
            return Err(adapter
                .sign_in_method(shared, &[])
                .err()
                .unwrap_or_else(|| format!("{} does not sign in through Uggla.", adapter.name())));
        }
        check_confined(adapter.as_ref(), shared)?;
        let spec = adapter.spawn_spec().map_err(|e| e.to_string())?;
        let client = AcpClient::spawn(&spec).await.map_err(|e| e.to_string())?;
        let mut links = client.sign_in_links();
        let relay = async move {
            // Waits for good once told, or when there is nobody to tell.
            if let Some(tell) = tell
                && links.changed().await.is_ok()
            {
                let link = links.borrow_and_update().clone();
                if let Some(link) = link {
                    let _ = tell.send(link).await;
                }
            }
            std::future::pending::<()>().await;
        };
        let outcome = async {
            let info = client
                .initialize(self.handshake_timeout)
                .await
                .map_err(|e| e.to_string())?;
            let method = adapter.sign_in_method(shared, &info.auth_methods)?;
            client
                .authenticate(&method, timeout)
                .await
                .map_err(|e| e.to_string())
        };
        let outcome = tokio::select! {
            done = outcome => done,
            () = relay => unreachable!("the relay never ends"),
        };
        client.shutdown().await;
        match outcome {
            Ok(reply) => {
                let account = account_label(&reply);
                let label = account.clone();
                self.remember(id, |k| {
                    k.signed_in = Some(true);
                    k.account = label;
                })
                .await;
                Ok(account)
            }
            Err(message) => {
                self.remember(id, |k| k.signed_in = Some(false)).await;
                Err(match adapter.confined_sign_in_help() {
                    Some(help) => format!("{message}\n\n{help}"),
                    None => message,
                })
            }
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SelectHarnessReq {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct PrewarmHarnessReq {
    #[serde(default)]
    pub conversation_id: String,
}

#[derive(Debug, Serialize)]
pub struct HarnessLoginResp {
    pub ok: bool,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Where the person finishes the sign-in; it is not done yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The code to type there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// `GET /v1/settings/harnesses`
pub(crate) async fn list_harnesses(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<HarnessesView>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let shared = state.edition == Edition::Hosted;
    Ok(Json(gov.harnesses.list(shared).await))
}

/// `POST /v1/settings/harnesses/select`
pub(crate) async fn select_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<SelectHarnessReq>,
) -> Result<Json<HarnessesView>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let shared = state.edition == Edition::Hosted;
    let view = gov
        .harnesses
        .select(&req.id, shared)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(view))
}

/// `GET /v1/settings/harnesses/active`: which harness answers chat, if any. Starts nothing.
pub(crate) async fn get_active_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ActiveHarness>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    Ok(Json(gov.harnesses.active().await))
}

/// `DELETE /v1/settings/harnesses/active`: chat goes back to Uggla's own model.
pub(crate) async fn clear_active_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<ActiveHarness>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    gov.harnesses.clear_active().await;
    Ok(Json(gov.harnesses.active().await))
}

/// `POST /v1/settings/harnesses/{id}/login`
pub(crate) async fn login_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<HarnessLoginResp>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let shared = state.edition == Edition::Hosted;
    let mut resp = HarnessLoginResp {
        ok: true,
        id,
        message: None,
        url: None,
        code: None,
    };
    match gov.harnesses.begin_sign_in(&resp.id, shared).await {
        Ok(SignIn::Done(account)) => {
            resp.message = Some(match account {
                Some(plan) => format!("Signed in ({plan})."),
                None => "Signed in.".to_string(),
            });
        }
        Ok(SignIn::Link(link)) => {
            resp.message = Some(match &link.code {
                Some(_) => "Open this page and enter the code to finish signing in.".into(),
                None => "Open this page to finish signing in.".into(),
            });
            resp.url = Some(link.url);
            resp.code = link.code;
        }
        Err(message) => {
            resp.ok = false;
            resp.message = Some(message);
        }
    }
    Ok(Json(resp))
}

/// `POST /v1/settings/harnesses/{id}/prewarm`
pub(crate) async fn prewarm_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<PrewarmHarnessReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let conv_id = if req.conversation_id.trim().is_empty() {
        "default"
    } else {
        req.conversation_id.trim()
    };
    // A real conversation is prewarmed with its bot's system prompt, so the first turn reuses it.
    let system_prompt = match uuid::Uuid::parse_str(conv_id) {
        Ok(session_id) => chat::bot_system_text(scope.as_ref(), session_id).await,
        Err(_) => None,
    };
    if let Some(adapter) = gov.harnesses.adapter(&id) {
        check_confined(adapter.as_ref(), state.edition == Edition::Hosted)
            .map_err(ApiError::bad_request)?;
    }
    let mcp_url = mcp_http::endpoint_url(state.edition);
    let OpenSession { session_id, .. } = gov
        .harnesses
        .session_for(
            conv_id,
            &id,
            None,
            system_prompt.as_ref().map(|p| p.text.as_str()),
            Some(&mcp_url),
        )
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "id": id,
        "session_id": session_id,
    })))
}

#[cfg(test)]
mod session_reuse_tests {
    use super::{prompt_hash, reuse_session};

    #[test]
    fn a_session_is_reused_only_for_the_same_harness_and_prompt() {
        let h = prompt_hash(Some("You are Pip. Say HOOT."));
        assert!(reuse_session("antigravity", h, "antigravity", h));
        assert!(!reuse_session("antigravity", h, "claude-code", h));
        let edited = prompt_hash(Some("You are Pip. Say CAW."));
        assert!(
            !reuse_session("antigravity", h, "antigravity", edited),
            "changed instructions must open a new session"
        );
        assert_ne!(prompt_hash(None), prompt_hash(Some("")));
    }
}
