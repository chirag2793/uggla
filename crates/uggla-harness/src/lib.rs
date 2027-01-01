//! Coding agents on this computer (Antigravity, Claude Code, Codex): finding them, shutting them
//! in, and keeping their sessions. Knows nothing of the web API or how a run's tools work.
//!
//! Each harness runs locally using the user's own authenticated CLI session by default
//! (1 human = 1 login). On shared/hosted servers (`Edition::Hosted`) harnesses are turned off: they
//! would run on the server itself, with its network, not in a bot's computer.

pub mod acp;
pub mod antigravity;
mod claude_cli;
pub mod claude_code;
pub mod codex;
pub mod confine;
mod failure;
mod locate;
mod manager;
pub mod mcp_server;
pub mod quota;
mod tree;
mod usage;

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use acp::{AcpAuthMethod, AcpClient, AcpError, AcpSpawnSpec, HarnessModel, ModelMenu};
use confine::Confinement;
pub use failure::Failure;
pub use manager::{HarnessManager, OpenSession, SESSION_TIMEOUT, SignIn, TurnLock};
pub use tree::Proc;
pub use usage::TurnUsage;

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
    /// The models it offers, where a look at it already tells.
    #[serde(skip)]
    pub menu: Option<ModelMenu>,
    /// How the person is signed in, such as "Claude max", where a look at it already tells.
    #[serde(skip)]
    pub account: Option<String>,
}

impl HarnessDiscovery {
    #[must_use]
    pub fn new(status: HarnessStatus, error: Option<String>, auth_hint: Option<String>) -> Self {
        Self {
            status,
            error,
            auth_hint,
            menu: None,
            account: None,
        }
    }
}

/// API payload describing one harness in the selector UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub id: String,
    pub name: String,
    pub status: HarnessStatus,
    pub models: Vec<HarnessModel>,
    /// The model and reasoning effort the person chose; without one, the harness's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The reasoning efforts it offers.
    pub efforts: Vec<String>,
    pub can_choose_model: bool,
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
    /// The command with which the person signs in, in a terminal of their own. Uggla never runs it.
    /// Set only where a harness uses the person's own sign-in and Uggla has no part in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in_command: Option<String>,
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
    /// The command with which the person signs in by themselves, where Uggla has no part in it.
    fn sign_in_command(&self) -> Option<&'static str> {
        None
    }
    /// What to do when a sign-in fails because the program is shut in, if there is a way.
    fn confined_sign_in_help(&self) -> Option<String> {
        None
    }
    /// A sign-in to do each time the program starts: one the person set that needs nobody there.
    fn sign_in_each_start(&self) -> Option<String> {
        None
    }
    /// Whether the person can choose the model it answers with in Uggla.
    fn can_choose_model(&self) -> bool {
        false
    }
    /// What the person does when this harness is signed out or its key is refused.
    fn sign_in_advice(&self) -> String {
        format!(
            "Sign in to {} under Settings → Models → Harness, then try again.",
            self.name()
        )
    }
    /// Whether this harness goes on asking a provider that refuses it, so that Uggla has to stop
    /// it and leave it off for a while (see [`HarnessManager::provider_refused`]).
    fn keeps_retrying(&self) -> bool {
        false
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
    let spec = match spec {
        Ok(spec) => spec,
        // It may well be installed, only not where the person said.
        Err(err @ AcpError::Setup(_)) => {
            return HarnessDiscovery::new(HarnessStatus::Error, Some(err.to_string()), None);
        }
        Err(_) => {
            return HarnessDiscovery::new(
                HarnessStatus::NotInstalled,
                None,
                Some(install_hint.to_string()),
            );
        }
    };
    let client = match AcpClient::spawn(&spec).await {
        Ok(c) => c,
        Err(err) => {
            return HarnessDiscovery::new(HarnessStatus::Error, Some(err.to_string()), None);
        }
    };
    let result = match client.initialize(timeout).await {
        Ok(_) => HarnessDiscovery::new(HarnessStatus::Ready, None, None),
        Err(err) => HarnessDiscovery::new(HarnessStatus::Error, Some(err.to_string()), None),
    };
    client.shutdown().await;
    result
}

/// The person's home folder (`HOME`, or `USERPROFILE` on Windows).
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|h| !h.is_empty()))
        .map(PathBuf::from)
}

/// The folder a harness session works in when the caller names none: a folder of Uggla's own
/// in the person's home, so the harness never starts in the server's working directory. Not in
/// the shared temp folder, where another user could create the folder first.
pub fn default_workspace() -> std::io::Result<PathBuf> {
    private_dir("harness-workspace")
}

/// A folder of Uggla's own in the person's home that only they can open, created if missing.
pub fn private_dir(name: &str) -> std::io::Result<PathBuf> {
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
pub fn own_env(names: &[&str]) -> Vec<(String, String)> {
    names
        .iter()
        .filter_map(|n| Some(((*n).to_string(), std::env::var(n).ok()?)))
        .filter(|(_, v)| !v.trim().is_empty())
        .collect()
}

/// Refuse a harness that must be shut in and cannot be.
pub fn check_confined(adapter: &dyn HarnessAdapter, shared: bool) -> Result<(), String> {
    if shared {
        return confine::allowed(&confine::Confine::default(), true);
    }
    match adapter.spawn_spec().ok().and_then(|s| s.confine) {
        Some(needs) => confine::allowed(&needs, shared),
        None => Ok(()),
    }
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
