//! Keeps the coding agents: which one answers chat, their open sessions and their sign-ins.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::acp::{AcpClient, AcpError, ModelChoice, ModelMenu, SignInLink};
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

/// How long a harness stays off after its provider refused it.
const PAUSE: Duration = Duration::from_secs(60);

/// Refusals this close together are one refusal, reported in several ways.
const SAME_REFUSAL: Duration = Duration::from_millis(500);

/// Why a harness is off, and until when. Kept in a file, so restarting the server does not start
/// the harness again before its time.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pause {
    until: DateTime<Utc>,
    why: String,
}

/// Held for a whole turn: a conversation has one turn at a time, and the next one begins only when
/// a stopped one has put its session away.
pub struct TurnLock(#[allow(dead_code)] OwnedMutexGuard<()>);

/// What Uggla last learned about a harness from a sign-in or a session.
#[derive(Debug, Clone, Default)]
struct KnownState {
    signed_in: Option<bool>,
    account: Option<String>,
    kept: Kept,
}

/// What is kept about a harness when the server restarts, beside a [`Pause`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// The models its last session offered, to choose from before the next one opens.
    menu: ModelMenu,
    choice: ModelChoice,
}

impl Kept {
    /// A file that cannot be read only costs what was in it.
    fn load(file: &Path) -> Self {
        let Ok(bytes) = std::fs::read(file) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            tracing::warn!(%err, "the model chosen for a harness is not readable; using its own");
            Self::default()
        })
    }

    /// Written beside the file and moved into its place, so a crash leaves the old one whole.
    fn save(&self, file: &Path) -> std::io::Result<()> {
        let next = file.with_extension("json.new");
        std::fs::write(&next, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&next, file)
    }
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
    /// The model it was opened with.
    choice: ModelChoice,
    client: Arc<AcpClient>,
    session_id: String,
    /// Uggla's tools, for a program that takes them only when the session opens.
    token: Option<Arc<SessionToken>>,
    last_used: Instant,
}

/// The longest time between two looks for idle programs.
const REAP_EVERY: Duration = Duration::from_secs(30);

/// Ends several programs at once.
async fn shutdown_each(clients: Vec<Arc<AcpClient>>) {
    let mut all = tokio::task::JoinSet::new();
    for client in clients {
        all.spawn(async move { client.shutdown().await });
    }
    while all.join_next().await.is_some() {}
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

fn model_file(dir: &Path, harness_id: &str) -> PathBuf {
    dir.join(format!("{harness_id}-model.json"))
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
    turns: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Per conversation, the runs since its last turn whose harness did not start, so that it never
    /// got their message.
    unsent: Mutex<HashMap<String, Vec<uuid::Uuid>>>,
    /// Limits in a row for which a harness named no end.
    strikes: Mutex<HashMap<String, (u32, Option<Instant>)>>,
    pauses: Mutex<HashMap<String, Pause>>,
    /// Where pauses and the models are kept; `None` keeps them in memory only.
    state_dir: Option<PathBuf>,
    /// The server is stopping, so nothing new is started.
    stopping: std::sync::atomic::AtomicBool,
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
        let state_dir = crate::private_dir("harness-state")
            .inspect_err(
                |err| tracing::warn!(%err, "what is known about harnesses is not kept on disk"),
            )
            .ok();
        Self::build(
            adapters,
            DEFAULT_HANDSHAKE_TIMEOUT,
            DEFAULT_IDLE_TIMEOUT,
            state_dir,
        )
    }

    /// Keeps nothing on disk.
    #[must_use]
    pub fn with_timeouts(
        adapters: Vec<Arc<dyn HarnessAdapter>>,
        handshake_timeout: Duration,
        idle_timeout: Duration,
    ) -> Arc<Self> {
        Self::build(adapters, handshake_timeout, idle_timeout, None)
    }

    #[must_use]
    pub fn build(
        adapters: Vec<Arc<dyn HarnessAdapter>>,
        handshake_timeout: Duration,
        idle_timeout: Duration,
        state_dir: Option<PathBuf>,
    ) -> Arc<Self> {
        let known = state_dir.iter().flat_map(|dir| {
            adapters.iter().map(|a| {
                let state = KnownState {
                    kept: Kept::load(&model_file(dir, a.id())),
                    ..KnownState::default()
                };
                (a.id().to_string(), state)
            })
        });
        Arc::new(Self {
            known: Mutex::new(known.collect()),
            adapters,
            active_id: Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
            runs: std::sync::Mutex::new(HashSet::new()),
            tokens: Arc::default(),
            handshake_timeout,
            idle_timeout,
            turns: Mutex::new(HashMap::new()),
            unsent: Mutex::new(HashMap::new()),
            strikes: Mutex::new(HashMap::new()),
            pauses: Mutex::new(HashMap::new()),
            state_dir,
            stopping: std::sync::atomic::AtomicBool::new(false),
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
                Err(refused) => HarnessDiscovery::new(HarnessStatus::Error, Some(refused), None),
                Ok(()) => adapter.discover(self.handshake_timeout).await,
            };
            let mut state = known.get(adapter.id()).cloned().unwrap_or_default();
            if let Some(menu) = disc.menu {
                // Kept too, so that a choice from it is taken.
                if state.kept.menu != menu {
                    let menu = menu.clone();
                    self.remember(adapter.id(), |k| k.kept.menu = menu).await;
                }
                state.kept.menu = menu;
            }
            let by_themselves = adapter.sign_in_command();
            if by_themselves.is_some() {
                // The look at it has just told. What an earlier turn found may be out of date.
                state.signed_in = None;
                state.account = disc.account;
            }
            let mut status = disc.status;
            let mut auth_hint = disc.auth_hint;
            if status == HarnessStatus::Ready && state.signed_in == Some(false) {
                status = HarnessStatus::Unauthenticated;
                auth_hint.get_or_insert_with(|| {
                    if adapter.can_sign_in() {
                        format!("Sign in to {} to use it.", adapter.name())
                    } else {
                        adapter.sign_in_advice()
                    }
                });
            }
            if status == HarnessStatus::Ready && active.as_deref() == Some(adapter.id()) {
                status = HarnessStatus::InUse;
            }
            let efforts = state
                .kept
                .menu
                .efforts_for(state.kept.choice.model.as_deref())
                .to_vec();
            out.push(HarnessInfo {
                id: adapter.id().to_string(),
                name: adapter.name().to_string(),
                status,
                models: state.kept.menu.models,
                model: state.kept.choice.model,
                // Kept, but not in use with a model that does not have it.
                effort: state.kept.choice.effort.filter(|e| efforts.contains(e)),
                efforts,
                can_choose_model: adapter.can_choose_model(),
                error: disc.error,
                auth_hint,
                install_command: adapter.install_command().to_string(),
                api_key_env: adapter.api_key_env_hint().to_string(),
                api_key_configured: adapter.has_api_key(),
                can_sign_in: adapter.can_sign_in(),
                account: state.account,
                sign_in_command: by_themselves.map(str::to_string),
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
            let why = disc.error.or(disc.auth_hint).unwrap_or_default();
            return Err(format!(
                "{} is not ready (status: {:?}). {why}",
                adapter.name(),
                disc.status
            )
            .trim_end()
            .to_string());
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
        if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return Err(AcpError::Setup("the server is stopping".into()));
        }
        let wanted = prompt_hash(system_prompt);
        // A program that ended meanwhile cannot answer: its place is taken by a new one, which is
        // told the conversation so far.
        let gone = {
            let mut map = self.sessions.lock().await;
            let gone = map
                .get(conversation_id)
                .is_some_and(|s| s.client.is_closed());
            gone.then(|| map.remove(conversation_id)).flatten()
        };
        if let Some(gone) = gone {
            tracing::info!(
                harness = harness_id,
                "the harness had ended; starting it again"
            );
            gone.client.shutdown().await;
        }
        if let Some((left, why)) = self.paused(harness_id).await {
            return Err(AcpError::Paused { left, why });
        }
        let choice = self.kept(harness_id).await.choice;
        {
            let mut map = self.sessions.lock().await;
            if let Some(entry) = map.get_mut(conversation_id)
                && entry.choice == choice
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
        if let Some(method) = adapter.sign_in_each_start()
            && let Err(err) = client.authenticate(&method, SESSION_TIMEOUT).await
            && !err.is_already_signed_in()
        {
            client.shutdown().await;
            return Err(err);
        }
        let token = client
            .token_per_session()
            .then(|| Arc::new(SessionToken::new(Arc::clone(&self.tokens))));
        let mcp = mcp_url.zip(token.as_ref().map(|t| t.token()));
        let opened = async {
            let session = client
                .new_session_with(&workspace, system_prompt, mcp, SESSION_TIMEOUT)
                .await?;
            let menu = client
                .choose_model(
                    &session.session_id,
                    &choice,
                    session.menu(),
                    SESSION_TIMEOUT,
                )
                .await?;
            Ok::<_, AcpError>((session.session_id, menu))
        };
        let (session_id, menu) = match opened.await {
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
        self.remember(harness_id, |k| {
            k.signed_in = Some(true);
            k.kept.menu = menu;
        })
        .await;

        let old = {
            let mut map = self.sessions.lock().await;
            if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                drop(map);
                client.shutdown().await;
                return Err(AcpError::Setup("the server is stopping".into()));
            }
            map.insert(
                conversation_id.to_string(),
                PooledSession {
                    harness_id: harness_id.to_string(),
                    prompt_hash: wanted,
                    choice,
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

    /// Waits for the turn that `conversation_id` may still have, and takes the next one.
    pub async fn begin_turn(&self, conversation_id: &str) -> TurnLock {
        let turn = {
            let mut turns = self.turns.lock().await;
            // The ones nobody holds or waits for.
            turns.retain(|_, t| Arc::strong_count(t) > 1);
            Arc::clone(turns.entry(conversation_id.to_string()).or_default())
        };
        TurnLock(turn.lock_owned().await)
    }

    /// The harness did not start for `run_id`, so it never got the message.
    pub async fn not_sent(&self, conversation_id: &str, run_id: uuid::Uuid) {
        let mut unsent = self.unsent.lock().await;
        unsent
            .entry(conversation_id.to_string())
            .or_default()
            .push(run_id);
    }

    /// The runs of [`Self::not_sent`] since the conversation's last turn. They are forgotten here:
    /// the turn that asks hands their messages over.
    pub async fn take_unsent(&self, conversation_id: &str) -> Vec<uuid::Uuid> {
        let mut unsent = self.unsent.lock().await;
        unsent.remove(conversation_id).unwrap_or_default()
    }

    /// A turn is over and its session stays: it is idle from now on, not since the turn began.
    pub async fn end_turn(&self, conversation_id: &str) {
        if let Some(s) = self.sessions.lock().await.get_mut(conversation_id) {
            s.last_used = Instant::now();
        }
    }

    /// Ends `client` and all it started, and takes it out of the pool so that no turn gets it.
    pub async fn evict(&self, conversation_id: &str, client: &Arc<AcpClient>) {
        {
            let mut map = self.sessions.lock().await;
            // Another session may have taken its place.
            if map
                .get(conversation_id)
                .is_some_and(|s| Arc::ptr_eq(&s.client, client))
            {
                map.remove(conversation_id);
            }
        }
        client.shutdown().await;
    }

    /// A turn of `harness_id` went well, so limits before it no longer count.
    pub async fn provider_answered(&self, harness_id: &str) {
        self.strikes.lock().await.remove(harness_id);
    }

    /// Takes note that a provider refused `harness_id`. `true` when the harness must be stopped at
    /// once: it would only go on asking, which can get the account blocked. It is then not started
    /// again for a minute, also not by a restarted server.
    pub async fn provider_refused(
        &self,
        harness_id: &str,
        message: &str,
        reset: Option<Duration>,
    ) -> bool {
        if !self.adapter(harness_id).is_some_and(|a| a.keeps_retrying()) {
            return false;
        }
        {
            let mut strikes = self.strikes.lock().await;
            let (count, last) = strikes.entry(harness_id.to_string()).or_default();
            // Told twice, in its log and in an answer: still one refusal.
            let same = last.is_some_and(|at| at.elapsed() < SAME_REFUSAL);
            let before = if same { 0 } else { *count };
            let mut now = before;
            if !crate::quota::must_stop(message, reset, crate::quota::max_wait(), &mut now) {
                if now > before && !same {
                    (*count, *last) = (now, Some(Instant::now()));
                }
                return false;
            }
            strikes.remove(harness_id);
        }
        let pause = Pause {
            until: Utc::now() + PAUSE,
            why: message.chars().take(200).collect(),
        };
        if let Some(file) = self.pause_file(harness_id) {
            let kept = serde_json::to_vec(&pause)
                .map_err(std::io::Error::other)
                .and_then(|bytes| std::fs::write(&file, bytes));
            if let Err(err) = kept {
                tracing::warn!(%err, "could not keep the pause of a harness");
            }
        }
        self.pauses
            .lock()
            .await
            .insert(harness_id.to_string(), pause);
        true
    }

    fn pause_file(&self, harness_id: &str) -> Option<PathBuf> {
        Some(
            self.state_dir
                .as_ref()?
                .join(format!("{harness_id}-pause.json")),
        )
    }

    /// How long `harness_id` still stays off, and why.
    async fn paused(&self, harness_id: &str) -> Option<(Duration, String)> {
        let mut pauses = self.pauses.lock().await;
        let pause = match pauses.get(harness_id) {
            Some(p) => p.clone(),
            None => {
                let bytes = std::fs::read(self.pause_file(harness_id)?).ok()?;
                serde_json::from_slice(&bytes).ok()?
            }
        };
        match (pause.until - Utc::now()).to_std() {
            // A clock that was set back must not keep it off for longer.
            Ok(left) if !left.is_zero() => Some((left.min(PAUSE), pause.why)),
            _ => {
                pauses.remove(harness_id);
                if let Some(file) = self.pause_file(harness_id) {
                    let _ = std::fs::remove_file(file);
                }
                None
            }
        }
    }

    /// Ends the programs that nobody has used for `idle_timeout`. One that is answering stays,
    /// however long it takes. Returns how many were ended.
    pub async fn reap_idle(&self) -> usize {
        let now = Instant::now();
        let mut evicted = Vec::new();
        {
            let mut map = self.sessions.lock().await;
            let keys: Vec<String> = map
                .iter()
                // A turn holds its client, and can only get one while the map is locked.
                .filter(|(_, s)| Arc::strong_count(&s.client) == 1)
                .filter(|(_, s)| {
                    s.client.is_closed() || now.duration_since(s.last_used) >= self.idle_timeout
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                if let Some(entry) = map.remove(&k) {
                    evicted.push(entry.client);
                }
            }
        }
        let count = evicted.len();
        shutdown_each(evicted).await;
        count
    }

    /// Ends idle programs from time to time, for as long as the server runs.
    pub async fn reap_forever(&self) {
        let every = (self.idle_timeout / 10).clamp(Duration::from_millis(50), REAP_EVERY);
        loop {
            tokio::time::sleep(every).await;
            let ended = self.reap_idle().await;
            if ended > 0 {
                tracing::debug!(ended, "ended idle harness programs");
            }
        }
    }

    /// Choose the model `id` answers with. Open conversations move to it at their next turn, in a
    /// new session that is handed the earlier messages.
    pub async fn choose_model(&self, id: &str, mut choice: ModelChoice) -> Result<(), String> {
        let adapter = self
            .adapter(id)
            .ok_or_else(|| format!("unknown harness: {id}"))?;
        if !adapter.can_choose_model() {
            return Err(format!("{} chooses its own model.", adapter.name()));
        }
        let Kept { menu, choice: last } = self.kept(id).await;
        // An effort from before that the new model does not have goes, rather than keep the person
        // from choosing that model.
        if let Some(effort) = &choice.effort
            && last.effort.as_ref() == Some(effort)
            && choice.model != last.model
            && !menu.efforts_for(choice.model.as_deref()).contains(effort)
        {
            choice.effort = None;
        }
        let offered =
            |wanted: &Option<String>, has: &dyn Fn(&str) -> bool| wanted.as_deref().is_none_or(has);
        if !offered(&choice.model, &|m| menu.models.iter().any(|o| o.id == m)) {
            return Err(format!("{} does not offer that model.", adapter.name()));
        }
        if !offered(&choice.effort, &|e| {
            menu.efforts_for(choice.model.as_deref())
                .iter()
                .any(|o| o == e)
        }) {
            return Err(format!("{} does not offer that effort.", adapter.name()));
        }
        self.remember(id, |k| k.kept.choice = choice).await;
        Ok(())
    }

    async fn kept(&self, harness_id: &str) -> Kept {
        let known = self.known.lock().await;
        known
            .get(harness_id)
            .map(|k| k.kept.clone())
            .unwrap_or_default()
    }

    /// Close a specific conversation's ACP subprocess.
    pub async fn close_session(&self, conversation_id: &str) {
        let removed = self.sessions.lock().await.remove(conversation_id);
        if let Some(entry) = removed {
            entry.client.shutdown().await;
        }
    }

    /// The server stops: ends every program, also one that is answering, and starts no other.
    pub async fn stop(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::Release);
        self.shutdown_all().await;
    }

    /// Ends all pooled programs.
    pub async fn shutdown_all(&self) {
        let all: Vec<Arc<AcpClient>> = {
            let mut map = self.sessions.lock().await;
            map.drain().map(|(_, s)| s.client).collect()
        };
        shutdown_each(all).await;
    }

    /// Notes that `harness_id` turned out not to be signed in.
    pub async fn signed_out(&self, harness_id: &str) {
        self.remember(harness_id, |k| k.signed_in = Some(false))
            .await;
    }

    async fn remember(&self, harness_id: &str, f: impl FnOnce(&mut KnownState)) {
        let mut known = self.known.lock().await;
        let state = known.entry(harness_id.to_string()).or_default();
        let before = state.kept.clone();
        f(state);
        if state.kept != before
            && let Some(dir) = &self.state_dir
            && let Err(err) = state.kept.save(&model_file(dir, harness_id))
        {
            tracing::warn!(%err, "could not keep the model chosen for a harness");
        }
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
            match client.authenticate(&method, timeout).await {
                // It is what was wanted.
                Err(err) if err.is_already_signed_in() => Ok(serde_json::Value::Null),
                other => other.map_err(|e| e.to_string()),
            }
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

#[cfg(test)]
mod kept_tests {
    use super::*;

    #[test]
    fn a_broken_file_costs_only_what_was_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = model_file(dir.path(), "h");
        assert_eq!(Kept::load(&file), Kept::default());
        let kept = Kept {
            choice: ModelChoice {
                model: Some("m".into()),
                effort: None,
            },
            ..Kept::default()
        };
        kept.save(&file).unwrap();
        assert_eq!(Kept::load(&file), kept);
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(Kept::load(&file), Kept::default());
    }
}
