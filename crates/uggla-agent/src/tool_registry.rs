//! Every tool Uggla itself offers a run, and how a call to it is judged. A tool that is not
//! listed here, and is not a connector's or a search, is refused.

use serde_json::Value;
use uggla_approvals::policy::RiskClass;

use crate::{
    ask_user, automation, background_calls, browser_qa_tools as qa, desktop, local_files, pages,
    plan, sandbox, session_memory, tasks, vault_handles, workspace_tools as files,
};

/// Where the risk of a call comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Judged {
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
pub(crate) struct ToolSpec {
    pub name: &'static str,
    pub judged: Judged,
    /// Acts on the address in its `url` argument, so rules about addresses apply to it.
    pub goes_to_url: bool,
    /// Runs commands, or presses keys and buttons on the desktop: it can do what the person can
    /// there, and one approval may cover the rest of a run.
    pub controls_computer: bool,
    /// Changes the person's own files, so an approval shows what it would change.
    pub changes_their_files: bool,
}

const fn tool(name: &'static str, judged: Judged) -> ToolSpec {
    ToolSpec {
        name,
        judged,
        goes_to_url: false,
        controls_computer: false,
        changes_their_files: false,
    }
}

const fn to_url(name: &'static str, judged: Judged) -> ToolSpec {
    ToolSpec {
        goes_to_url: true,
        ..tool(name, judged)
    }
}

const fn controls(name: &'static str) -> ToolSpec {
    ToolSpec {
        controls_computer: true,
        ..tool(name, OnComputer(Read))
    }
}

const fn changes(name: &'static str) -> ToolSpec {
    ToolSpec {
        changes_their_files: true,
        ..tool(name, ByFolder)
    }
}

use Judged::{As, ByFolder, ByLending, ByPage, OnComputer};
use RiskClass::{ExternalWrite, Read};

pub(crate) static TOOLS: &[ToolSpec] = &[
    // The run's own notes and answers.
    tool(automation::run_context::REMEMBER_TOOL, As(Read)),
    tool(plan::UPDATE_PLAN_TOOL, As(Read)),
    tool(session_memory::UPDATE_NOTES_TOOL, As(Read)),
    tool(pages::PUBLISH_PAGE_TOOL, As(Read)),
    tool(background_calls::TASK_RESULT_TOOL, As(Read)),
    tool(ask_user::ASK_USER_TOOL, As(Read)),
    tool(automation::flow::QUIET_TOOL, As(Read)),
    tool(automation::flow::HAND_OFF_TOOL, As(Read)),
    tool(vault_handles::LIST_VAULT_HANDLES_TOOL, As(Read)),
    // Routines, skills and work items.
    tool(automation::coworker::SAVE_SKILL_TOOL, As(ExternalWrite)),
    tool(automation::coworker::CREATE_ROUTINE_TOOL, As(ExternalWrite)),
    tool(automation::coworker::UPDATE_ROUTINE_TOOL, As(ExternalWrite)),
    tool(automation::coworker::LIST_ROUTINES_TOOL, As(Read)),
    tool(automation::coworker::NOTIFY_TOOL, As(Read)),
    tool(automation::coworker::CREATE_WORK_TOOL, As(Read)),
    tool(automation::coworker::UPDATE_WORK_TOOL, As(Read)),
    tool(automation::coworker::LIST_WORK_TOOL, As(Read)),
    // Other bots.
    tool(tasks::START_TASK_TOOL, As(Read)),
    tool(tasks::LIST_BOTS_TOOL, As(Read)),
    tool(tasks::DELEGATE_TOOL, ByLending),
    tool(tasks::MESSAGE_TOOL, ByLending),
    tool(tasks::CREATE_BOT_TOOL, As(ExternalWrite)),
    tool(tasks::CREATE_BOTS_TOOL, As(ExternalWrite)),
    tool(tasks::DELETE_BOT_TOOL, As(ExternalWrite)),
    // Folders the person shared.
    tool(local_files::LIST_TOOL, ByFolder),
    tool(local_files::READ_TOOL, ByFolder),
    tool(local_files::IMPORT_TOOL, ByFolder),
    changes(local_files::WRITE_TOOL),
    changes(local_files::DELETE_TOOL),
    changes(local_files::EXPORT_TOOL),
    // The bot's computer.
    controls("shell_exec"),
    tool("read_file", OnComputer(Read)),
    tool("write_file", OnComputer(Read)),
    tool(files::LIST_DIR, OnComputer(Read)),
    tool(files::FIND_FILES, OnComputer(Read)),
    tool(files::SEARCH_FILES, OnComputer(Read)),
    tool(files::EDIT_FILE, OnComputer(Read)),
    tool(files::SPREADSHEET_READ, OnComputer(Read)),
    tool(files::DOCX_TRACKED_EDIT, OnComputer(Read)),
    to_url(files::FETCH_URL, OnComputer(Read)),
    to_url(files::DOWNLOAD_FILE, OnComputer(Read)),
    // Sends the person's data out of their computer.
    to_url(files::UPLOAD_FILE, OnComputer(ExternalWrite)),
    controls(desktop::RUN),
    controls(desktop::CLICK),
    controls(desktop::TYPE),
    controls(desktop::KEY),
    controls(desktop::FOCUS),
    tool(desktop::WINDOWS, OnComputer(Read)),
    tool(desktop::SCREENSHOT, OnComputer(Read)),
    // Its browser, or the visible one on the person's machine.
    to_url("browser_open", ByPage),
    tool("browser_snapshot", ByPage),
    tool("browser_click", ByPage),
    tool("browser_type", ByPage),
    tool("browser_back", ByPage),
    tool("browser_read", ByPage),
    tool("browser_logs", ByPage),
    tool(qa::HOVER, ByPage),
    tool(qa::KEY, ByPage),
    tool(qa::SCROLL, ByPage),
    tool(qa::WAIT, ByPage),
    tool(qa::SCREENSHOT, ByPage),
    tool(qa::UPLOAD, ByPage),
    tool(qa::TABS, ByPage),
    tool(sandbox::ASK_HUMAN_TOOL, ByPage),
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

pub(crate) fn find(name: &str) -> Option<&'static ToolSpec> {
    let own = TOOLS.iter().find(|t| t.name == name);
    #[cfg(any(test, feature = "test-util"))]
    let own = own.or_else(|| TEST_TOOLS.iter().find(|t| t.name == name));
    own
}

impl ToolSpec {
    /// The address this call goes to. An address any other tool is given is one it ignores, so
    /// it would only be the model's claim.
    pub fn destination(&self, args: &Value) -> Option<String> {
        self.goes_to_url
            .then(|| args.get("url")?.as_str().map(str::to_string))
            .flatten()
    }
}

/// The ways a person may allow a request: this once, for the rest of the run, or for good.
/// Replacing and deleting their files is allowed one action at a time.
#[must_use]
pub(crate) fn allowed_scopes(asked: &uggla_store::ApprovalRecord) -> Vec<&'static str> {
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

    #[test]
    fn each_tool_is_listed_once() {
        let mut seen = HashSet::new();
        for t in TOOLS {
            assert!(seen.insert(t.name), "{} is listed twice", t.name);
        }
    }

    /// The names in every `…_TOOL` constant of this crate.
    fn named_in(dir: &std::path::Path, found: &mut Vec<String>) {
        let name = regex::Regex::new(r#"_TOOL: &str = "([a-z_]+)""#).unwrap();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                named_in(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                found.extend(name.captures_iter(&text).map(|c| c[1].to_string()));
            }
        }
    }

    /// A tool the model is offered and that isn't listed would be refused every time.
    #[test]
    fn every_tool_on_offer_is_listed() {
        let mut offered = Vec::new();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        named_in(&src, &mut offered);
        assert!(offered.len() > 25, "the constants were not found");
        offered.extend(
            files::definitions()
                .into_iter()
                .chain(desktop::definitions())
                .chain(qa::definitions(&serde_json::json!({})))
                .chain(automation::coworker::definitions())
                .map(|d| d.name),
        );
        for name in sandbox::SandboxTools::browser_tool_names() {
            offered.push((*name).to_string());
        }
        for name in offered {
            let listed = TOOLS.iter().any(|t| t.name == name);
            assert!(listed, "{name} is not in the registry");
        }
    }

    #[test]
    fn what_lasts_or_leaves_asks_first() {
        let of = |name: &str| find(name).unwrap().judged;
        for name in [
            automation::coworker::SAVE_SKILL_TOOL,
            automation::coworker::CREATE_ROUTINE_TOOL,
            automation::coworker::UPDATE_ROUTINE_TOOL,
            tasks::CREATE_BOT_TOOL,
            tasks::CREATE_BOTS_TOOL,
            tasks::DELETE_BOT_TOOL,
        ] {
            assert_eq!(of(name), As(ExternalWrite), "{name}");
        }
        assert_eq!(of(files::UPLOAD_FILE), OnComputer(ExternalWrite));
        assert_eq!(of(tasks::DELEGATE_TOOL), ByLending);
        assert_eq!(of(tasks::MESSAGE_TOOL), ByLending);
        for name in [
            automation::coworker::NOTIFY_TOOL,
            tasks::LIST_BOTS_TOOL,
            tasks::START_TASK_TOOL,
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
