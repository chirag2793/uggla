//! The tools of a bot's computer, and how a call to each is judged.

use uggla_agent_types::tool_spec::{Judged, ToolSpec, controls, to_url, tool, writes};
use uggla_approvals::policy::RiskClass;

use crate::{browser_qa_tools as qa, desktop, workspace_tools as files};

use Judged::{ByPage, OnComputer};
use RiskClass::{ExternalWrite, Read};

pub static TOOLS: &[ToolSpec] = &[
    // The bot's computer.
    controls("shell_exec"),
    tool("read_file", OnComputer(Read)),
    writes(tool("write_file", OnComputer(Read))),
    tool(files::LIST_DIR, OnComputer(Read)),
    tool(files::FIND_FILES, OnComputer(Read)),
    tool(files::SEARCH_FILES, OnComputer(Read)),
    writes(tool(files::EDIT_FILE, OnComputer(Read))),
    tool(files::SPREADSHEET_READ, OnComputer(Read)),
    writes(tool(files::DOCX_TRACKED_EDIT, OnComputer(Read))),
    to_url(files::FETCH_URL, OnComputer(Read)),
    writes(to_url(files::DOWNLOAD_FILE, OnComputer(Read))),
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
    tool(crate::sandbox::ASK_HUMAN_TOOL, ByPage),
];

#[must_use]
pub fn find(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|t| t.name == name)
}
