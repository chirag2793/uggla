//! Claude Code harness adapter, in two ways that share nothing but the name.
//!
//! - By default through `@agentclientprotocol/claude-agent-acp`, with an Anthropic API key and
//!   shut in. The adapter is built on Anthropic's Agent SDK, which is for API keys only.
//! - With `UGGLA_CLAUDE_OWN_LOGIN` set, the `claude` the person installed is started directly (see
//!   [`crate::claude_cli`]) and uses the sign-in they made themselves. Uggla starts no sign-in and
//!   hands on no key.
//!
//! Either way Uggla never reads Anthropic's tokens or keyrings.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::acp::{AcpAuthMethod, AcpClient, AcpError, AcpSpawnSpec, Dialect};
use crate::confine::Confine;
use crate::{
    HarnessAdapter, HarnessDiscovery, HarnessStatus, claude_cli, confine, discover_via_acp, locate,
};

pub const CLAUDE_ACP_BIN_ENV: &str = "UGGLA_CLAUDE_ACP_BIN";
pub const CLAUDE_EXECUTABLE_ENV: &str = "CLAUDE_CODE_EXECUTABLE";
/// Lets Uggla use the `claude` the person installed and signed in to. Off unless it says so.
pub const OWN_LOGIN_ENV: &str = "UGGLA_CLAUDE_OWN_LOGIN";
/// What the person types in a terminal of their own. Uggla shows it and never runs it.
pub const SIGN_IN_COMMAND: &str = "claude auth login";

/// Only a clear yes turns it on.
fn says_yes(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        ["1", "true", "yes", "on"].contains(&v.trim().to_ascii_lowercase().as_str())
    })
}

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
    own_login: bool,
}

impl ClaudeCodeAdapter {
    #[must_use]
    pub fn new(acp_override: Option<PathBuf>, claude_override: Option<PathBuf>) -> Self {
        Self {
            acp_override,
            claude_override,
            own_login: says_yes(std::env::var(OWN_LOGIN_ENV).ok().as_deref()),
        }
    }

    /// Says whether the person's own sign-in is used, whatever the environment says.
    #[must_use]
    pub fn with_own_login(mut self, on: bool) -> Self {
        self.own_login = on;
        self
    }

    /// How the person's own `claude` is started with `args`. No variable of the server's that
    /// holds a key or names another address is handed on (see [`crate::confine`]).
    fn own_login_spec(&self, args: Vec<String>) -> Result<AcpSpawnSpec, AcpError> {
        let workspace = crate::default_workspace().map_err(AcpError::Spawn)?;
        let needs = Confine {
            writable: vec![workspace.clone()],
            readable: Vec::new(),
            nests_seatbelt: false,
            open_by_default: true,
        };
        if confine::asked_for(&needs) {
            return Err(AcpError::Setup(format!(
                "UGGLA_HARNESS_CONFINE asks Uggla to shut coding agents in. Claude Code with your \
                 own login cannot be shut in, because it has to reach that login, so it was not \
                 started. Use it with an API key instead (leave out {OWN_LOGIN_ENV}), or leave \
                 out UGGLA_HARNESS_CONFINE. See docs/harnesses.md."
            )));
        }
        let Some(program) = self.resolve_claude_cli()? else {
            return Err(AcpError::Spawn(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "claude not found on PATH",
            )));
        };
        let mut env: Vec<(String, String)> = claude_cli::ENV
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .to_vec();
        if let Some(node) = locate::node_for(&program)? {
            env.extend(locate::path_with(&node).map(|path| ("PATH".into(), path)));
        }
        Ok(AcpSpawnSpec {
            program,
            args,
            env,
            cwd: Some(workspace),
            dialect: Dialect::ClaudeCli,
            confine: Some(needs),
        })
    }

    /// Asks the program whether the person is signed in. What it answers is not logged: it names
    /// the account.
    async fn own_login_status(
        &self,
        timeout: Duration,
    ) -> Result<claude_cli::AuthStatus, AcpError> {
        let args = ["auth", "status", "--json"].map(String::from).to_vec();
        let spec = self.own_login_spec(args)?;
        let mut cmd = confine::command(&spec).map_err(AcpError::Spawn)?;
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        cmd.stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(timeout, cmd.output())
            .await
            .map_err(|_| AcpError::Timeout(timeout))?
            .map_err(AcpError::Spawn)?;
        // It also answers, with an exit code of 1, when nobody is signed in.
        claude_cli::AuthStatus::read(&out.stdout).ok_or_else(|| {
            AcpError::Setup(
                "Claude Code did not say whether you are signed in. Update it with `claude \
                 update` and try again."
                    .into(),
            )
        })
    }

    async fn discover_own_login(&self, timeout: Duration) -> HarnessDiscovery {
        let failed = |err: AcpError| {
            HarnessDiscovery::new(HarnessStatus::Error, Some(err.to_string()), None)
        };
        let spec = match self.own_login_spec(claude_cli::args()) {
            Ok(spec) => spec,
            Err(AcpError::Spawn(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                return HarnessDiscovery::new(
                    HarnessStatus::NotInstalled,
                    None,
                    Some("Install Claude Code, then look again.".into()),
                );
            }
            Err(err) => return failed(err),
        };
        let status = match self.own_login_status(timeout).await {
            Ok(status) => status,
            Err(err) => return failed(err),
        };
        if !status.logged_in {
            return HarnessDiscovery::new(
                HarnessStatus::Unauthenticated,
                None,
                Some(self.sign_in_advice()),
            );
        }
        // The handshake sends nothing to the provider and saves nothing. It tells the models.
        let looked = async {
            let client = AcpClient::spawn(&spec).await?;
            let opened = match &spec.cwd {
                Some(cwd) => client.new_session(cwd, None, timeout).await,
                None => Err(AcpError::MissingPipe),
            };
            client.shutdown().await;
            opened
        };
        match looked.await {
            Ok(session) => HarnessDiscovery {
                menu: Some(session.menu()),
                account: status.label(),
                ..HarnessDiscovery::new(HarnessStatus::Ready, None, None)
            },
            Err(err) => failed(err),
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
        if self.own_login {
            "npm install -g @anthropic-ai/claude-code"
        } else {
            "npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp"
        }
    }

    fn api_key_env_hint(&self) -> &'static str {
        "ANTHROPIC_API_KEY"
    }

    fn has_api_key(&self) -> bool {
        !self.own_login && Self::api_key_present()
    }

    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        if self.own_login {
            return self.own_login_spec(claude_cli::args());
        }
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
        if self.own_login {
            return self.discover_own_login(timeout).await;
        }
        // Anthropic does not allow Claude subscription sign-in in third-party apps
        // (docs/roadmap.md), so Claude Code runs here only with an Anthropic API key.
        let install_hint = "Install `@agentclientprotocol/claude-agent-acp` and the `claude` CLI.";
        if self.spawn_spec().is_err() {
            return discover_via_acp(self.spawn_spec(), timeout, install_hint).await;
        }
        if !Self::api_key_present() {
            return HarnessDiscovery::new(
                HarnessStatus::Unauthenticated,
                None,
                Some(
                    "Anthropic asks apps like Uggla to use an API key, not your Claude login. Set ANTHROPIC_API_KEY for the Uggla server and restart it."
                        .into(),
                ),
            );
        }
        discover_via_acp(self.spawn_spec(), timeout, install_hint).await
    }

    fn can_sign_in(&self) -> bool {
        false
    }

    fn can_choose_model(&self) -> bool {
        true
    }

    fn sign_in_command(&self) -> Option<&'static str> {
        self.own_login.then_some(SIGN_IN_COMMAND)
    }

    fn sign_in_advice(&self) -> String {
        if self.own_login {
            return format!("Run `{SIGN_IN_COMMAND}` in a terminal of your own, then try again.");
        }
        "Set ANTHROPIC_API_KEY to a valid Anthropic API key for the Uggla server and restart it."
            .into()
    }

    fn sign_in_method(&self, _shared: bool, _offered: &[AcpAuthMethod]) -> Result<String, String> {
        if self.own_login {
            return Err(format!(
                "Uggla does not sign in to Claude Code. {}",
                self.sign_in_advice()
            ));
        }
        Err(
            "Claude Code uses an Anthropic API key here, not a Claude account sign-in. \
             Set ANTHROPIC_API_KEY for the Uggla server."
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_yes_turns_the_own_login_on() {
        for yes in ["1", "true", " ON ", "yes"] {
            assert!(says_yes(Some(yes)), "{yes}");
        }
        for no in [None, Some(""), Some("0"), Some("off"), Some("maybe")] {
            assert!(!says_yes(no), "{no:?}");
        }
    }
}
