//! How a call to a tool is judged before it runs.

use serde_json::Value;
use uggla_approvals::policy::RiskClass;

/// Where the risk of a call comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Judged {
    /// Always the same.
    As(RiskClass),
    /// Harmless, unless it lends this bot's computer to another bot.
    ByLending,
    /// By the folder, and by what is there already.
    ByFolder,
    /// On the bot's own computer: `As` this, unless it can reach what the person signed in to.
    OnComputer(RiskClass),
    /// By the element on the page.
    ByPage,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolSpec {
    pub name: &'static str,
    pub judged: Judged,
    /// Acts on the address in its `url` argument, so rules about addresses apply to it.
    pub goes_to_url: bool,
    /// Runs commands, or presses keys and buttons on the desktop: it can do what the person can
    /// there, and one approval may cover the rest of a run.
    pub controls_computer: bool,
    /// Writes files in the bot's computer.
    pub writes_files: bool,
    /// Changes the person's own files, so an approval shows what it would change.
    pub changes_their_files: bool,
}

#[must_use]
pub const fn tool(name: &'static str, judged: Judged) -> ToolSpec {
    ToolSpec {
        name,
        judged,
        goes_to_url: false,
        controls_computer: false,
        writes_files: false,
        changes_their_files: false,
    }
}

#[must_use]
pub const fn to_url(name: &'static str, judged: Judged) -> ToolSpec {
    ToolSpec {
        goes_to_url: true,
        ..tool(name, judged)
    }
}

#[must_use]
pub const fn controls(name: &'static str) -> ToolSpec {
    ToolSpec {
        controls_computer: true,
        ..tool(name, Judged::OnComputer(RiskClass::Read))
    }
}

/// `spec`, for a tool that writes files in the bot's computer.
#[must_use]
pub const fn writes(spec: ToolSpec) -> ToolSpec {
    ToolSpec {
        writes_files: true,
        ..spec
    }
}

#[must_use]
pub const fn changes(name: &'static str) -> ToolSpec {
    ToolSpec {
        changes_their_files: true,
        ..tool(name, Judged::ByFolder)
    }
}

impl ToolSpec {
    /// The address this call goes to. An address any other tool is given is one it ignores, so
    /// it would only be the model's claim.
    #[must_use]
    pub fn destination(&self, args: &Value) -> Option<String> {
        self.goes_to_url
            .then(|| args.get("url")?.as_str().map(str::to_string))
            .flatten()
    }
}
