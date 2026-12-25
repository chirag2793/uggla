//! Antigravity (`agy`) harness adapter using native ACP over stdio.
//!
//! Zero token handling: never reads Google OAuth tokens, cookies, or OS keyrings.
//! `agy` owns all authentication and routing.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;

use super::acp::{AcpAuthMethod, AcpError, AcpSpawnSpec, Dialect};
use super::confine::{Confine, Confinement};
use super::{HarnessAdapter, HarnessDiscovery, discover_via_acp, find_on_path};

pub const AGY_BINARY_ENV: &str = "UGGLA_AGY_BIN";

/// Uggla's own `agy` data folder, under `~/.gemini`, so Uggla's conversations and settings stay
/// apart from the person's. Their sign-in carries over, unless it is in a desktop keyring that
/// the confinement hides: see [`sign_in_command`].
pub const AGY_APP_DATA_DIR: &str = "uggla-agy";

/// The `toolPermission` Uggla runs `agy` with: ask before every tool, so each request can be
/// shown in the chat. Without it `agy` may act on its own (for example with `always-proceed`).
pub const AGY_TOOL_PERMISSION: &str = "strict";

/// The command with which a person signs `agy` in where it cannot reach the desktop keyring, as it
/// cannot when Uggla runs it. With no keyring `agy` prints a link, asks for the code, and keeps
/// the sign-in in its own data folder. Opening the keyring to it instead would show it every
/// password the person has there.
fn sign_in_command(program: &std::path::Path) -> String {
    let program = program.display().to_string().replace('\'', "'\\''");
    let resolv = ["/run/systemd/resolve", "/run/NetworkManager/resolv.conf"]
        .map(|p| format!("--ro-bind-try {p} {p}"))
        .join(" ");
    format!(
        "bwrap --dev-bind / / --tmpfs /run {resolv} --unsetenv DISPLAY --unsetenv WAYLAND_DISPLAY \
         '{program}' acp --login --app-data-dir {AGY_APP_DATA_DIR}"
    )
}

/// Make sure Uggla's own `agy` settings ask before every tool, keeping any other setting.
///
/// Returns an error, and Uggla then does not start `agy`, when the file cannot be read as a
/// JSON object or cannot be written: running `agy` unguarded is never the fallback.
pub fn ensure_tool_permission(gemini_dir: &std::path::Path) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    let dir = gemini_dir.join(AGY_APP_DATA_DIR);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("settings.json");
    let mut settings = match std::fs::read_to_string(&path) {
        Ok(text) if !text.trim().is_empty() => serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .filter(serde_json::Value::is_object)
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidData,
                    format!("{} is not a JSON object", path.display()),
                )
            })?,
        Ok(_) => serde_json::json!({}),
        Err(err) if err.kind() == ErrorKind::NotFound => serde_json::json!({}),
        Err(err) => return Err(err),
    };
    if settings
        .get("toolPermission")
        .and_then(serde_json::Value::as_str)
        == Some(AGY_TOOL_PERMISSION)
    {
        return Ok(path);
    }
    settings["toolPermission"] = serde_json::Value::from(AGY_TOOL_PERMISSION);
    let text = serde_json::to_string_pretty(&settings).map_err(Error::other)?;
    std::fs::write(&path, text)?;
    Ok(path)
}

/// Where Antigravity keeps the description of each MCP tool it was given. It reads these files
/// itself before using a tool; they hold nothing of the person's.
pub(super) fn tool_schema_dir() -> Option<PathBuf> {
    Some(gemini_dir()?.join(AGY_APP_DATA_DIR).join("mcp"))
}

/// `~/.gemini`, where `agy` resolves `--app-data-dir`.
fn gemini_dir() -> Option<PathBuf> {
    super::home_dir().map(|home| home.join(".gemini"))
}

#[derive(Debug, Default, Clone)]
pub struct AntigravityAdapter {
    binary_override: Option<PathBuf>,
}

impl AntigravityAdapter {
    #[must_use]
    pub fn new(binary_override: Option<PathBuf>) -> Self {
        Self { binary_override }
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(p) = &self.binary_override {
            return p.exists().then(|| p.clone());
        }
        if let Ok(env_path) = std::env::var(AGY_BINARY_ENV) {
            let trimmed = env_path.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                return p.exists().then_some(p);
            }
        }
        find_on_path("agy")
    }

    fn api_key_present() -> bool {
        std::env::var("GEMINI_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
            || std::env::var("GOOGLE_APPLICATION_CREDENTIALS")
                .ok()
                .is_some_and(|v| !v.trim().is_empty())
    }
}

#[async_trait]
impl HarnessAdapter for AntigravityAdapter {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn name(&self) -> &'static str {
        "Antigravity"
    }

    fn install_command(&self) -> &'static str {
        "curl -fsSL https://antigravity.google/install.sh | sh"
    }

    fn api_key_env_hint(&self) -> &'static str {
        "GEMINI_API_KEY"
    }

    fn has_api_key(&self) -> bool {
        Self::api_key_present()
    }

    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        let Some(program) = self.resolve_binary() else {
            return Err(AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "agy binary not found on PATH",
            )));
        };
        let gemini = gemini_dir().ok_or_else(|| {
            AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "cannot find the home folder for agy's settings",
            ))
        })?;
        ensure_tool_permission(&gemini).map_err(AcpError::Spawn)?;
        Ok(AcpSpawnSpec {
            program,
            // ACP is a subcommand of `agy`, not a flag: `agy --acp` exits with an error.
            // `--app-data-dir` takes a name relative to `~/.gemini`; an absolute path is refused.
            args: vec![
                "acp".into(),
                "--app-data-dir".into(),
                AGY_APP_DATA_DIR.into(),
            ],
            // Only its own key: nothing else of the server's reaches it.
            env: super::own_env(&["GEMINI_API_KEY", "GOOGLE_APPLICATION_CREDENTIALS"]),
            cwd: None,
            dialect: Dialect::Acp,
            confine: Some(Confine {
                writable: vec![gemini, super::default_workspace().map_err(AcpError::Spawn)?],
                readable: std::env::var_os("GOOGLE_APPLICATION_CREDENTIALS")
                    .map(PathBuf::from)
                    .into_iter()
                    .collect(),
                nests_seatbelt: false,
            }),
        })
    }

    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        discover_via_acp(
            self.spawn_spec(),
            timeout,
            "Install the Antigravity CLI (`agy`) and make sure it is on PATH.",
        )
        .await
    }

    fn confined_sign_in_help(&self) -> Option<String> {
        if Self::api_key_present() {
            return None;
        }
        let program = self.resolve_binary()?;
        let planned = super::confine::planned(&Confine::default());
        (planned == Confinement::Bubblewrap).then(|| {
            format!(
                "Uggla keeps agy away from your desktop keyring, so it needs a sign-in of its own, \
                 once. Run this in a terminal and follow the link:\n{}",
                sign_in_command(&program)
            )
        })
    }

    fn sign_in_method(&self, shared: bool, offered: &[AcpAuthMethod]) -> Result<String, String> {
        // On a shared server everyone must use the server's own key, never one person's Google
        // account. Locally, each person signs in with their own Google account inside `agy`.
        let wanted = if shared || Self::api_key_present() {
            "gemini-api-key"
        } else {
            "oauth-personal"
        };
        if offered.iter().any(|m| m.id == wanted) {
            Ok(wanted.to_string())
        } else {
            Err(format!(
                "This version of agy does not offer the `{wanted}` sign-in."
            ))
        }
    }
}
