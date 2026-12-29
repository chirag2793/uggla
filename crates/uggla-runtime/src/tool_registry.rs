//! Every tool Uggla itself offers a run, and how a call to it is judged. A tool that is not
//! listed here, and is not a connector's or a search, is refused.

pub use uggla_agent_types::tool_spec::Judged;
use uggla_agent_types::tool_spec::{ToolSpec, changes, tool};
use uggla_approvals::policy::RiskClass;

use crate::{ask_user, background_calls, local_files, plan, session_memory};

/// The names of the tools that the layers above the agent loop provide. They are kept here so
/// that the one list that decides what may run has all of them.
pub mod names {
    pub const PUBLISH_PAGE_TOOL: &str = "publish_page";
    pub const SAVE_SKILL_TOOL: &str = "save_skill";
    pub const CREATE_ROUTINE_TOOL: &str = "create_routine";
    pub const UPDATE_ROUTINE_TOOL: &str = "update_routine";
    pub const LIST_ROUTINES_TOOL: &str = "list_routines";
    pub const NOTIFY_TOOL: &str = "notify_user";
    pub const CREATE_WORK_TOOL: &str = "create_task";
    pub const UPDATE_WORK_TOOL: &str = "update_task";
    pub const LIST_WORK_TOOL: &str = "list_tasks";
    pub const REMEMBER_TOOL: &str = "memory_remember";
    pub const QUIET_TOOL: &str = "nothing_to_report";
    pub const HAND_OFF_TOOL: &str = "hand_off";
    pub const LIST_VAULT_HANDLES_TOOL: &str = "list_vault_handles";
    pub const START_TASK_TOOL: &str = "start_background_task";
    pub const LIST_BOTS_TOOL: &str = "list_bots";
    pub const CREATE_BOT_TOOL: &str = "create_bot";
    pub const DELETE_BOT_TOOL: &str = "delete_bot";
    pub const CREATE_BOTS_TOOL: &str = "create_bots";
    pub const DELEGATE_TOOL: &str = "delegate_to_bot";
    pub const MESSAGE_TOOL: &str = "message_bot";
}

use Judged::{As, ByFolder, ByLending};
use RiskClass::{ExternalWrite, Read};

pub static OWN_TOOLS: &[ToolSpec] = &[
    // The run's own notes and answers.
    tool(names::REMEMBER_TOOL, As(Read)),
    tool(plan::UPDATE_PLAN_TOOL, As(Read)),
    tool(session_memory::UPDATE_NOTES_TOOL, As(Read)),
    tool(names::PUBLISH_PAGE_TOOL, As(Read)),
    tool(background_calls::TASK_RESULT_TOOL, As(Read)),
    tool(ask_user::ASK_USER_TOOL, As(Read)),
    tool(names::QUIET_TOOL, As(Read)),
    tool(names::HAND_OFF_TOOL, As(Read)),
    tool(names::LIST_VAULT_HANDLES_TOOL, As(Read)),
    // Routines, skills and work items.
    tool(names::SAVE_SKILL_TOOL, As(ExternalWrite)),
    tool(names::CREATE_ROUTINE_TOOL, As(ExternalWrite)),
    tool(names::UPDATE_ROUTINE_TOOL, As(ExternalWrite)),
    tool(names::LIST_ROUTINES_TOOL, As(Read)),
    tool(names::NOTIFY_TOOL, As(Read)),
    tool(names::CREATE_WORK_TOOL, As(Read)),
    tool(names::UPDATE_WORK_TOOL, As(Read)),
    tool(names::LIST_WORK_TOOL, As(Read)),
    // Other bots.
    tool(names::START_TASK_TOOL, As(Read)),
    tool(names::LIST_BOTS_TOOL, As(Read)),
    tool(names::DELEGATE_TOOL, ByLending),
    tool(names::MESSAGE_TOOL, ByLending),
    tool(names::CREATE_BOT_TOOL, As(ExternalWrite)),
    tool(names::CREATE_BOTS_TOOL, As(ExternalWrite)),
    tool(names::DELETE_BOT_TOOL, As(ExternalWrite)),
    // Folders the person shared.
    tool(local_files::LIST_TOOL, ByFolder),
    tool(local_files::READ_TOOL, ByFolder),
    tool(local_files::IMPORT_TOOL, ByFolder),
    changes(local_files::WRITE_TOOL),
    changes(local_files::DELETE_TOOL),
    changes(local_files::EXPORT_TOOL),
];

/// Made-up tools this repository's tests run. Not in any build that is shipped.
#[cfg(any(test, feature = "test-util"))]
static TEST_TOOLS: &[ToolSpec] = &[
    tool("list_issues", As(Read)),
    tool("read_a", As(Read)),
    tool("read_b", As(Read)),
    tool("read_echo", As(Read)),
    tool("read_page", As(Read)),
    tool("read_screen", As(Read)),
    tool("web_read", As(Read)),
    tool("post_update", As(ExternalWrite)),
    tool("post_x", As(ExternalWrite)),
    tool("web_write_post", As(ExternalWrite)),
    tool("send_money_order", As(RiskClass::Send)),
    tool("send_note", As(RiskClass::Send)),
    tool("pay_invoice", As(RiskClass::Spend)),
];

/// These, and the tools of the bot's computer.
fn all() -> impl Iterator<Item = &'static ToolSpec> {
    OWN_TOOLS.iter().chain(uggla_computer::tools::TOOLS)
}

pub fn find(name: &str) -> Option<&'static ToolSpec> {
    let own = all().find(|t| t.name == name);
    #[cfg(any(test, feature = "test-util"))]
    let own = own.or_else(|| TEST_TOOLS.iter().find(|t| t.name == name));
    own
}

/// The ways a person may allow a request: this once, for the rest of the run, or for good.
/// Replacing and deleting their files is allowed one action at a time.
#[must_use]
pub fn allowed_scopes(asked: &uggla_store::ApprovalRecord) -> Vec<&'static str> {
    let irreversible = asked.risk_class == RiskClass::Irreversible.as_db_str();
    let one_at_a_time = irreversible
        && asked
            .tool_name
            .as_deref()
            .is_none_or(|t| find(t).is_some_and(|t| t.changes_their_files));
    let mut scopes = vec!["once"];
    if !one_at_a_time {
        scopes.push("run");
    }
    if uggla_approvals::queue::always_refusal(asked).is_none() {
        scopes.push("always");
    }
    scopes
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use Judged::OnComputer;
    use uggla_computer::workspace_tools as files;

    #[test]
    fn each_tool_is_listed_once() {
        let mut seen = HashSet::new();
        for t in all() {
            assert!(seen.insert(t.name), "{} is listed twice", t.name);
        }
    }

    #[test]
    fn what_lasts_or_leaves_asks_first() {
        let of = |name: &str| find(name).unwrap().judged;
        for name in [
            names::SAVE_SKILL_TOOL,
            names::CREATE_ROUTINE_TOOL,
            names::UPDATE_ROUTINE_TOOL,
            names::CREATE_BOT_TOOL,
            names::CREATE_BOTS_TOOL,
            names::DELETE_BOT_TOOL,
        ] {
            assert_eq!(of(name), As(ExternalWrite), "{name}");
        }
        assert_eq!(of(files::UPLOAD_FILE), OnComputer(ExternalWrite));
        assert_eq!(of(names::DELEGATE_TOOL), ByLending);
        assert_eq!(of(names::MESSAGE_TOOL), ByLending);
        for name in [
            names::NOTIFY_TOOL,
            names::LIST_BOTS_TOOL,
            names::START_TASK_TOOL,
        ] {
            assert_eq!(of(name), As(Read), "{name}");
        }
    }

    #[test]
    fn only_tools_that_act_on_an_address_have_one() {
        let args = serde_json::json!({ "url": "https://a.example" });
        let of = |name: &str| find(name).unwrap().destination(&args);
        assert_eq!(of(files::UPLOAD_FILE).as_deref(), Some("https://a.example"));
        assert_eq!(of("shell_exec"), None);
    }

    #[test]
    fn replacing_and_deleting_their_files_is_allowed_one_at_a_time() {
        let asked = |tool: Option<&str>, risk: &str| uggla_store::ApprovalRecord {
            id: uuid::Uuid::nil(),
            org_id: uggla_core::LOCAL_ORG_ID,
            run_id: uuid::Uuid::nil(),
            step_no: 1,
            request_hash: [0; 32],
            tool_name: tool.map(str::to_string),
            summary: "Execute tool `local_files_delete`".into(),
            risk_class: risk.into(),
            origin: None,
            tainted: false,
            state: "pending".into(),
            expires_at: chrono::Utc::now(),
            decided_by: None,
            decided_at: None,
            decision_scope: None,
            decision_sig: None,
            created_at: chrono::Utc::now(),
        };
        for tool in [
            local_files::WRITE_TOOL,
            local_files::DELETE_TOOL,
            local_files::EXPORT_TOOL,
        ] {
            assert_eq!(allowed_scopes(&asked(Some(tool), "irreversible")), ["once"]);
        }
        // Creating a file may be allowed for good.
        let create = asked(Some(local_files::WRITE_TOOL), "external_write");
        assert_eq!(allowed_scopes(&create), ["once", "run", "always"]);
        // The text of a request is the model's, so it decides nothing.
        let other = asked(Some("gmail__trash"), "irreversible");
        assert_eq!(allowed_scopes(&other), ["once", "run"]);
        assert_eq!(allowed_scopes(&asked(None, "irreversible")), ["once"]);
    }
}
