//! Keeps the coding agents: which one answers chat, their open sessions and their sign-ins.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use crate::acp::{AcpClient, AcpError, HarnessModel, SignInLink};
use crate::antigravity::AntigravityAdapter;
use crate::claude_code::ClaudeCodeAdapter;
use crate::codex::CodexAdapter;
use crate::mcp_server::{RunTokens, SessionToken};
use crate::{
    ActiveHarness, HarnessAdapter, HarnessDiscovery, HarnessInfo, HarnessStatus, HarnessesView,
    check_confined, confine, default_workspace,
};

const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// `session/new` loads the person's settings and models, which takes a few seconds.
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(30);
/// A first sign-in waits for the person to finish in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(180);
/// Longer when the person has to open a link on another device and type a code there.
const LINK_SIGN_IN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// What Uggla last learned about a harness from a sign-in or a session.
#[derive(Debug, Clone, Default)]
struct KnownState {
    signed_in: Option<bool>,
    account: Option<String>,
    models: Vec<HarnessModel>,
}

/// The plan name Antigravity puts in `_meta.antigravity.tier.name`, if any.
fn account_label(reply: &serde_json::Value) -> Option<String> {
    reply
        .pointer("/_meta/antigravity/tier/name")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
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
pub struct OpenSession {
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
    tokens: Arc<RunTokens>,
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
            tokens: Arc::default(),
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
            tokens: Arc::default(),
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

    /// The tokens that stand for the runs a harness is working on.
    #[must_use]
    pub fn tokens(&self) -> &RunTokens {
        &self.tokens
    }

    /// Whether a harness is answering `run_id` right now.
    pub fn owns_run(&self, run_id: uuid::Uuid) -> bool {
        self.runs.lock().is_ok_and(|r| r.contains(&run_id))
    }

    pub fn claim_run(&self, run_id: uuid::Uuid) {
        if let Ok(mut r) = self.runs.lock() {
            r.insert(run_id);
        }
    }

    pub fn release_run(&self, run_id: uuid::Uuid) {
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
    pub async fn session_for(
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
            .then(|| Arc::new(SessionToken::new(Arc::clone(&self.tokens))));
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
