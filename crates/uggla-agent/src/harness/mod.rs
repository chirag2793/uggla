//! Pluggable ACP harness runtime, discovery, lifecycle manager, and HTTP handlers.
//!
//! Each harness runs locally using the user's own authenticated CLI session by default
//! (1 human = 1 login). On shared/hosted servers (`Edition::Hosted`), API-key mode is
//! required so coworkers do not share a single personal subscription.

pub mod acp;
pub mod antigravity;
pub mod claude_code;

use std::collections::HashMap;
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
use acp::{AcpClient, AcpError, AcpSpawnSpec, HarnessModel};
use antigravity::AntigravityAdapter;
use claude_code::ClaudeCodeAdapter;

const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessDiscovery {
    pub status: HarnessStatus,
    pub models: Vec<HarnessModel>,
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
}

/// Response payload for `GET /v1/settings/harnesses`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessesView {
    pub shared_server_mode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_id: Option<String>,
    pub harnesses: Vec<HarnessInfo>,
}

/// Common interface implemented by Antigravity, Claude Code, and future harnesses (Pi, Codex).
#[async_trait]
pub trait HarnessAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn install_command(&self) -> &'static str;
    fn api_key_env_hint(&self) -> &'static str;
    fn has_api_key(&self) -> bool;
    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError>;
    async fn discover(&self, timeout: Duration) -> HarnessDiscovery;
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
    client: Arc<AcpClient>,
    session_id: String,
    last_used: Instant,
}

/// Shared lifecycle manager: discovers harnesses, prewarms active subprocesses,
/// reuses processes across turns, reaps idle sessions, and shuts down cleanly.
pub struct HarnessManager {
    adapters: Vec<Arc<dyn HarnessAdapter>>,
    active_id: Mutex<Option<String>>,
    sessions: Mutex<HashMap<String, PooledSession>>,
    handshake_timeout: Duration,
    idle_timeout: Duration,
}

impl HarnessManager {
    #[must_use]
    pub fn with_defaults() -> Arc<Self> {
        Self::new(vec![
            Arc::new(AntigravityAdapter::new(None)),
            Arc::new(ClaudeCodeAdapter::new(None, None)),
        ])
    }

    #[must_use]
    pub fn new(adapters: Vec<Arc<dyn HarnessAdapter>>) -> Arc<Self> {
        Arc::new(Self {
            adapters,
            active_id: Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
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
    pub async fn list(&self, shared_server_mode: bool) -> HarnessesView {
        let mut active = self.active_id.lock().await.clone();
        let mut out = Vec::with_capacity(self.adapters.len());
        for adapter in &self.adapters {
            let disc = adapter.discover(self.handshake_timeout).await;
            let mut status = disc.status;
            if status == HarnessStatus::Ready {
                if active.is_none() {
                    active = Some(adapter.id().to_string());
                    *self.active_id.lock().await = active.clone();
                }
                if active.as_deref() == Some(adapter.id()) {
                    status = HarnessStatus::InUse;
                }
            }
            out.push(HarnessInfo {
                id: adapter.id().to_string(),
                name: adapter.name().to_string(),
                status,
                models: disc.models,
                error: disc.error,
                auth_hint: disc.auth_hint,
                install_command: adapter.install_command().to_string(),
                api_key_env: adapter.api_key_env_hint().to_string(),
                api_key_configured: adapter.has_api_key(),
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
        if shared_server_mode && !adapter.has_api_key() {
            return Err(format!(
                "Shared server mode requires {} to be configured before activating {}.",
                adapter.api_key_env_hint(),
                adapter.name()
            ));
        }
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

    /// Prewarm or reuse a live ACP subprocess for `conversation_id`.
    pub async fn prewarm(
        &self,
        conversation_id: &str,
        harness_id: &str,
        cwd: Option<&str>,
    ) -> Result<(Arc<AcpClient>, String), AcpError> {
        {
            let mut map = self.sessions.lock().await;
            if let Some(entry) = map.get_mut(conversation_id)
                && entry.harness_id == harness_id
            {
                entry.last_used = Instant::now();
                return Ok((Arc::clone(&entry.client), entry.session_id.clone()));
            }
        }

        let adapter = self.adapter(harness_id).ok_or_else(|| {
            AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("unknown harness: {harness_id}"),
            ))
        })?;
        let spec = adapter.spawn_spec()?;
        let client = AcpClient::spawn(&spec).await?;
        if let Err(err) = client.initialize(self.handshake_timeout).await {
            client.shutdown().await;
            return Err(err);
        }
        let session_id = match client.new_session(cwd, self.handshake_timeout).await {
            Ok(id) => id,
            Err(err) => {
                client.shutdown().await;
                return Err(err);
            }
        };

        let old = {
            let mut map = self.sessions.lock().await;
            map.insert(
                conversation_id.to_string(),
                PooledSession {
                    harness_id: harness_id.to_string(),
                    client: Arc::clone(&client),
                    session_id: session_id.clone(),
                    last_used: Instant::now(),
                },
            )
        };
        if let Some(prev) = old {
            prev.client.shutdown().await;
        }
        Ok((client, session_id))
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

    /// Trigger the built-in login flow for a harness.
    pub async fn trigger_login(&self, id: &str) -> Result<serde_json::Value, AcpError> {
        let adapter = self.adapter(id).ok_or_else(|| {
            AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("unknown harness: {id}"),
            ))
        })?;
        let spec = adapter.spawn_spec()?;
        let client = AcpClient::spawn(&spec).await?;
        let res = client.trigger_login(Duration::from_secs(30)).await;
        client.shutdown().await;
        res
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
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

/// `POST /v1/settings/harnesses/{id}/login`
pub(crate) async fn login_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<HarnessLoginResp>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    match gov.harnesses.trigger_login(&id).await {
        Ok(val) => Ok(Json(HarnessLoginResp {
            ok: true,
            id,
            message: val
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            url: val
                .get("url")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
        })),
        Err(err) => Ok(Json(HarnessLoginResp {
            ok: false,
            id,
            message: Some(err.to_string()),
            url: None,
        })),
    }
}

/// `POST /v1/settings/harnesses/{id}/prewarm`
pub(crate) async fn prewarm_harness(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<PrewarmHarnessReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let conv_id = if req.conversation_id.trim().is_empty() {
        "default"
    } else {
        req.conversation_id.trim()
    };
    let (_client, session_id) = gov
        .harnesses
        .prewarm(conv_id, &id, None)
        .await
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "id": id,
        "session_id": session_id,
    })))
}
