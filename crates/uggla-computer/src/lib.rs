//! A bot's own computer: its files, commands, desktop and browser as tools a run can call, and
//! the browser it may be lent on the person's machine. Knows nothing of runs, prompts or HTTP.

pub mod activity_log;
pub mod browser_qa_tools;
pub mod browser_risk;
pub mod desktop;
pub mod local_browser;
pub mod sandbox;
pub mod scheduler_hooks;
pub mod sign_ins;
pub mod tools;
pub mod undo_journal;
pub mod workspace_tools;
