//! Claude Code harness adapter via `@agentclientprotocol/claude-agent-acp`.
//!
//! Claude Code does not expose a native `--acp` flag, so we connect through the official
//! ACP stdio adapter package while honoring `CLAUDE_CODE_EXECUTABLE` and optional custom
//! binary path overrides. Zero token handling: never reads Anthropic OAuth tokens or keyrings.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::process::Command;

use super::acp::{AcpAuthMethod, AcpError, AcpSpawnSpec};
use super::{HarnessAdapter, HarnessDiscovery, HarnessStatus, discover_via_acp, find_on_path};

pub const CLAUDE_ACP_BIN_ENV: &str = "UGGLA_CLAUDE_ACP_BIN";
pub const CLAUDE_EXECUTABLE_ENV: &str = "CLAUDE_CODE_EXECUTABLE";

#[derive(Debug, Default, Clone)]
pub struct ClaudeCodeAdapter {
    acp_override: Option<PathBuf>,
    claude_override: Option<PathBuf>,
}

impl ClaudeCodeAdapter {
    #[must_use]
    pub fn new(acp_override: Option<PathBuf>, claude_override: Option<PathBuf>) -> Self {
        Self {
            acp_override,
            claude_override,
        }
    }

    fn resolve_claude_cli(&self) -> Option<PathBuf> {
        if let Some(p) = &self.claude_override {
            return p.exists().then(|| p.clone());
        }
        if let Ok(env_path) = std::env::var(CLAUDE_EXECUTABLE_ENV) {
            let trimmed = env_path.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                return p.exists().then_some(p);
            }
        }
        find_on_path("claude")
    }

    fn resolve_acp_binary(&self) -> Option<PathBuf> {
        if let Some(p) = &self.acp_override {
            return p.exists().then(|| p.clone());
        }
        if let Ok(env_path) = std::env::var(CLAUDE_ACP_BIN_ENV) {
            let trimmed = env_path.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                return p.exists().then_some(p);
            }
        }
        find_on_path("claude-agent-acp")
    }

    fn api_key_present() -> bool {
        std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
    }

    /// Optional lightweight one-shot call via `claude -p --output-format json` for
    /// tool-free background work (title generation, summarization).
    pub async fn run_one_shot(&self, prompt: &str, timeout: Duration) -> Result<Value, AcpError> {
        let Some(claude_bin) = self.resolve_claude_cli() else {
            return Err(AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "claude binary not found on PATH",
            )));
        };
        let mut cmd = Command::new(claude_bin);
        cmd.args(["-p", prompt, "--output-format", "json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output = tokio::time::timeout(timeout, cmd.output())
            .await
            .map_err(|_| AcpError::Timeout(timeout))?
            .map_err(AcpError::Io)?;
        if !output.status.success() {
            return Err(AcpError::Rpc {
                code: output.status.code().unwrap_or(-1).into(),
                message: "claude one-shot command failed".into(),
            });
        }
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}

#[async_trait]
impl HarnessAdapter for ClaudeCodeAdapter {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn name(&self) -> &'static str {
        "Claude Code"
    }

    fn install_command(&self) -> &'static str {
        "npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp"
    }

    fn api_key_env_hint(&self) -> &'static str {
        "ANTHROPIC_API_KEY"
    }

    fn has_api_key(&self) -> bool {
        Self::api_key_present()
    }

    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        let mut env = Vec::new();
        if let Some(claude) = self.resolve_claude_cli() {
            env.push((
                CLAUDE_EXECUTABLE_ENV.into(),
                claude.to_string_lossy().into_owned(),
            ));
        }
        if let Some(acp_bin) = self.resolve_acp_binary() {
            return Ok(AcpSpawnSpec {
                program: acp_bin,
                args: Vec::new(),
                env,
                cwd: None,
            });
        }
        Err(AcpError::Spawn(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "claude-agent-acp binary not found on PATH",
        )))
    }

    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        // Anthropic does not allow Claude subscription sign-in in third-party apps
        // (docs/roadmap.md), so Claude Code runs here only with an Anthropic API key.
        let install_hint = "Install `@agentclientprotocol/claude-agent-acp` and the `claude` CLI.";
        if self.spawn_spec().is_err() {
            return discover_via_acp(self.spawn_spec(), timeout, install_hint).await;
        }
        if !Self::api_key_present() {
            return HarnessDiscovery {
                status: HarnessStatus::Unauthenticated,
                error: None,
                auth_hint: Some(
                    "Claude Code runs here with an Anthropic API key only. Set ANTHROPIC_API_KEY \
                     for the Uggla server and restart it."
                        .into(),
                ),
            };
        }
        discover_via_acp(self.spawn_spec(), timeout, install_hint).await
    }

    fn can_sign_in(&self) -> bool {
        false
    }

    fn sign_in_method(&self, _shared: bool, _offered: &[AcpAuthMethod]) -> Result<String, String> {
        Err(
            "Claude Code uses an Anthropic API key here, not a Claude account sign-in. \
             Set ANTHROPIC_API_KEY for the Uggla server."
                .into(),
        )
    }
}
