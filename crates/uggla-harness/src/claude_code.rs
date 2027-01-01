//! Claude Code harness adapter via `@agentclientprotocol/claude-agent-acp`.
//!
//! Claude Code does not expose a native `--acp` flag, so we connect through the official
//! ACP stdio adapter package while honoring `CLAUDE_CODE_EXECUTABLE` and optional custom
//! binary path overrides. Zero token handling: never reads Anthropic OAuth tokens or keyrings.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::acp::{AcpAuthMethod, AcpError, AcpSpawnSpec, Dialect};
use crate::confine::Confine;
use crate::{HarnessAdapter, HarnessDiscovery, HarnessStatus, discover_via_acp, locate};

pub const CLAUDE_ACP_BIN_ENV: &str = "UGGLA_CLAUDE_ACP_BIN";
pub const CLAUDE_EXECUTABLE_ENV: &str = "CLAUDE_CODE_EXECUTABLE";

/// Uggla's tools whose call delivers the answer, so Claude Code may end its turn after one
/// instead of repeating it as text.
const TERMINAL_TOOLS_ENV: &str = "CLAUDE_CODE_TERMINAL_MCP_TOOLS";

/// What a new session is told besides the person's message.
///
/// The managed settings are the strictest layer Claude Code has: nothing in a project or in the
/// person's own settings can undo them. Without them, a hook in a folder Claude Code works in
/// would run commands with nobody asked, and an "always allow" rule would skip the approval.
pub(crate) fn session_meta(system_prompt: Option<&str>) -> Value {
    let mut meta = json!({
        "claudeCode": { "options": {
            "settingSources": [],
            "allowDangerouslySkipPermissions": false,
            "managedSettings": {
                "allowManagedHooksOnly": true,
                "allowManagedPermissionRulesOnly": true,
                "permissions": {
                    "disableBypassPermissionsMode": "disable",
                    // In "auto" a model decides what needs asking, not the person.
                    "disableAutoMode": "disable",
                },
            },
        } },
    });
    if let Some(text) = system_prompt {
        meta["systemPrompt"] = json!({ "append": text });
    }
    meta
}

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

    fn resolve_claude_cli(&self) -> Result<Option<PathBuf>, AcpError> {
        locate::find(
            self.claude_override.as_deref(),
            &[CLAUDE_EXECUTABLE_ENV],
            "claude",
            &[".local/bin/claude", ".claude/local/claude"],
        )
    }

    fn resolve_acp_binary(&self) -> Result<Option<PathBuf>, AcpError> {
        locate::find(
            self.acp_override.as_deref(),
            &[CLAUDE_ACP_BIN_ENV],
            "claude-agent-acp",
            &[".local/bin/claude-agent-acp"],
        )
    }

    fn api_key_present() -> bool {
        std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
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
        let config = crate::private_dir("claude-config").map_err(AcpError::Spawn)?;
        let mut env = crate::own_env(&["ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL"]);
        env.push((
            "CLAUDE_CONFIG_DIR".into(),
            config.to_string_lossy().into_owned(),
        ));
        env.push((
            TERMINAL_TOOLS_ENV.into(),
            format!(
                "mcp__{}__{}",
                crate::mcp_server::SERVER_NAME,
                crate::mcp_server::NOTIFY_USER
            ),
        ));
        let Some(program) = self.resolve_acp_binary()? else {
            return Err(AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "claude-agent-acp binary not found on PATH",
            )));
        };
        let mut readable = locate::needed_by(&program);
        // Without a `claude` of the person's the adapter runs the one that came with it.
        if let Some(claude) = self.resolve_claude_cli()? {
            env.push((
                CLAUDE_EXECUTABLE_ENV.into(),
                claude.to_string_lossy().into_owned(),
            ));
            readable.extend(locate::needed_by(&claude));
        }
        if let Some(node) = locate::node_for(&program)? {
            env.extend(locate::path_with(&node).map(|path| ("PATH".into(), path)));
            readable.push(node);
        }
        Ok(AcpSpawnSpec {
            program,
            args: Vec::new(),
            env,
            cwd: None,
            dialect: Dialect::Claude,
            confine: Some(Confine {
                writable: vec![config, crate::default_workspace().map_err(AcpError::Spawn)?],
                readable,
                nests_seatbelt: false,
                open_by_default: false,
            }),
        })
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
                    "Anthropic asks apps like Uggla to use an API key, not your Claude login. Set ANTHROPIC_API_KEY for the Uggla server and restart it."
                        .into(),
                ),
            };
        }
        discover_via_acp(self.spawn_spec(), timeout, install_hint).await
    }

    fn can_sign_in(&self) -> bool {
        false
    }

    fn can_choose_model(&self) -> bool {
        true
    }

    fn sign_in_advice(&self) -> String {
        "Set ANTHROPIC_API_KEY to a valid Anthropic API key for the Uggla server and restart it."
            .into()
    }

    fn sign_in_method(&self, _shared: bool, _offered: &[AcpAuthMethod]) -> Result<String, String> {
        Err(
            "Claude Code uses an Anthropic API key here, not a Claude account sign-in. \
             Set ANTHROPIC_API_KEY for the Uggla server."
                .into(),
        )
    }
}
