//! Antigravity (`agy`) harness adapter using native ACP over stdio.
//!
//! Zero token handling: never reads Google OAuth tokens, cookies, or OS keyrings.
//! `agy` owns all authentication and routing.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;

use crate::acp::{AcpAuthMethod, AcpError, AcpSpawnSpec, Dialect};
use crate::confine::{Confine, Confinement};
use crate::{HarnessAdapter, HarnessDiscovery, discover_via_acp, find_on_path};

pub const AGY_BINARY_ENV: &str = "UGGLA_AGY_BIN";
/// Where other tools look for `agy`; used when it names a file that is there.
pub const AGY_SHARED_BINARY_ENV: &str = "AGY_BIN";
/// Which of `agy`'s sign-in methods to use, in place of the one Uggla would pick.
pub const AUTH_METHOD_ENV: &str = "ANTIGRAVITY_ACP_AUTH_METHOD";

const OAUTH_PERSONAL: &str = "oauth-personal";
const API_KEY: &str = "gemini-api-key";
const AGENT_PLATFORM: &str = "agent-platform";
const AUTH_METHODS: [&str; 4] = [OAUTH_PERSONAL, "oauth-business", API_KEY, AGENT_PLATFORM];

/// The sign-in method the person set, if any.
fn chosen_method(value: Option<&str>) -> Result<Option<&'static str>, String> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    match AUTH_METHODS.iter().find(|m| **m == value) {
        Some(method) => Ok(Some(method)),
        None => Err(format!(
            "{AUTH_METHOD_ENV} is `{value}`; it can be {}.",
            AUTH_METHODS.join(", ")
        )),
    }
}

fn method_from_env() -> Result<Option<&'static str>, String> {
    chosen_method(std::env::var(AUTH_METHOD_ENV).ok().as_deref())
}

/// The sign-in to ask `agy` for.
fn pick_method(
    chosen: Option<&'static str>,
    shared: bool,
    has_key: bool,
    offered: &[AcpAuthMethod],
) -> Result<String, String> {
    // On a shared server everyone must use the server's own key, never one person's Google
    // account. Locally, each person signs in with their own Google account inside `agy`.
    let wanted = match chosen {
        Some(method) if !shared || matches!(method, API_KEY | AGENT_PLATFORM) => method,
        _ if shared || has_key => API_KEY,
        _ => OAUTH_PERSONAL,
    };
    if offered.iter().any(|m| m.id == wanted) {
        Ok(wanted.to_string())
    } else {
        Err(format!(
            "This version of agy does not offer the `{wanted}` sign-in."
        ))
    }
}

/// Where `agy` is: what Uggla's own setting names and nothing else if it is set, then `AGY_BIN`,
/// `PATH`, and the folder the official installer uses, which a server started from a desktop or
/// a service often does not have on its `PATH`.
fn find_agy(
    var: impl Fn(&str) -> Option<OsString>,
    on_path: impl FnOnce() -> Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let named = |name: &str| {
        var(name)
            .map(|v| v.to_string_lossy().trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(p) = named(AGY_BINARY_ENV) {
        return p.is_file().then_some(p);
    }
    named(AGY_SHARED_BINARY_ENV)
        .filter(|p| p.is_file())
        .or_else(on_path)
        .or_else(|| {
            let name = format!("agy{}", std::env::consts::EXE_SUFFIX);
            Some(home?.join(".local/bin").join(name)).filter(|p| p.is_file())
        })
}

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

    fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(p) = &self.binary_override {
            return p.exists().then(|| p.clone());
        }
        find_agy(
            |name| std::env::var_os(name),
            || find_on_path("agy"),
            crate::home_dir(),
        )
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
            env: crate::own_env(&[
                "GEMINI_API_KEY",
                "GOOGLE_APPLICATION_CREDENTIALS",
                // Not secret: the `agent-platform` sign-in needs them.
                "GOOGLE_CLOUD_PROJECT",
                "GOOGLE_CLOUD_LOCATION",
            ]),
            cwd: None,
            dialect: Dialect::Acp,
            confine: Some(Confine {
                writable: vec![gemini, crate::default_workspace().map_err(AcpError::Spawn)?],
                readable: std::env::var_os("GOOGLE_APPLICATION_CREDENTIALS")
                    .map(PathBuf::from)
                    .into_iter()
                    .collect(),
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
        let program = self.resolve_binary()?;
        let planned = crate::confine::planned(&self.spawn_spec().ok()?.confine?);
        (planned == Confinement::Bubblewrap).then(|| {
            format!(
                "Uggla keeps agy away from your desktop keyring here, so it needs a sign-in of its own, \
                 once. Run this in a terminal and follow the link:\n{}",
                sign_in_command(&program)
            )
        })
    }

    fn sign_in_method(&self, shared: bool, offered: &[AcpAuthMethod]) -> Result<String, String> {
        pick_method(method_from_env()?, shared, Self::api_key_present(), offered)
    }

    fn sign_in_each_start(&self) -> Option<String> {
        // Only the ones that need nobody: a Google sign-in opens a page.
        method_from_env()
            .ok()
            .flatten()
            .filter(|m| matches!(*m, API_KEY | AGENT_PLATFORM))
            .map(str::to_string)
    }

    fn can_choose_model(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered() -> Vec<AcpAuthMethod> {
        [OAUTH_PERSONAL, API_KEY, AGENT_PLATFORM]
            .map(|id| AcpAuthMethod {
                id: id.into(),
                name: id.into(),
                description: None,
            })
            .to_vec()
    }

    #[test]
    fn agy_is_found_where_it_is_named_on_path_or_where_its_installer_puts_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let p = dir.path().join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "").unwrap();
            p
        };
        let (own, shared, on_path) = (file("own"), file("shared"), file("path/agy"));
        let home = dir.path().join("home");
        let installed = home.join(format!(".local/bin/agy{}", std::env::consts::EXE_SUFFIX));
        let find = |uggla: Option<&PathBuf>, agy: Option<&PathBuf>, path: Option<&PathBuf>| {
            find_agy(
                |name| match name {
                    AGY_BINARY_ENV => uggla.map(|p| p.clone().into()),
                    AGY_SHARED_BINARY_ENV => agy.map(|p| p.clone().into()),
                    other => panic!("asked for {other}"),
                },
                || path.cloned(),
                Some(home.clone()),
            )
        };
        assert_eq!(find(None, None, None), None, "not installed yet");
        file(
            installed
                .strip_prefix(dir.path())
                .unwrap()
                .to_str()
                .unwrap(),
        );

        assert_eq!(find(Some(&own), Some(&shared), Some(&on_path)), Some(own));
        assert_eq!(find(None, Some(&shared), Some(&on_path)), Some(shared));
        assert_eq!(find(None, None, Some(&on_path)), Some(on_path.clone()));
        assert_eq!(find(None, None, None), Some(installed));
        let gone = dir.path().join("gone");
        assert_eq!(find(None, Some(&gone), Some(&on_path)), Some(on_path));
        assert_eq!(
            find(Some(&gone), None, None),
            None,
            "Uggla's own setting is never passed over in silence"
        );
    }

    #[test]
    fn the_sign_in_method_can_be_set_and_a_shared_server_never_uses_a_person() {
        let pick = |set: Option<&str>, shared, key| {
            pick_method(chosen_method(set)?, shared, key, &offered())
        };
        assert_eq!(pick(None, false, false).unwrap(), OAUTH_PERSONAL);
        assert_eq!(pick(None, false, true).unwrap(), API_KEY);
        assert_eq!(pick(Some(" "), false, false).unwrap(), OAUTH_PERSONAL);
        assert_eq!(
            pick(Some(OAUTH_PERSONAL), false, true).unwrap(),
            OAUTH_PERSONAL
        );
        assert_eq!(
            pick(Some(AGENT_PLATFORM), false, false).unwrap(),
            AGENT_PLATFORM
        );
        assert_eq!(pick(Some(OAUTH_PERSONAL), true, false).unwrap(), API_KEY);
        // agy 1.6.7 does not offer it.
        assert!(pick(Some("oauth-business"), false, false).is_err());
        assert!(
            pick(Some("password"), false, false)
                .unwrap_err()
                .contains("agent-platform")
        );
    }
}
