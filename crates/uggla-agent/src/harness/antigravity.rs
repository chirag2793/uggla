//! Antigravity (`agy`) harness adapter using native ACP over stdio.
//!
//! Zero token handling: never reads Google OAuth tokens, cookies, or OS keyrings.
//! `agy` owns all authentication and routing.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;

use super::acp::{AcpAuthMethod, AcpError, AcpSpawnSpec};
use super::{HarnessAdapter, HarnessDiscovery, discover_via_acp, find_on_path};

pub const AGY_BINARY_ENV: &str = "UGGLA_AGY_BIN";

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
        Ok(AcpSpawnSpec {
            program,
            // ACP is a subcommand of `agy`, not a flag: `agy --acp` exits with an error.
            args: vec!["acp".into()],
            env: Vec::new(),
            cwd: None,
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
