//! Antigravity (`agy`) harness adapter using native ACP over stdio.
//!
//! Zero token handling: never reads Google OAuth tokens, cookies, or OS keyrings.
//! `agy` owns all authentication and routing.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;

use crate::acp::{AcpAuthMethod, AcpError, AcpSpawnSpec, Dialect};
use crate::confine::{Confine, Confinement};
use crate::{HarnessAdapter, HarnessDiscovery, discover_via_acp, locate};

pub const AGY_BINARY_ENV: &str = "UGGLA_AGY_BIN";
/// The name other programs that start `agy` use.
pub const AGY_COMMON_BINARY_ENV: &str = "AGY_BIN";

/// Which of `agy`'s ways to sign in to use, instead of the one Uggla picks.
pub const AUTH_METHOD_ENV: &str = "ANTIGRAVITY_ACP_AUTH_METHOD";
const AUTH_METHODS: [&str; 4] = [
    "oauth-personal",
    "oauth-business",
    "gemini-api-key",
    "agent-platform",
];

/// Uggla's own `agy` data folder, under `~/.gemini`, so Uggla's conversations and settings stay
/// apart from the person's. Their sign-in carries over, unless `agy` is shut in and it is in a
/// desktop keyring, which the confinement hides: see [`sign_in_command`].
pub const AGY_APP_DATA_DIR: &str = "uggla-agy";

/// The `toolPermission` Uggla runs `agy` with: ask before every tool, so each request can be
/// shown in the chat. Without it `agy` may act on its own (for example with `always-proceed`).
pub const AGY_TOOL_PERMISSION: &str = "strict";

/// The command with which a person signs `agy` in where it cannot reach the desktop keyring, as it
/// cannot when Uggla runs it shut in. With no keyring `agy` prints a link, asks for the code, and keeps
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
pub fn tool_schema_dir() -> Option<PathBuf> {
    Some(gemini_dir()?.join(AGY_APP_DATA_DIR).join("mcp"))
}

/// `~/.gemini`, where `agy` resolves `--app-data-dir`.
fn gemini_dir() -> Option<PathBuf> {
    crate::home_dir().map(|home| home.join(".gemini"))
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

    fn resolve_binary(&self) -> Result<Option<PathBuf>, AcpError> {
        locate::find(
            self.binary_override.as_deref(),
            &[AGY_BINARY_ENV, AGY_COMMON_BINARY_ENV],
            "agy",
            &[".local/bin/agy"],
        )
    }

    /// The way to sign in that the person chose, if they did.
    fn chosen_method() -> Result<Option<String>, String> {
        let Ok(value) = std::env::var(AUTH_METHOD_ENV) else {
            return Ok(None);
        };
        match value.trim() {
            "" => Ok(None),
            method if AUTH_METHODS.contains(&method) => Ok(Some(method.to_string())),
            other => Err(format!(
                "{AUTH_METHOD_ENV} is `{other}`, which is none of {}.",
                AUTH_METHODS.join(", ")
            )),
        }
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
        let Some(program) = self.resolve_binary()? else {
            return Err(AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "agy was not found on PATH or in ~/.local/bin",
            )));
        };
        let gemini = gemini_dir().ok_or_else(|| {
            AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "cannot find the home folder for agy's settings",
            ))
        })?;
        ensure_tool_permission(&gemini).map_err(AcpError::Spawn)?;
        // Only its own keys: nothing else of the server's reaches it.
        let mut env = crate::own_env(&["GEMINI_API_KEY", "GOOGLE_APPLICATION_CREDENTIALS"]);
        if Self::chosen_method().is_ok_and(|m| m.as_deref() == Some("agent-platform")) {
            // Google's own names for the project that pays and where it runs.
            env.extend(crate::own_env(&[
                "GOOGLE_CLOUD_PROJECT",
                "GOOGLE_CLOUD_LOCATION",
            ]));
        }
        let mut readable = locate::needed_by(&program);
        readable.extend(std::env::var_os("GOOGLE_APPLICATION_CREDENTIALS").map(PathBuf::from));
        Ok(AcpSpawnSpec {
            program,
            // ACP is a subcommand of `agy`, not a flag: `agy --acp` exits with an error.
            // `--app-data-dir` takes a name relative to `~/.gemini`; an absolute path is refused.
            args: vec![
                "acp".into(),
                "--app-data-dir".into(),
                AGY_APP_DATA_DIR.into(),
            ],
            env,
            cwd: None,
            dialect: Dialect::Acp,
            confine: Some(Confine {
                writable: vec![gemini, crate::default_workspace().map_err(AcpError::Spawn)?],
                readable,
                nests_seatbelt: false,
                open_by_default: true,
            }),
        })
    }

    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        discover_via_acp(
            self.spawn_spec(),
            timeout,
            "Install the Antigravity CLI (`agy`). Uggla looks on PATH and in ~/.local/bin; set \
             AGY_BIN if it is elsewhere.",
        )
        .await
    }

    fn confined_sign_in_help(&self) -> Option<String> {
        if Self::api_key_present() {
            return None;
        }
        let program = self.resolve_binary().ok()??;
        let planned = crate::confine::planned(&self.spawn_spec().ok()?.confine?);
        (planned == Confinement::Bubblewrap).then(|| {
            format!(
                "Uggla keeps agy away from your desktop keyring here, so it needs a sign-in of its own, \
                 once. Run this in a terminal and follow the link:\n{}",
                sign_in_command(&program)
            )
        })
    }

    fn sign_in_each_start(&self) -> Option<String> {
        // Only the ones that need nobody: a Google sign-in opens a page.
        Self::chosen_method()
            .ok()
            .flatten()
            .filter(|m| !m.starts_with("oauth-"))
    }

    fn can_choose_model(&self) -> bool {
        true
    }

    fn keeps_retrying(&self) -> bool {
        true
    }

    fn sign_in_method(&self, shared: bool, offered: &[AcpAuthMethod]) -> Result<String, String> {
        let chosen = Self::chosen_method()?;
        if shared && chosen.as_deref().is_some_and(|m| m.starts_with("oauth-")) {
            return Err("A shared server never uses one person's Google account.".into());
        }
        // On a shared server everyone must use the server's own key, never one person's Google
        // account. Locally, each person signs in with their own Google account inside `agy`.
        let wanted = match chosen.as_deref() {
            Some(chosen) => chosen,
            None if shared || Self::api_key_present() => "gemini-api-key",
            None => "oauth-personal",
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
