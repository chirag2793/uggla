//! Antigravity (`agy`) harness adapter using native ACP over stdio.
//!
//! Zero token handling: never reads Google OAuth tokens, cookies, or OS keyrings.
//! `agy` owns all authentication and routing.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;

use super::acp::{AcpClient, AcpError, AcpSpawnSpec};
use super::{HarnessAdapter, HarnessDiscovery, HarnessStatus, find_on_path};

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
            args: vec!["--acp".into()],
            env: Vec::new(),
            cwd: None,
        })
    }

    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        let Ok(spec) = self.spawn_spec() else {
            return HarnessDiscovery {
                status: HarnessStatus::NotInstalled,
                models: Vec::new(),
                error: None,
                auth_hint: Some("Install Antigravity CLI (`agy`) and ensure it is on PATH.".into()),
            };
        };

        let client = match AcpClient::spawn(&spec).await {
            Ok(c) => c,
            Err(err) => {
                return HarnessDiscovery {
                    status: HarnessStatus::Error,
                    models: Vec::new(),
                    error: Some(err.to_string()),
                    auth_hint: None,
                };
            }
        };

        let result = match client.initialize(timeout).await {
            Ok(info) => {
                if info.authenticated || Self::api_key_present() {
                    HarnessDiscovery {
                        status: HarnessStatus::Ready,
                        models: info.models,
                        error: None,
                        auth_hint: None,
                    }
                } else {
                    HarnessDiscovery {
                        status: HarnessStatus::Unauthenticated,
                        models: info.models,
                        error: None,
                        auth_hint: Some("Sign in with your Google account via `agy`.".into()),
                    }
                }
            }
            Err(AcpError::Rpc { message, .. })
                if message.to_ascii_lowercase().contains("auth")
                    || message.to_ascii_lowercase().contains("sign in")
                    || message.to_ascii_lowercase().contains("login") =>
            {
                HarnessDiscovery {
                    status: HarnessStatus::Unauthenticated,
                    models: Vec::new(),
                    error: None,
                    auth_hint: Some("Sign in with your Google account via `agy`.".into()),
                }
            }
            Err(err) => HarnessDiscovery {
                status: HarnessStatus::Error,
                models: Vec::new(),
                error: Some(err.to_string()),
                auth_hint: None,
            },
        };

        client.shutdown().await;
        result
    }
}
